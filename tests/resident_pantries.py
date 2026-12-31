#!/usr/bin/env python3
"""Resident shelves on pure Wayland, using a private headless Sway session."""
import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time

from compositor_session import isolated_environment


def wait_for(predicate, message, seconds=12):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if predicate():
            return
        time.sleep(.05)
    raise AssertionError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--driver', required=True, type=Path)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-native-', dir='/tmp'))
    print(f'Artifacts: {root}', flush=True)
    env = isolated_environment(os.environ, root)
    env.update(WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman',
               XDG_CURRENT_DESKTOP='sway',
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/test-bus',
               DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={root}/test-bus')
    config = root / 'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1600x1100\nseat seat0 fallback true\nxwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\nfocus_follows_mouse no\nfor_window [app_id="ing.ovenl.pantry"] floating enable\nbindsym Mod4+p exec ' + binary + ' --shelf main toggle\n')
    processes, streams, passed = [], [], []

    def start(command, name, **kwargs):
        stream = (root / name).open('w')
        streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream, **kwargs)
        processes.append(process)
        return process

    def run(command, **kwargs):
        return subprocess.run(command, env=env, check=True, timeout=12, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs).stdout

    def control(name, *flags):
        return run([binary, '--shelf', name, *flags])

    def windows():
        tree = json.loads(run(['swaymsg', '-r', '-t', 'get_tree']))
        def visit(node):
            return ([node] if node.get('app_id') == 'ing.ovenl.pantry' else []) + [w for child in node.get('nodes', []) + node.get('floating_nodes', []) for w in visit(child)]
        return visit(tree)

    def shelf_window(name):
        return next((w for w in windows() if w.get('name') == f'Pantry · {name}'), None)

    def sway(command):
        result = json.loads(run(['swaymsg', '-r', command]))
        assert all(x['success'] for x in result), result

    def focus(name):
        sway(f"[con_id={shelf_window(name)['id']}] focus")
        time.sleep(.2)

    def shortcut(key):
        run(['wtype', '-M', 'ctrl', '-k', key, '-m', 'ctrl', '-s', '200'])

    def copy(name, mime='text/plain;charset=utf-8'):
        focus(name)
        shortcut('c')
        time.sleep(.15)
        return run(['wl-paste', '-n', '-t', mime])

    def check(label):
        passed.append(label)
        print(f'PASS: {label}', flush=True)

    def size(name):
        window = shelf_window(name)
        if window:
            return [window['rect']['width'], window['rect']['height']]

    def count(name):
        path = root/'data/ing.ovenl.pantry'/name/'manifest.json'
        return len(json.loads(path.read_text())['items']) if path.is_file() else 0

    def move(name, x, y):
        sway(f"[con_id={shelf_window(name)['id']}] move position {x} {y}")

    try:
        start(['sway', '--unsupported-gpu', '-c', str(config)], 'sway.log')
        wait_for(lambda: list(root.glob('wayland-*')) and list(root.glob('sway-ipc.*.sock')), 'Compositor startup')
        env['WAYLAND_DISPLAY'] = next(p.name for p in root.glob('wayland-*') if not p.name.endswith('.lock'))
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        start(['wtype', '-s', '600000'], 'keyboard.log')
        daemon = start([binary, '--daemon', '--managed-shelf', 'main'], 'daemon.log')
        wait_for(lambda: (root/'ing.ovenl.pantry/main.sock').is_socket(), 'Resident startup')
        assert daemon.poll() is None and not windows()
        check('Managed startup stays resident without mapping a shelf')
        run(['wtype', '-M', 'logo', '-k', 'p', '-m', 'logo', '-s', '300'])
        wait_for(lambda: shelf_window('main'), 'Shortcut did not show the hidden shelf')
        check('Compositor shortcut shows Pantry without XWayland')
        window = shelf_window('main')
        assert window['type'] == 'floating_con' and window.get('shell') == 'xdg_shell'
        assert size('main') == [640, 400], window
        assert window['current_border_width'] == 0
        check('Undecorated shelf opens at the default grid size')
        text = 'Recipe notes for a quiet Sunday breakfast with friends\r\n  exact whitespace\tЖ\n'
        control('main', 'add', 'text', text)
        wait_for(lambda: count('main') == 1, 'IPC text import')
        assert copy('main') == text.encode()
        control('main', 'hide')
        wait_for(lambda: not shelf_window('main'), 'Hide did not remove the window')
        assert daemon.poll() is None
        assert run(['wl-paste', '-n', '-t', 'text/plain;charset=utf-8']) == text.encode()
        check('hiding really unmaps the window and retains clipboard ownership')
        for _ in range(3):
            control('main', 'toggle')
            wait_for(lambda: shelf_window('main'), 'Toggle show failed')
            assert copy('main') == text.encode()
            control('main', 'toggle')
            wait_for(lambda: not shelf_window('main'), 'Toggle hide failed')
        check('three hide/show cycles preserve exact item bytes and clipboard operation')
        control('main', 'show')
        wait_for(lambda: shelf_window('main'), 'Show failed')
        control('work', 'new', '--background')
        control('work', 'add', 'text', '--background', 'Work pantry only')
        wait_for(lambda: count('work') == 1, 'Background import saved')
        assert not shelf_window('work')
        control('work', 'show')
        wait_for(lambda: shelf_window('work'), 'Second shelf mapped')
        check('explicit background startup with initial content remains hidden until shown')
        assert copy('work') == b'Work pantry only'
        assert copy('main') == text.encode()
        assert set(run([binary, 'list-shelves']).decode().splitlines()) == {'main', 'work'}
        check('two visible named pantries have independent contents and are discoverable')
        sway(f"[con_id={shelf_window('main')['id']}] kill")
        wait_for(lambda: not shelf_window('main'), 'Window close did not hide')
        assert daemon.poll() is None and shelf_window('work')
        control('main', 'toggle')
        wait_for(lambda: shelf_window('main'), 'Reopen after window close failed')
        assert copy('main') == text.encode()
        focus('main')
        run(['wtype', '-k', 'Escape', '-s', '200'])
        wait_for(lambda: not shelf_window('main'), 'Escape did not hide')
        assert shelf_window('work')
        check('window close and Escape hide only their own pantry')
        control('main', 'show')
        wait_for(lambda: shelf_window('main'), 'Show after Escape')
        # Create UI artifact with real synthetic items and both windows visible.
        control('main', 'add', 'text', 'https://ovenl.ing/', 'Shopping list')
        wait_for(lambda: count('main') == 3, 'More items')
        move('main', 40, 35)
        move('work', 850, 35)
        time.sleep(.4)
        run(['grim', str(root / 'two-pantries.png')])
        # Exercise the new-shelf keyboard command with native input.
        driver = subprocess.Popen([str(args.driver.resolve())], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        processes.append(driver)
        def pointer(command):
            driver.stdin.write(command + '\n'); driver.stdin.flush()
            assert select.select([driver.stdout], [], [], 10)[0]
            assert driver.stdout.readline().strip() == 'ok'
            time.sleep(.1)
        assert select.select([driver.stdout], [], [], 10)[0]
        assert driver.stdout.readline().strip() == 'ready'
        focus('main')
        shortcut('n')
        wait_for(lambda: len(windows()) == 3, 'Ctrl+N did not open an independent window')
        created = set(run([binary, 'list-shelves']).decode().splitlines()) - {'main', 'work'}
        assert len(created) == 1
        control(created.pop(), 'quit')
        wait_for(lambda: len(windows()) == 2, 'New pantry quit failed')
        check('Ctrl+N opens another independently controllable pantry')
        sway(f"[con_id={shelf_window('main')['id']}] resize set 640 420")
        wait_for(lambda: size('main') == [640, 420], 'Resizable grid accepts a new height')
        control('main', 'hide'); wait_for(lambda: not shelf_window('main'), 'Resized shelf hidden')
        control('main', 'show')
        wait_for(lambda: size('main') == [640, 420], 'Hide/show retains native dimensions')
        check('The resized shelf preserves its dimensions across hide/show')
        focus('work')
        run(['wtype', '-k', 'Delete', '-s', '200'])
        wait_for(lambda: count('work') == 0, 'Delete key')
        assert copy('main') == b'Shopping list'
        check('Delete removes the selected item only from its own pantry')
        # Real image previews and exact clipboard bytes.
        png = (Path(__file__).resolve().parent / 'fixtures/previews/preview-colors.png').read_bytes()
        publisher = start(['wl-copy', '--foreground', '--type', 'image/png'], 'preview-source.log', stdin=subprocess.PIPE)
        publisher.stdin.write(png); publisher.stdin.close()
        focus('main'); shortcut('v')
        wait_for(lambda: count('main') == 4, 'Image import')
        assert copy('main', 'image/png') == png
        sample_file = root / 'Breakfast ideas and recipes.txt'
        sample_file.write_text('Original reference stays untouched.')
        folder = root / 'Collected recipes'; folder.mkdir()
        photo = root / 'Preview image.png'; photo.write_bytes(png)
        control('work', 'add', 'files', str(sample_file), str(folder), str(photo))
        wait_for(lambda: count('work') == 3, 'Reference previews')
        time.sleep(.5)
        run(['grim', str(root / 'two-pantries.png')])
        run(['grim', '-g', '40,35 640x420', str(root / 'shelf.png')])
        control('main', 'hide'); wait_for(lambda: not shelf_window('main'), 'Preview hide')
        control('main', 'show'); wait_for(lambda: shelf_window('main'), 'Preview reopen')
        assert copy('main', 'image/png') == png
        move('main', 40, 35)
        time.sleep(.3)
        run(['grim', '-g', '40,35 640x420', str(root / 'shelf-reopened.png')])
        check('clipboard PNG and image-file previews render and survive window recreation with exact source bytes')
        focus('main')
        pointer('move 122 155 1600 1100')
        for _ in range(2): pointer('press'); pointer('release')
        assert run(['wl-paste', '-n', '-t', 'text/plain;charset=utf-8']) == text.encode()
        check('Double-clicking the wrapped note copies the complete item')
        control('main', 'add', 'text', *(f'Overflow item {i}' for i in range(8)))
        wait_for(lambda: count('main') == 12, 'Overflow items saved')
        run(['wtype', '-k', 'End', '-s', '150'])
        assert copy('main') == b'Overflow item 7'
        run(['wtype', '-k', 'Left', '-s', '150'])
        assert copy('main') == b'Overflow item 6'
        control('main', 'hide'); wait_for(lambda: not shelf_window('main'), 'Overflow hide')
        control('main', 'show'); wait_for(lambda: shelf_window('main'), 'Overflow show')
        assert copy('main') == b'Overflow item 6'
        assert size('main') == [640, 420]
        check('Overflow scrolls within the resized shelf and selection survives reopening')
        assert sample_file.read_text() == 'Original reference stays untouched.'
        assert photo.read_bytes() == png

        for name in ('main', 'work'):
            control(name, 'quit')
            wait_for(lambda: not shelf_window(name), 'Quit left a shelf mapped')
        assert set(run([binary, 'list-shelves']).decode().splitlines()) >= {'main', 'work'}
        assert daemon.poll() is None
        check('Quitting named shelves leaves their stores and the daemon available')

        new = start([binary, '--daemon', '--managed-shelf', 'main', '--replace'], 'replacement.log')
        assert daemon.wait(timeout=12) == 0
        wait_for(lambda: (root/'ing.ovenl.pantry/main.sock').is_socket(), 'Replacement ready')
        control('main', 'show')
        wait_for(lambda: shelf_window('main') and shelf_window('main')['pid'] == new.pid,
                 'Replacement daemon did not show the saved shelf')
        assert count('main') == 12
        check('Managed daemon handoff preserves named shelf contents')
        run([binary, '--stop-daemon'])
        assert new.wait(timeout=12) == 0
        (root / 'results.json').write_text(json.dumps({'passed': passed}, indent=2) + '\n')
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill(); process.wait()
        for stream in streams: stream.close()


if __name__ == '__main__':
    main()
