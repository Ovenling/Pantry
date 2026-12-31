#!/usr/bin/env python3
"""Persistence and Undo/Redo through real windows in an isolated native Wayland session.

Uses a private XDG_DATA_HOME, compositor, clipboard and synthetic files. SIGKILL
targets only the fixture's own Pantry process after a committed change.
"""
import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time
import uuid

from compositor_session import isolated_environment
from native_smoke import wait_for


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--driver', required=True, type=Path)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-native-persistence-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = isolated_environment(os.environ, root)
    env.update(XDG_CURRENT_DESKTOP='sway',
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman')
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1600x1100\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                      'focus_follows_mouse no\noutput * bg #264557 solid_color\n'
                      'for_window [app_id="ing.ovenl.pantry"] floating enable\n')
    processes, streams, passed = [], [], []
    app, log_path = None, None

    def start(command, name, **kwargs):
        stream = (root/(name+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream, **kwargs)
        processes.append(process)
        return process

    def run(command, **kwargs):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=15, **kwargs).stdout

    def control(*flags, name='main'):
        return run([binary, '--shelf', name, *flags])

    def launch(label, *shelves):
        nonlocal app, log_path
        log_path = root/(label+'.log')
        managed = [flag for shelf in shelves for flag in ('--managed-shelf', shelf)]
        app = start([binary, '--daemon', '--managed-shelf', 'main', *managed], label)

        def ready():
            assert app.poll() is None, log_path.read_text()
            return ('Restored ' in log_path.read_text() and
                    all((root/'ing.ovenl.pantry'/f'{name}.sock').is_socket()
                        for name in ('main', *shelves)))

        wait_for(ready, 'Managed shelves restored')

    def manifest(name='main'):
        path = root/'data/ing.ovenl.pantry'/name/'manifest.json'
        return json.loads(path.read_bytes())['items'] if path.exists() else []

    def ids(name='main'):
        return [item['id'] for item in manifest(name)]

    def count(expected, name='main'):
        wait_for(lambda: len(manifest(name)) == expected, f'{name}: {expected} committed jars')
        time.sleep(.15)  # Give the committed snapshot one UI pass.

    def window():
        def visit(node):
            if node.get('pid') == app.pid and node.get('name') == 'Pantry · main': return node
            return next((found for child in node.get('nodes', [])+node.get('floating_nodes', [])
                         if (found := visit(child))), None)
        return visit(json.loads(run(['swaymsg', '-r', '-t', 'get_tree'])))

    def show():
        control('show'); wait_for(lambda: window() is not None, 'Show restored pantry')
        run(['swaymsg', f"[con_id={window()['id']}] move position 40 35, focus"])
        time.sleep(.3)

    def key(key, ctrl=False, shift=False):
        run(['wtype', *(['-M', 'ctrl'] if ctrl else []), *(['-M', 'shift'] if shift else []),
             '-k', key, *(['-m', 'shift'] if shift else []), *(['-m', 'ctrl'] if ctrl else []), '-s', '120'])

    def undo(expected):
        key('z', ctrl=True); count(expected)

    def redo(expected):
        key('z', ctrl=True, shift=True); count(expected)

    def copy(mime='text/plain;charset=utf-8'):
        key('c', ctrl=True); time.sleep(.2)
        return run(['wl-paste', '-n', '-t', mime])

    def check(label):
        passed.append(label); print('PASS:', label, flush=True)

    def close():
        run([binary, '--stop-daemon']); assert app.wait(timeout=10) == 0

    try:
        start(['sway', '--unsupported-gpu', '-c', str(config)], 'compositor')
        wait_for(lambda: list(root.glob('sway-ipc.*.sock')) and list(root.glob('wayland-*.lock')), 'Private compositor')
        env['WAYLAND_DISPLAY'] = next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        start(['wtype', '-s', '600000'], 'keyboard')
        exact = '  A saved note\r\n\tЖ\n'
        color = '  color(display-p3 0.2 0.7 0.4)\n'
        launch('hidden')
        control('add', 'text', '--background', exact, color)
        count(2); assert window() is None
        control('add', 'text', '--background', 'Received while hidden'); count(3)
        original_ids = ids(); close()
        check('Initial and IPC imports commit while hidden; quit flushes without a renderer')

        launch('restored', 'work'); assert window() is None; assert ids() == original_ids
        control('add', 'text', '--background', 'Independent work', name='work')
        count(1, 'work')
        work_ids = ids('work')
        show()
        key('z', ctrl=True); time.sleep(.2); assert ids() == original_ids
        key('Home'); assert copy() == exact.encode()
        key('Right'); assert copy() == color.encode()
        check('Restart restores exact text, CSS source and order; history starts empty and pantries stay independent')

        original = root/'Original reference.txt'; original.write_bytes(b'original bytes\x00\xff')
        folder = root/'Original folder'; folder.mkdir()
        control('show', str(original), str(folder)); count(5); batch_ids = ids()
        undo(3); redo(5); assert ids() == batch_ids
        assert original.read_bytes() == b'original bytes\x00\xff' and folder.is_dir()
        undo(3)
        check('A file/folder import is one undoable batch, with stable identities and untouched originals')

        png = (Path(__file__).resolve().parent/'fixtures/previews/preview-colors.png').read_bytes()
        def paste_image(label):
            publisher = start(['wl-copy', '--foreground', '--type', 'image/png'], label, stdin=subprocess.PIPE)
            publisher.stdin.write(png); publisher.stdin.close()
            def published():
                result = subprocess.run(['wl-paste', '-n', '-t', 'image/png'],
                                        env=env, capture_output=True, timeout=15)
                return result.returncode == 0 and result.stdout == png

            wait_for(published, 'Private image publisher')
            key('v', ctrl=True)
        paste_image('image-source'); count(4)
        png_id = ids()[-1]; blob = root/'data/ing.ovenl.pantry/main/objects'/(uuid.UUID(png_id).hex+'.png')
        assert blob.read_bytes() == png and copy('image/png') == png
        # Undo a deletion before the departure has settled, then re-copy the restored jar.
        key('Delete'); wait_for(lambda: len(manifest()) == 3, 'Delete PNG')
        key('z', ctrl=True); count(4); assert ids()[-1] == png_id
        assert copy('image/png') == png
        time.sleep(.6); run(['grim', str(root/'undo-restored-image.png')])
        control('hide'); wait_for(lambda: window() is None, 'Hide with history')
        show(); undo(3); assert blob.exists()  # Undo the addition; redo owns the bytes.
        control('add', 'text', 'New branch'); count(4); assert not blob.exists()
        assert run(['wl-paste', '-n', '-t', 'image/png']) == png
        key('z', ctrl=True, shift=True); time.sleep(.2); assert len(manifest()) == 4
        check('Deleted PNGs undo during animation; hide keeps history; branching frees saved bytes while active clipboard bytes remain valid')

        driver_log = (root/'input-driver.log').open('w'); streams.append(driver_log)
        driver = subprocess.Popen([str(args.driver.resolve())], env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=driver_log, text=True)
        processes.append(driver)
        assert select.select([driver.stdout], [], [], 10)[0] and driver.stdout.readline().strip() == 'ready'
        def pointer(command):
            driver.stdin.write(command+'\n'); driver.stdin.flush()
            assert select.select([driver.stdout], [], [], 10)[0]
            assert driver.stdout.readline().strip() == 'ok'; time.sleep(.1)
        key('Home')
        before = ids()
        rect = window()['rect']
        top = rect['y'] + 90
        left = rect['x']
        keyboard = start(['wtype', '-M', 'shift', '-s', '1800', '-m', 'shift'], 'sort-shift')
        time.sleep(.15)
        pointer(f'move {left + 85} {top} 1600 1100'); pointer('press')
        pointer(f'move {left + 110} {top} 1600 1100')
        pointer(f'move {left + 400} {top} 1600 1100'); pointer('release')
        assert keyboard.wait(timeout=5) == 0
        expected = [before[1], before[2], before[0], before[3]]
        wait_for(lambda: ids() == expected, 'Shift drag commits reordered jars')
        key('z', ctrl=True); wait_for(lambda: ids() == before, 'Undo sort')
        key('z', ctrl=True, shift=True); wait_for(lambda: ids() == expected, 'Redo sort')
        check('Native Shift-drag sorting, Ctrl+Z and Ctrl+Shift+Z persist the expected order')

        paste_image('persisted-image-source'); count(5)
        durable_png = ids()[-1]
        control('add', 'files', str(original), str(folder)); count(7)
        saved_ids = ids(); saved = (root/'data/ing.ovenl.pantry/main/manifest.json').read_bytes()
        app.kill(); app.wait(timeout=5)
        # Simulate objects left by a process dying before atomic manifest replacement.
        directory = root/'data/ing.ovenl.pantry/main'
        orphan = directory/'objects'/(uuid.uuid4().hex+'.png'); orphan.write_bytes(png); orphan.chmod(0o600)
        temporary = directory/('.tmp-'+uuid.uuid4().hex); temporary.write_bytes(b'incomplete'); temporary.chmod(0o600)
        moved = original.with_name('Moved original.txt'); original.rename(moved)
        launch('crash-recovered', 'work')
        assert window() is None and ids() == saved_ids
        assert not orphan.exists() and not temporary.exists()
        assert (directory/'manifest.json').read_bytes() == saved
        show(); key('Home')
        for _ in range(saved_ids.index(durable_png)): key('Right')
        assert copy('image/png') == png
        time.sleep(.8); run(['grim', str(root/'crash-recovered.png')])
        assert moved.read_bytes() == b'original bytes\x00\xff' and folder.is_dir()
        assert ids('work') == work_ids
        check('SIGKILL recovery restores PNG bytes and jar order, keeps missing references, removes abandoned objects, and stays hidden until shown')

        key('z', ctrl=True); time.sleep(.2); assert ids() == saved_ids
        # Force an actual commit failure in private fixture data, then retry.
        manifest_path = directory/'manifest.json'; backup = directory/'manifest.backup'
        manifest_path.rename(backup); manifest_path.mkdir()
        key('Delete'); wait_for(lambda: 'Change not saved; jars unchanged:' in log_path.read_text(), 'Save failure diagnostic')
        assert copy('image/png') == png
        manifest_path.rmdir(); backup.rename(manifest_path)
        assert ids() == saved_ids
        key('Delete'); count(6); undo(7); assert ids() == saved_ids
        check('An actual failed commit leaves the selected jar usable and does not consume history; retry and undo succeed')
        close()
        assert ids('work') == work_ids
        assert (directory/'manifest.json').exists() and ids() == saved_ids
        assert all(p.stat().st_mode & 0o077 == 0 for p in directory.rglob('*'))
        (root/'results.json').write_text(json.dumps({'passed': passed}, indent=2)+'\n')
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=4)
                except subprocess.TimeoutExpired: process.kill(); process.wait()
        for stream in streams: stream.close()


if __name__ == '__main__':
    main()
