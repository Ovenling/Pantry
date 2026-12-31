#!/usr/bin/env python3
"""Verify confirmed shelf deletion in a private headless Sway session."""
import argparse
import json
import tomllib
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time

from thumbnail_performance import wait


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--driver', required=True, type=Path)
    parser.add_argument('--shelf', default='--all')
    args = parser.parse_args()
    shelf_name = args.shelf
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-native-deletion-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = dict(os.environ)
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK',
                'HYPRLAND_INSTANCE_SIGNATURE', 'DBUS_SESSION_BUS_ADDRESS', 'WAYLAND_DEBUG'):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"),
               XDG_CONFIG_HOME=str(root/'config'), XDG_CACHE_HOME=str(root/'cache'),
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman',
               LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2')
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1600x1200\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                      'focus_follows_mouse no\noutput * bg #264557 solid_color\n'
                      'for_window [app_id="ing.ovenl.pantry"] floating enable, move position 20 20\n')
    processes, streams, passed = [], [], []
    app = None

    def start(command, label):
        stream = (root/(label+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream)
        processes.append(process); return process

    def run(command):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=30).stdout

    def control(*flags):
        return run([binary, f'--shelf={shelf_name}', *flags])

    def start_shelf(shelf, label):
        daemon = start([binary, '--daemon', f'--managed-shelf={shelf}'], label)
        wait(lambda: (root/'ing.ovenl.pantry'/f'{shelf}.sock').exists(), 'Daemon shelf ready')
        run([binary, f'--shelf={shelf}', 'show'])
        return daemon

    def window():
        def visit(node):
            if app and node.get('pid') == app.pid and node.get('name') == f'Pantry · {shelf_name}': return node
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
        run(['swaymsg', f'[app_id="ing.ovenl.pantry" title="Pantry · {shelf_name}"] move position 20 20, focus'])

    def snapshot(label):
        w = wait(window, 'Mapped native window')
        assert not w.get('window'), 'Must use native Wayland'
        r = w['rect']; width, height = size()
        path = root/(label+'.png')
        run(['grim', '-g', f"{r['x']},{r['y']} {width}x{height}", str(path)])
        return path

    def key(key, ctrl=False, shift=False):
        run(['wtype', *(['-M', 'ctrl'] if ctrl else []), *(['-M', 'shift'] if shift else []),
             '-k', key, *(['-m', 'shift'] if shift else []), *(['-m', 'ctrl'] if ctrl else []), '-s', '250'])

    manifest_path = root/'data/ing.ovenl.pantry'/shelf_name/'manifest.json'

    def manifest():
        return json.loads(manifest_path.read_text())['items'] if manifest_path.exists() else []

    def theme():
        path = root/'config/ing.ovenl.pantry/shelves'/f'{shelf_name}.toml'
        return tomllib.loads(path.read_text()).get('theme') if path.exists() else None

    def check(message):
        passed.append(message); print('PASS:', message, flush=True)

    try:
        start(['sway', '--unsupported-gpu', '-c', str(config)], 'sway')
        wait(lambda: list(root.glob('wayland-*.lock')), 'Compositor')
        env['WAYLAND_DISPLAY'] = next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        start(['wtype', '-s', '600000'], 'keyboard')
        note = root/'Notes.pdf'; note.write_bytes(b'Original file fixture')
        app = start_shelf(shelf_name, 'pantry')
        wait(window, 'Initial shelf mapped')
        control('add', 'text', 'Ideas for the weekend', '#ff00ff', '🍞')
        wait(lambda: len(manifest()) == 3, 'Notes saved')
        control('add', 'files', str(note))
        wait(lambda: len(manifest()) == 4, 'Initial imports saved')
        wait(lambda: size() == (640, 400), 'Default resizable grid size')
        focus(); time.sleep(1.5); key('Home')
        original = manifest()
        assert theme() is None, 'The default grid must open without a saved theme'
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

        def click(x, y, right=False):
            move(x, y)
            pointer('right-press' if right else 'press')
            pointer('right-release' if right else 'release')
            time.sleep(.25)

        sibling = root/'data/ing.ovenl.pantry/other-shelf'
        run([binary, '--shelf', 'other-shelf', 'add', 'text', 'Keep this shelf'])
        run([binary, '--shelf', 'other-shelf', 'hide'])
        wait(lambda: (sibling/'manifest.json').exists(), 'Sibling saved')
        sibling_saved = (sibling/'manifest.json').read_bytes()
        time.sleep(.6)
        focus(); time.sleep(.4)

        def open_modal():
            # Use empty space so item-specific commands cannot shift the shelf actions.
            click(180, 235, right=True)
            snapshot('menu-before-confirmation')
            click(250, 360)
            time.sleep(.2)

        open_modal()
        snapshot('confirmation-light')
        key('Delete')
        key('n', ctrl=True)
        assert manifest() == original, 'Modal must block item deletion'
        assert len(list((root/'data/ing.ovenl.pantry').glob('*/manifest.json'))) == 2, 'Modal must block new shelves'
        click(245, 300)
        assert manifest() == original, 'Cancel must retain shelf contents'
        check('Cancel retains this shelf and its items')
        open_modal()
        key('Escape')
        assert window() and manifest() == original, 'Escape must cancel without hiding'
        check('Escape cancels without hiding the shelf')
        open_modal()
        run(['swaymsg', f'[app_id="ing.ovenl.pantry" title="Pantry · {shelf_name}"] resize set 200 200'])
        time.sleep(.5)
        snapshot('confirmation-small')
        key('Escape')
        run(['swaymsg', f'[app_id="ing.ovenl.pantry" title="Pantry · {shelf_name}"] resize set 640 400'])
        time.sleep(.5)
        control('config', 'set', 'theme', 'solarized-dark')
        wait(lambda: theme() == 'solarized-dark', 'Shelf preferences saved as TOML')
        placement = root / 'state/ing.ovenl.pantry' / shelf_name / 'window.json'
        wait(placement.exists, 'Window placement saved in state')
        open_modal()
        snapshot('confirmation-dark')
        click(397, 300)
        wait(lambda: not manifest_path.parent.exists(), 'Confirmed shelf removed')
        assert theme() is None and not placement.exists(), 'Shelf preferences or placement survived deletion'
        wait(lambda: not (root/'ing.ovenl.pantry'/f'{shelf_name}.sock').exists(), 'Deleted shelf closed')
        assert note.read_bytes() == b'Original file fixture'
        assert (sibling/'manifest.json').read_bytes() == sibling_saved
        run([binary, '--shelf', 'other-shelf', 'add', 'text', 'Still usable'])
        wait(lambda: len(json.loads((sibling/'manifest.json').read_text())['items']) == 2,
             'Sibling remains usable in the same daemon')
        check('Confirmed deletion removes only this shelf and keeps original files')
        run([binary, '--stop-daemon'])
        assert app.wait(timeout=15) == 0
        (root/'results.json').write_text(json.dumps({'passed': passed}, indent=2)+'\n')
    finally:
        for process in reversed(processes):
            if process.poll() is None: process.terminate()
        for process in reversed(processes):
            try: process.wait(timeout=5)
            except subprocess.TimeoutExpired: process.kill(); process.wait(timeout=5)
        for stream in streams: stream.close()

if __name__ == '__main__':
    main()
