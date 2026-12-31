#!/usr/bin/env python3
"""Exercise the default square grid and its native resize/transfer gestures in private Wayland."""
import argparse
import json
import tomllib
import os
from pathlib import Path
import re
import select
import subprocess
import tempfile
import time

from PIL import Image
from compositor_session import isolated_environment
from thumbnail_performance import wait


def move_request_serial(trace):
    presses = set(re.findall(r'wl_pointer#\d+\.button\((\d+), \d+, 272, 1\)', trace))
    requests = re.findall(r' -> xdg_toplevel#\d+\.move\(wl_seat#\d+, (\d+)\)', trace)
    return next((int(serial) for serial in reversed(requests) if serial in presses), None)


def drag_window(pointer, rectangle, local_start, trace_path, label, timeout=8):
    """Keep a real press alive until Sway accepts the application's move grab."""
    before = dict(rectangle())
    trace_offset = trace_path.stat().st_size
    x, y = before['x'] + local_start[0], before['y'] + local_start[1]
    pointer(f'move {x} {y} 1600 1200')
    pointer('press')
    deadline = time.monotonic() + timeout
    nudges = 0
    try:
        # A cold UI may need several input passes before StartDrag reaches the
        # compositor. Small continuing motions preserve the press and its serial.
        while time.monotonic() < deadline:
            offset = 10 if nudges % 2 == 0 else 20
            pointer(f'move {x + offset} {y + offset} 1600 1200')
            nudges += 1
            grabbed = dict(rectangle())
            with trace_path.open() as trace:
                trace.seek(trace_offset)
                serial = move_request_serial(trace.read())
            if serial is not None and (grabbed['x'], grabbed['y']) != (before['x'], before['y']):
                break
        else:
            raise AssertionError(f'{label}: compositor move grab did not begin')
        pointer(f'move {x + offset + 140} {y + offset + 100} 1600 1200')
        while time.monotonic() < deadline:
            after = dict(rectangle())
            if after['x'] > grabbed['x'] + 80 and after['x'] > before['x'] + 50:
                return dict(label=label, before=before, grabbed=grabbed, after=after,
                            press_serial=serial, nudges=nudges)
            time.sleep(.02)
        raise AssertionError(f'{label}: grabbed window did not follow the final motion')
    finally:
        pointer('release')


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--driver', required=True, type=Path)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-native-plain-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = isolated_environment(os.environ, root)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"),
               XDG_CONFIG_HOME=str(root/'config'), XDG_CACHE_HOME=str(root/'cache'),
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               XDG_CURRENT_DESKTOP='sway', XDG_SESSION_TYPE='wayland',
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman',
               LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2')
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1600x1200\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                      'focus_follows_mouse no\noutput * bg #264557 solid_color\n'
                      'for_window [app_id="ing.ovenl.pantry"] floating enable, move position 20 20\n')
    processes, streams, passed, window_moves = [], [], [], []
    app = None
    app_log = None

    def start(command, label, **kwargs):
        stream = (root/(label+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=kwargs.pop('env', env), stdout=stream, stderr=stream, **kwargs)
        processes.append(process); return process

    def run(command):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=30).stdout

    def clipboard_is(expected):
        # The compositor can publish the new selection after the copy input returns.
        try:
            return run(['wl-paste', '-n', '-t', 'text/plain;charset=utf-8']) == expected
        except subprocess.CalledProcessError:
            return False

    def control(*flags):
        return run([binary, '--shelf', 'plain-test', *flags])

    def start_shelf(shelf, label):
        nonlocal app_log
        app_log = root/(label+'.log')
        daemon = start([binary, '--daemon', '--managed-shelf', shelf], label,
                       env=env | {'WAYLAND_DEBUG': 'client'})
        wait(lambda: (root/'ing.ovenl.pantry'/f'{shelf}.sock').exists(), 'Daemon shelf ready')
        run([binary, '--shelf', shelf, 'show'])
        return daemon

    def stop_shelf(shelf):
        run([binary, '--shelf', shelf, 'quit'])
        run([binary, '--stop-daemon'])
        assert app.wait(timeout=15) == 0

    def window():
        def visit(node):
            if app and node.get('pid') == app.pid: return node
            return next((found for child in node.get('nodes', [])+node.get('floating_nodes', [])
                         if (found := visit(child))), None)
        try:
            return visit(json.loads(run(['swaymsg', '-r', '-t', 'get_tree'])))
        except subprocess.CalledProcessError:
            return None  # Sway may create its socket before IPC is ready.

    def size():
        w = window()
        return (w['window_rect']['width'], w['window_rect']['height']) if w else None

    def focus():
        run(['swaymsg', f'[pid={app.pid}] move position 20 20, focus'])

    def snapshot(label):
        w = wait(window, 'Mapped native window')
        assert not w.get('window'), 'Must use native Wayland'
        r = w['rect']; width, height = size()
        path = root/(label+'.png')
        run(['grim', '-g', f"{r['x']},{r['y']} {width}x{height}", str(path)])
        return path

    def color_box(label):
        with Image.open(snapshot(label)) as image:
            image = image.convert('RGB')
            pixels = image.load()
            points = [(x, y) for y in range(image.height) for x in range(image.width)
                      if pixels[x, y][0] > 245 and pixels[x, y][1] < 8 and pixels[x, y][2] > 245]
            assert points, 'Color item must be visible'
            xs, ys = zip(*points)
            return min(xs), min(ys), max(xs)+1, max(ys)+1

    def key(key, ctrl=False, shift=False):
        run(['wtype', *(['-M', 'ctrl'] if ctrl else []), *(['-M', 'shift'] if shift else []),
             '-k', key, *(['-m', 'shift'] if shift else []), *(['-m', 'ctrl'] if ctrl else []), '-s', '250'])

    manifest_path = root/'data/ing.ovenl.pantry/plain-test/manifest.json'

    def manifest():
        return json.loads(manifest_path.read_text())['items'] if manifest_path.exists() else []

    def theme():
        settings = root/'config/ing.ovenl.pantry/shelves/plain-test.toml'
        if settings.exists():
            return tomllib.loads(settings.read_text()).get('theme')
        return None

    def saved_view(name='plain-test'):
        path = root/'config/ing.ovenl.pantry/shelves'/f'{name}.toml'
        if path.exists():
            return tomllib.loads(path.read_text()).get('view', {})
        return {}

    def check(message):
        passed.append(message); print('PASS:', message, flush=True)

    try:
        start(['sway', '--unsupported-gpu', '-c', str(config)], 'sway')
        wait(lambda: list(root.glob('wayland-*.lock')), 'Compositor')
        env['WAYLAND_DISPLAY'] = next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        start(['wtype', '-s', '600000'], 'keyboard')
        preview_image = Path(__file__).resolve().parent/'fixtures/previews/preview-colors.png'
        note = root/'Notes.pdf'; note.write_bytes(b'Original file fixture')
        app = start_shelf('plain-test', 'pantry')
        wait(window, 'Initial shelf mapped')
        control('add', 'text', 'Ideas for the weekend', '#ff00ff', '🍞')
        wait(lambda: len(manifest()) == 3, 'Notes saved')
        control('add', 'files', str(preview_image))
        wait(lambda: len(manifest()) == 4, 'Initial imports saved')
        wait(lambda: size() == (640, 400), 'Default resizable grid size')
        focus(); time.sleep(1.5); key('Home')
        original = manifest()
        assert theme() is None, 'The default grid must open without a saved theme'
        idle = color_box('default')
        assert abs((idle[2]-idle[0]) - (idle[3]-idle[1])) <= 1, idle
        def four_tiles_visible():
            with Image.open(snapshot('restored-tiles')) as image:
                image = image.convert('RGB')
                return any(
                    pixel[0] > 180 and 60 < pixel[1] < 190 and pixel[2] < 90
                    for y in range(70, 170) for x in range(310, 430)
                    if (pixel := image.getpixel((x, y)))
                )
        check('No saved appearance opens the plain grid; color tiles are square')

        driver_log = (root/'driver.log').open('w'); streams.append(driver_log)
        driver = subprocess.Popen([str(args.driver.resolve())], env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=driver_log, text=True)
        processes.append(driver)
        assert select.select([driver.stdout], [], [], 10)[0] and driver.stdout.readline().strip() == 'ready'

        def pointer(command, pause=.08):
            driver.stdin.write(command+'\n'); driver.stdin.flush()
            assert select.select([driver.stdout], [], [], 10)[0]
            assert driver.stdout.readline().strip() == 'ok'; time.sleep(pause)

        def move(x, y, pause=.08):
            w = window()['rect']
            pointer(f"move {int(w['x']+x)} {int(w['y']+y)} 1600 1200", pause)

        move(245, 90); time.sleep(.25)
        hover = color_box('hover')
        assert hover[1] < idle[1] and hover[2]-hover[0] == idle[2]-idle[0], (idle, hover)
        pointer('press'); pointer('release'); time.sleep(.3)
        selected = color_box('selected')
        assert selected[2]-selected[0] > hover[2]-hover[0], (hover, selected)
        time.sleep(.45)
        for _ in range(2): pointer('press', .04); pointer('release', .06)
        wait(lambda: clipboard_is(b'#ff00ff'), 'Exact copy')
        def copied_pose():
            box = color_box('copy-pulse')
            return box if box[1] < selected[1] and box[2]-box[0] >= selected[2]-selected[0] else None
        # Native publication and its feedback arrive asynchronously; observe
        # the actual animated pose rather than sampling before its first frame.
        pulse = wait(copied_pose, 'Successful copy pulse is rendered')
        pointer('move 1500 1100 1600 1200'); time.sleep(.8)
        assert color_box('copy-settled') == selected
        check('Hover lifts, selection enlarges, and successful double-click copying pulses then settles')

        key('a', ctrl=True); key('Delete')
        wait(lambda: not manifest(), 'Ctrl+A deletes the whole selection')
        def empty_label_visible():
            with Image.open(snapshot('empty-label')) as image:
                image = image.convert('RGB')
                center = [image.getpixel((x, y)) for y in range(170, 230) for x in range(220, 420)]
                return sum(max(pixel) < 190 for pixel in center) > 50
        wait(empty_label_visible, 'Muted Empty label is visible')
        key('z', ctrl=True); wait(lambda: manifest() == original, 'Restore selected items')
        wait(four_tiles_visible, 'Selected jars rendered after Undo')
        key('Home'); key('i', ctrl=True); key('Delete')
        wait(lambda: manifest() == original[:1], 'Ctrl+I selects the other items')
        key('z', ctrl=True); wait(lambda: manifest() == original, 'Restore inverted selection')
        wait(four_tiles_visible, 'Inverted selection Undo rendered')
        check('Ctrl+A, Ctrl+I and the Empty label work in the focused shelf')

        # Ctrl-click toggles independent items; Delete and Undo treat them as one edit.
        def ctrl_click(x, y):
            keyboard = start(['wtype', '-M', 'ctrl', '-s', '1200', '-m', 'ctrl'], 'ctrl-click')
            time.sleep(.2); move(x, y); pointer('press'); pointer('release')
            assert keyboard.wait(timeout=5) == 0

        move(85, 90); pointer('press'); pointer('release')
        ctrl_click(370, 90)
        key('Delete')
        wait(lambda: len(manifest()) == 2, 'Ctrl multi-delete')
        key('z', ctrl=True); wait(lambda: manifest() == original, 'Undo multi-delete')
        wait(four_tiles_visible, 'Restored jars rendered')
        check('Ctrl-click selects separate items; Delete and Undo handle the group atomically')

        # Drawing from blank shelf space selects every intersected tile.
        move(20, 220); pointer('press'); move(420, 75); snapshot('marquee'); pointer('release')
        key('Delete')
        wait(lambda: len(manifest()) == 1, 'Marquee multi-delete')
        key('z', ctrl=True); wait(lambda: manifest() == original, 'Undo marquee delete')
        wait(four_tiles_visible, 'Marquee Undo rendered')
        check('Empty-space rectangle selects multiple items')

        move(510, 90); pointer('press'); pointer('release')
        keyboard = start(['wtype', '-M', 'ctrl', '-s', '1500', '-m', 'ctrl'], 'ctrl-marquee')
        time.sleep(.2); move(20, 220); pointer('press'); move(280, 75); pointer('release')
        assert keyboard.wait(timeout=5) == 0
        key('Delete')
        wait(lambda: len(manifest()) == 1, 'Additive marquee multi-delete')
        assert manifest()[0] == original[2], 'Additive rectangle keeps existing selection'
        key('z', ctrl=True); wait(lambda: manifest() == original, 'Undo additive marquee delete')
        wait(four_tiles_visible, 'Additive marquee Undo rendered')
        check('Ctrl-rectangle adds to the current selection')

        move(85, 90); pointer('press'); pointer('release'); ctrl_click(370, 90)
        keyboard = start(['wtype', '-M', 'shift', '-s', '2200', '-m', 'shift'], 'group-sort-keyboard')
        time.sleep(.2); move(85, 90); pointer('press'); move(110, 90); move(510, 90); pointer('release')
        assert keyboard.wait(timeout=5) == 0
        wait(lambda: manifest() == [original[1], original[3], original[0], original[2]], 'Group sort')
        key('z', ctrl=True); wait(lambda: manifest() == original, 'Undo group sort')
        check('Shift-drag moves selected items together in shelf order')

        move(85, 90); pointer('press'); move(110, 90)
        pointer('move 1500 1100 1600 1200'); pointer('release'); time.sleep(.9)
        assert manifest() == original
        assert 'Native drag started' in (root/'pantry.log').read_text()
        check('Selected groups start a native drag without changing shelf order')

        key('Home'); time.sleep(.35)
        # Sort across two columns with the existing Shift-only gesture.
        keyboard = start(['wtype', '-M', 'shift', '-s', '2200', '-m', 'shift'], 'sort-keyboard')
        time.sleep(.2); move(85, 90); pointer('press')
        move(110, 90); snapshot('rotated-sort'); move(400, 90); pointer('release')
        assert keyboard.wait(timeout=5) == 0
        wait(lambda: manifest() == [original[1], original[2], original[0], original[3]], 'Shift sort')
        key('z', ctrl=True); wait(lambda: manifest() == original, 'Undo sort')
        check('Shift-drag sorts square hit targets and Undo restores their order')

        # An ordinary drag must go through the native transfer adapter, including rejection recovery.
        for attempt in range(2):
            move(85, 90); pointer('press'); move(110, 90)
            pointer('move 1500 1100 1600 1200'); pointer('release'); time.sleep(.9)
            assert manifest() == original
        log = (root/'pantry.log').read_text()
        assert log.count('Native drag started') >= 2 and 'A drag is already active' not in log
        check('Ordinary drags use native transfer; rejecting drops neither sorts nor leaves dragging stuck')

        # Direct edge dragging exercises the client-side BeginResize request.
        move(638, 398); pointer('press'); move(645, 405); move(825, 510); pointer('release')
        wait(lambda: size()[0] > 760 and size()[1] > 450, 'Native corner resize')
        resized = size(); time.sleep(.6); snapshot('resized-by-pointer')
        check('Dragging a window corner resizes both dimensions')

        # A fixed fixture size provides repeatable narrow-column hit coordinates.
        run(['swaymsg', f'[pid={app.pid}] resize set width 340 px height 280 px'])
        wait(lambda: size() == (340, 280), 'Narrow grid')
        pointer('move 1500 1100 1600 1200'); key('Home'); time.sleep(.6)
        narrow = color_box('narrow')
        assert abs((narrow[2]-narrow[0])-(narrow[3]-narrow[1])) <= 1
        key('Down'); key('c', ctrl=True)
        wait(lambda: clipboard_is('🍞'.encode()), 'Two-column navigation')
        control('add', 'text', 'https://ovenl.ing/pantry')
        control('add', 'files', str(note))
        control('add', 'text', 'Last note')
        wait(lambda: len(manifest()) == 7, 'More rows')
        assert size() == (340, 280), 'Imports must not resize the grid'
        move(300, 150)
        before_scroll = snapshot('wheel-scroll-before').read_bytes()
        pointer('wheel -120', .3)
        assert snapshot('wheel-scroll-after').read_bytes() != before_scroll
        assert manifest()[-1]['content']['kind'] == 'text'
        key('End'); key('c', ctrl=True); snapshot('scrolled-end')
        assert size() == (340, 280)
        before_delete = manifest(); key('Delete')
        wait(lambda: len(manifest()) == 6, 'Delete')
        key('z', ctrl=True); wait(lambda: manifest() == before_delete, 'Undo delete')
        assert note.read_bytes() == b'Original file fixture'
        check('Narrow resizing reflows square rows; navigation scrolls, imports keep the size, and Delete is undoable')

        control('hide'); wait(lambda: window() is None, 'Hidden')
        control('show'); wait(lambda: size() == (340, 280), 'Restored size')
        focus(); time.sleep(.6)
        check('Hide/show retains the manually resized dimensions')
        control('config', 'set', 'theme', 'darcula')
        time.sleep(4)
        snapshot('switch-to-darcula')
        wait(lambda: theme() == 'darcula' and size() == (340, 280), 'Darcula grid')
        time.sleep(1); snapshot('darcula')
        control('config', 'set', 'theme', 'plain')
        wait(lambda: theme() == 'plain' and size() == (340, 280), 'Return to resized grid')
        time.sleep(.7)
        assert manifest() == before_delete
        check('Live color-theme switching preserves contents and the resized grid')

        run(['swaymsg', f'[pid={app.pid}] resize set width 640 px height 400 px'])
        wait(lambda: size() == (640, 400), 'Gallery size'); focus(); key('Home'); time.sleep(.6)
        with Image.open(snapshot('plain-final')) as image:
            assert image.convert('RGB').getpixel((2, 2)) == (38, 69, 87)
            assert image.convert('RGB').getpixel((637, 397)) == (38, 69, 87)
            assert image.convert('RGB').getpixel((320, 2)) == (241, 243, 246)
        for scale in (1.5, 2):
            run(['swaymsg', f'output HEADLESS-1 scale {scale}'])
            focus(); time.sleep(.7)
            scaled = color_box(f'plain-scale-{scale}')
            assert abs((scaled[2]-scaled[0])-(scaled[3]-scaled[1])) <= 1
        run(['swaymsg', 'output HEADLESS-1 scale 1']); focus(); time.sleep(.5)
        check('The full window paints after resizing; squares stay square at fractional and double density')
        for palette, background in {
            'dracula': (40, 42, 54), 'darcula': (43, 43, 43),
            'catppuccin': (30, 30, 46), 'catppuccin-latte': (239, 241, 245),
            'nord': (46, 52, 64), 'gruvbox': (40, 40, 40),
            'solarized-dark': (0, 43, 54), 'tokyo-night': (26, 27, 38),
        }.items():
            control('config', 'set', 'theme', palette)
            wait(lambda: theme() == palette, 'Saved grid palette')
            time.sleep(.4)
            assert size() == (640, 400) and manifest() == before_delete
            with Image.open(snapshot('theme-'+palette)) as image:
                assert image.convert('RGB').getpixel((320, 2)) == background
                assert image.convert('RGB').getpixel((2, 2)) == (38, 69, 87)
        check('Eight regular palettes switch live with rounded corners and preserve size and contents')
        control('config', 'set', 'theme', 'plain'); wait(lambda: theme() == 'plain', 'Restore plain palette')
        move(600, 320)
        zoom_key = start(['wtype', '-M', 'ctrl', '-s', '8000', '-m', 'ctrl'], 'zoom-in-keyboard')
        time.sleep(.2)
        square_widths = []
        for tick in range(5):
            pointer('wheel 120', .25)
            bounds = color_box(f'zoom-square-{tick+1}')
            square_widths.append(bounds[2]-bounds[0])
        assert all(a >= b for a, b in zip(square_widths, square_widths[1:])) \
            and square_widths[0] > square_widths[-1] == 40, square_widths
        time.sleep(.45)
        transition = None
        for attempt in range(3):
            pointer('wheel 120', .25)
            transition = color_box(f'row-transition-{attempt}')
            if transition[2]-transition[0] <= 45:
                break
            time.sleep(.3)
        assert transition[2]-transition[0] <= 45, 'Wheel must reach preview rows'
        assert transition[0] < 60 and transition[1] > 100, 'First row frame must use column layout'
        assert zoom_key.wait(timeout=9) == 0
        control('config', 'set', 'view.row_width', '320')
        wait(lambda: saved_view().get('row_width') == 320,
             'Wide row baseline saved')
        time.sleep(.5)
        with Image.open(snapshot('compact-rows')) as image:
            image = image.convert('RGB')
            assert image.getpixel((320, 40)) != image.getpixel((320, 39)), 'Header bottom border'
            assert image.getpixel((160, 80)) == (255, 255, 255), 'Row background'
            assert image.getpixel((330, 80)) == (255, 255, 255), 'Wrapped second column'
            assert image.getpixel((25, 80)) == (255, 255, 255), 'Text uses the full row without a preview square'
            swatch = [image.getpixel((x, y)) for y in range(117, 141) for x in range(27, 51)]
            assert sum(pixel == (255, 0, 255) for pixel in swatch) > 500, 'Row preview has no type badge'
            assert image.getpixel((18, 120)) != (255, 0, 255) \
                and image.getpixel((19, 120)) == (255, 0, 255), 'Row border remains visible beside preview'
            assert image.getpixel((20, 109)) != (255, 0, 255) \
                and image.getpixel((58, 109)) == (255, 0, 255), 'Only the left preview corners are rounded'
        def compact_preview(path, color):
            with Image.open(path) as image:
                image = image.convert('RGB')
                pixels = image.load()
                points = [(x, y) for y in range(image.height) for x in range(image.width)
                          if pixels[x, y][0] > 245 and pixels[x, y][1] < 8
                          and (pixels[x, y][2] < 8 if color == 'red' else pixels[x, y][2] > 245)]
                assert points, f'{color} row is missing'
                xs, ys = zip(*points)
                assert max(xs) - min(xs) < 46 and max(ys) - min(ys) < 46, \
                    f'{color} color spilled beyond its row preview'
                return len(points), ((min(xs)+max(xs))/2, (min(ys)+max(ys))/2)
        def red_preview(label):
            path = snapshot(label)
            compact_preview(path, 'magenta')
            return compact_preview(path, 'red')
        zoom_key = start(['wtype', '-M', 'ctrl', '-s', '1800', '-m', 'ctrl'], 'rapid-row-wheel-keyboard')
        time.sleep(.2)
        for tick in range(8):
            pointer('wheel 120', .01)
            if tick == 0:
                wait(lambda: saved_view().get('row_width') == 160,
                     'One Ctrl+wheel step reaches minimum row width')
            compact_preview(snapshot(f'rapid-row-wheel-{tick}'), 'magenta')
        assert zoom_key.wait(timeout=5) == 0
        wait(lambda: saved_view().get('row_width') == 160,
             'Ctrl+scroll reaches the minimum row width')
        check('Rapid Ctrl+scroll down shortens rows to the limit without square frames')
        control('add', 'text', '#ff0000')
        wait(lambda: len(manifest()) == len(before_delete) + 1, 'Compact insertion')
        added = manifest()
        time.sleep(.4)
        red_preview('compact-added')
        keyboard = start(['wtype', '-M', 'shift', '-s', '2200', '-m', 'shift'], 'compact-sort-keyboard')
        time.sleep(.2); move(210, 130); pointer('press'); move(230, 130); move(70, 80)
        held = red_preview('compact-reorder-held')
        pointer('release', 0)
        frames = [red_preview('compact-reorder-transition-0')]
        wait(lambda: manifest()[0] == added[-1], 'Compact row reorder')
        frames.extend(red_preview(f'compact-reorder-transition-{i}') for i in range(1, 4))
        assert keyboard.wait(timeout=5) == 0
        time.sleep(.4)
        settled = red_preview('compact-reordered')
        distance = lambda a, b: ((a[0]-b[0])**2 + (a[1]-b[1])**2)**.5
        assert distance(held[1], settled[1]) > 8, 'Dragged row must travel to another slot'
        assert any(distance(held[1], frame[1]) > 2 and distance(frame[1], settled[1]) > 2
                   and frame[0] > settled[0] * .8 for frame in frames), \
            'Dragged row must remain visible while moving into its new slot'
        key('z', ctrl=True); wait(lambda: manifest() == added, 'Undo compact row reorder')
        key('End'); key('Delete'); wait(lambda: manifest() == before_delete, 'Remove compact insertion')
        check('Dragged rows move visibly into their new slots without losing their preview')

        def gap_white(path):
            with Image.open(path) as image:
                image = image.convert('RGB')
                return sum(all(channel > 250 for channel in image.getpixel((x, y)))
                           for y in range(70, 91) for x in range(349, 353))
        assert gap_white(snapshot('rows-before-resize')) == 0
        run(['swaymsg', f'[pid={app.pid}] resize set width 640 px height 260 px'])
        wait(lambda: size() == (640, 260), 'Compact resize to three rows per column')
        resize_frames = [snapshot(f'rows-resize-transition-{i}') for i in range(6)]
        for frame in resize_frames:
            compact_preview(frame, 'magenta')
        time.sleep(.4)
        assert gap_white(snapshot('rows-resize-settled')) == 0
        assert any(gap_white(frame) > 20 for frame in resize_frames), \
            'Rows must cross the column gap while resizing'
        run(['swaymsg', f'[pid={app.pid}] resize set width 640 px height 400 px'])
        wait(lambda: size() == (640, 400), 'Restore compact window height')
        time.sleep(.4)
        check('Resizing animates row movement across columns')
        zoom_key = start(['wtype', '-M', 'ctrl', '-s', '7000', '-m', 'ctrl'], 'zoom-out-keyboard')
        time.sleep(.2)
        for _ in range(17): pointer('wheel -120', .2)
        assert zoom_key.wait(timeout=8) == 0
        time.sleep(.5)
        large = color_box('zoom-larger-squares')
        assert large[2]-large[0] > idle[2]-idle[0], 'Wheel must enlarge squares beyond the default'
        wait(lambda: saved_view().get('mode') == 'squares' and saved_view().get('square_size', 0) > 128,
             'Shelf view saved')
        persisted_view = saved_view()
        assert persisted_view['mode'] == 'squares' and persisted_view['square_size'] > 128
        assert size() == (640, 400) and manifest() == before_delete
        check('Wheel shrinks and enlarges squares; preview rows wrap without square flashes or type badges')
        # Keep the Alt device alive for the physical gesture, then remove it.
        # Its lifetime follows the compositor fence instead of a sleep budget.
        keyboard = start(['wtype', '-M', 'alt', '-s', '600000'], 'window-move-keyboard')
        try:
            time.sleep(.2)
            window_moves.append(drag_window(pointer, lambda: window()['rect'], (600, 250), app_log, 'Alt window move'))
        finally:
            keyboard.terminate()
            keyboard.wait(timeout=5)
        check('Alt-drag moves the shelf window')
        stop_shelf('plain-test')
        app = start_shelf('plain-test', 'restart')
        wait(lambda: size() == (640, 400), 'Restart plain'); time.sleep(.7)
        assert theme() == 'plain' and manifest() == before_delete
        reopened = color_box('reopened-large-squares')
        assert reopened[2]-reopened[0] > idle[2]-idle[0], 'Saved square size must return'
        check('An explicit plain appearance, saved square size, and all content persist after restarting')
        window_moves.append(drag_window(pointer, lambda: window()['rect'], (320, 22), app_log, 'Header window move'))
        check('Dragging the shelf-name header moves the window')
        stop_shelf('plain-test')
        config_dir = root/'config/ing.ovenl.pantry'
        config_dir.mkdir(parents=True, exist_ok=True)
        (config_dir/'config.nix.toml').write_text('theme = "dracula"\n[view]\nmode = "rows"\nsquare_size = 80\n')
        (config_dir/'config.toml').write_text('theme = "darcula"\n[view]\nsquare_size = 96\n')
        app = start_shelf('global-view', 'global-view')
        wait(window, 'Global view shelf mapped')
        run([binary, '--shelf', 'global-view', 'add', 'text', '#ff0000'])
        global_manifest = root/'data/ing.ovenl.pantry/global-view/manifest.json'
        wait(lambda: global_manifest.exists() and len(json.loads(global_manifest.read_text())['items']) == 1,
             'Global view item saved')
        time.sleep(.7)
        with Image.open(snapshot('global-default-rows')) as image:
            pixels = image.convert('RGB')
            assert pixels.getpixel((8, 80)) == (43, 43, 43), 'Writable theme overrides Nix theme'
            red = [(x, y) for y in range(60, 105) for x in range(18, 180)
                   if (lambda c: c[0] > 245 and c[1] < 8 and c[2] < 8)(pixels.getpixel((x, y)))]
            assert red and max(x for x, _ in red)-min(x for x, _ in red) < 46, 'Global rows render immediately'
        assert not (root/'data/ing.ovenl.pantry/global-view/appearance.json').exists()
        assert not (root/'data/ing.ovenl.pantry/global-view/view.json').exists()
        assert not (root/'config/ing.ovenl.pantry/shelves/global-view.toml').exists()
        run([binary, '--shelf', 'global-view', 'config', 'set', 'view.mode', 'squares'])
        wait(lambda: saved_view('global-view').get('mode') == 'squares',
             'Running shelf view setting saved')
        time.sleep(.4)
        with Image.open(snapshot('live-config-squares')) as image:
            pixels = image.convert('RGB')
            red = [(x, y) for y in range(50, 170) for x in range(18, 180)
                   if (lambda c: c[0] > 245 and c[1] < 8 and c[2] < 8)(pixels.getpixel((x, y)))]
            assert red and max(x for x, _ in red)-min(x for x, _ in red) > 50, 'Running view must switch to squares'
        stop_shelf('global-view')
        check('Global overlays initialize rows and theme; config set switches a running shelf to squares')

        app = start_shelf('media-view', 'media-view')
        wait(window, 'Media view mapped')
        media_manifest = root/'data/ing.ovenl.pantry/media-view/manifest.json'
        def media_items():
            return json.loads(media_manifest.read_text())['items'] if media_manifest.exists() else []
        run([binary, '--shelf', 'media-view', 'add', 'text', 'A longer plain text note'])
        wait(lambda: len(media_items()) == 1, 'Media text saved')
        link = 'https://example.com/watch?v=one#part'
        run([binary, '--shelf', 'media-view', 'add', 'text', link])
        wait(lambda: len(media_items()) == 2, 'Link saved without a network preview')
        check('Text and link items need no external preview helper')
        pasted_url = b'https://youtu.be/foobar?foo=bar#foobar'
        publisher = subprocess.Popen(['wl-copy', '--foreground', '--type', 'text/plain;charset=utf-8'],
                                     env=env, stdin=subprocess.PIPE,
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        processes.append(publisher)
        publisher.stdin.write(pasted_url); publisher.stdin.close()
        def text_published():
            try:
                return run(['wl-paste', '-n', '-t', 'text/plain;charset=utf-8']) == pasted_url
            except subprocess.CalledProcessError:
                return False
        wait(text_published, 'Text clipboard published')
        key('v', ctrl=True)
        wait(lambda: len(media_items()) == 3, 'Ordinary URL paste')
        assert media_items()[-1]['content']['kind'] == 'link'
        key('v', ctrl=True, shift=True)
        wait(lambda: len(media_items()) == 4, 'Plain URL paste')
        assert media_items()[-1]['content'] == {'kind': 'text', 'bytes': len(pasted_url)}
        check('Ctrl+Shift+V imports the clipboard text without link styling')
        stop_shelf('media-view')
        (root/'results.json').write_text(json.dumps({'passed': passed, 'native_wayland': True,
                                                   'pointer_resized_to': resized,
                                                   'window_moves': window_moves}, indent=2)+'\n')
    finally:
        if app and app.poll() is None:
            try:
                (root/'last-window.json').write_text(json.dumps(window(), indent=2))
                if window(): snapshot('last-window')
            except (OSError, subprocess.SubprocessError): pass
        for process in reversed(processes):
            if process.poll() is None: process.terminate()
        for process in reversed(processes):
            try: process.wait(timeout=5)
            except subprocess.TimeoutExpired: process.kill(); process.wait()
        for stream in streams: stream.close()


if __name__ == '__main__':
    main()
