#!/usr/bin/env python3
"""A parked shelf must draw after one toggle with no incidental input events.

Real Pantry windows render on a private headless Sway. A small Hyprland IPC
fixture completes parking/revealing without moving the native window, so there
are no compositor window events to accidentally rescue a missed worker wake.
Its Hyprland 0.57 responses include special workspaces without numeric IDs.
"""
import argparse
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import threading
import time

from native_smoke import wait_for as poll_until


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--renderer', choices=('gpu', 'cpu'), default='gpu')
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-parked-repaint-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = dict(os.environ)
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK',
                'DBUS_SESSION_BUS_ADDRESS', 'HYPRLAND_INSTANCE_SIGNATURE'):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"),
               XDG_CONFIG_HOME=str(root/'config'), XDG_CACHE_HOME=str(root/'cache'),
               XDG_CURRENT_DESKTOP='Hyprland',
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/bus',
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1',
               WLR_RENDERER='pixman', LIBGL_ALWAYS_SOFTWARE='1')
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1600x900\n'
                      'output * bg #264557 solid_color\n'
                      'xwayland disable\nfocus_follows_mouse no\n'
                      'default_border none\ndefault_floating_border none\n'
                      'for_window [app_id="ing.ovenl.pantry"] floating enable\n'
                      'for_window [title="^Pantry · g3$"] move position 40 40\n'
                      'for_window [title="^Pantry · g4$"] move position 800 40\n')
    pantry_config = root/'config/ing.ovenl.pantry'
    pantry_config.mkdir(parents=True)
    (pantry_config/'config.toml').write_text('theme = "darcula"\n[animation]\nshelf = false\nitems = false\n')
    processes, streams = [], []
    stop = threading.Event()
    hold_park, park_entered, release_park = (threading.Event() for _ in range(3))
    proxy_failed = threading.Event()
    proxy_errors = []
    held_reply_deadline = []
    lock = threading.Lock()
    states = {}
    proxy = None

    def check_proxy():
        if proxy_failed.is_set():
            raise AssertionError('Private Hyprland IPC fixture failed: ' + proxy_errors[0])

    def wait_for(predicate, message, seconds=12):
        def checked():
            check_proxy()
            return predicate()
        poll_until(checked, message, seconds=seconds)

    def start(command, label, launch_env=None):
        stream = (root/(label+'.log')).open('wb')
        streams.append(stream)
        process = subprocess.Popen(command, env=launch_env or env, stdout=stream, stderr=stream)
        processes.append(process)
        return process

    def run(command):
        check_proxy()
        result = subprocess.check_output(command, env=env, stderr=subprocess.PIPE, timeout=10)
        check_proxy()
        return result

    def windows():
        def visit(node):
            found = [node] if node.get('app_id') == 'ing.ovenl.pantry' else []
            return found + [w for child in node.get('nodes', []) + node.get('floating_nodes', []) for w in visit(child)]
        return visit(json.loads(run(['swaymsg', '-r', '-t', 'get_tree'])))

    def control(name, *command):
        run([binary, '--shelf', name, *command])

    def image():
        data = run(['grim', '-t', 'ppm', '-'])
        header, size, depth, pixels = data.split(b'\n', 3)
        assert header == b'P6' and depth == b'255'
        return tuple(map(int, size.split())), pixels

    def drawn(name):
        window = next(w for w in windows() if w['name'] == f'Pantry · {name}')
        (width, _), pixels = image()
        x, y = window['rect']['x'] + 10, window['rect']['y'] + 100
        offset = (y*width+x)*3
        return pixels[offset:offset+3] != bytes((38, 69, 87))

    def parked(name):
        with lock:
            return any(s['title'] == f'Pantry · {name}' and s['workspace']['id'] < 0 for s in states.values())

    def reply(command):
        if command == 'j/version':
            return json.dumps({'version': '0.57.0'}).encode()
        if command == 'j/monitors':
            return json.dumps([{'id': 0, 'name': 'HEADLESS-1', 'x': 0, 'y': 0,
                                'width': 1600, 'height': 900, 'scale': 1, 'transform': 0,
                                'reserved': [0, 0, 0, 0], 'focused': True}]).encode()
        if command == 'j/clients':
            result = [dict(address='0xface', pid=0, title='Other window',
                           **{'class': 'fixture'}, mapped=True, floating=True, pinned=False,
                           workspace={'address': '0xcafe', 'type': 'special', 'name': 'special:other'})]
            with lock:
                for window in windows():
                    address = hex(window['id'])
                    state = states.setdefault(address, {'workspace': {'id': 1, 'name': '1'}, 'pinned': False})
                    state['title'] = window['name']
                    rect = window['rect']
                    workspace = dict(state['workspace'])
                    if workspace['id'] < 0:
                        workspace = dict(address='0xcafe', type='special', name=workspace['name'])
                    result.append(dict(address=address, pid=window['pid'],
                                       title=window['name'], **{'class': 'ing.ovenl.pantry'},
                                       mapped=True, floating=True, pinned=state['pinned'],
                                       workspace=workspace, monitor=0,
                                       at=[rect['x'], rect['y']], size=[rect['width'], rect['height']]))
            return json.dumps(result).encode()
        selector = re.search(r'window="address:(0x[0-9a-fA-F]+)"', command)
        assert selector, command
        # Acknowledge reveal only after the host has gone back to sleep.
        workspace = re.search(r'workspace="([^"]+)"', command)
        if workspace:
            if not workspace[1].startswith('special:'):
                time.sleep(.15)
            elif hold_park.is_set():
                # Hyprland requests have a 500ms production deadline. Keep
                # this pending-park race inside it; a timeout is a test failure.
                deadline = time.monotonic() + .4
                held_reply_deadline[:] = [deadline]
                park_entered.set()
                assert release_park.wait(max(0, deadline - time.monotonic())), \
                    'Test did not release pending park within its 400ms fixture deadline'
        with lock:
            state = states[selector[1]]
            if command.startswith('/dispatch hl.dsp.window.pin('):
                state['pinned'] = 'action="enable"' in command
            elif workspace:
                name = workspace[1]
                state['workspace'] = {'id': -99 if name.startswith('special:') else int(name), 'name': name}
            elif not command.startswith(('/dispatch hl.dsp.window.set_prop(', '/dispatch hl.dsp.window.tag(')):
                raise AssertionError(command)
        return b'ok'

    def serve():
        while not stop.is_set():
            try:
                peer, _ = proxy.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            with peer:
                try:
                    response = reply(peer.recv(8192).decode())
                except Exception as error:
                    proxy_errors.append(f'{type(error).__name__}: {error}')
                    proxy_failed.set()
                    response = b'error: private compositor fixture failed'
                try:
                    peer.sendall(response)
                except (BrokenPipeError, ConnectionResetError) as error:
                    if not stop.is_set() and not proxy_failed.is_set():
                        proxy_errors.append(f'Pantry closed the IPC reply early: {error}')
                        proxy_failed.set()

    try:
        start(['sway', '--unsupported-gpu', '-c', str(config)], 'sway')
        wait_for(lambda: list(root.glob('wayland-*.lock')) and list(root.glob('sway-ipc.*.sock')), 'Private Sway')
        env['WAYLAND_DISPLAY'] = next(root.glob('wayland-*.lock')).name[:-5]
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        directory = root/'hypr/repaint-fixture'
        directory.mkdir(parents=True)
        proxy = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        proxy.bind(str(directory/'.socket.sock'))
        proxy.listen(8)
        proxy.settimeout(.1)
        threading.Thread(target=serve, daemon=True).start()
        app_env = dict(env, HYPRLAND_INSTANCE_SIGNATURE='repaint-fixture', PANTRY_RENDERER=args.renderer)
        start([binary, '--daemon', '--managed-shelf', 'g3', '--managed-shelf', 'g4'], 'pantry', app_env)
        wait_for(lambda: (root/'ing.ovenl.pantry/g4.sock').exists(), 'Managed shelves ready')
        for name in ('g3', 'g4'):
            control(name, 'show')
            wait_for(lambda: len(windows()) == (1 if name == 'g3' else 2), 'Initial shelf map')
            wait_for(lambda: drawn(name), 'Initial shelf draws')
            control(name, 'hide')
            wait_for(lambda: parked(name), 'Shelf parks')
            wait_for(lambda: not drawn(name), 'Parked shelf is transparent')
        time.sleep(.3)
        for name in ('g4', 'g3', 'g4'):
            control(name, 'toggle')
            wait_for(lambda: drawn(name), f'{name} must draw after one toggle without another shelf/input event', seconds=3)
            assert not drawn('g3' if name == 'g4' else 'g4'), 'Another shelf became visible'
            print(f'PASS: {name} draws after a single idle toggle', flush=True)
            control(name, 'toggle')
            wait_for(lambda: parked(name), 'Shelf parks again')
            wait_for(lambda: not drawn(name), 'Hidden shelf is transparent again')
        control('g4', 'show')
        wait_for(lambda: drawn('g4'), 'Shelf visible before pending-park race')
        hold_park.set()
        control('g4', 'hide')
        wait_for(park_entered.is_set, 'Parking is in flight')
        # IPC can reach the fixture before Sway presents the transparent frame.
        # Require that frame while the park reply is still held, before Show.
        wait_for(lambda: not drawn('g4'), 'Shelf must finish hiding while parking is held',
                 seconds=max(0, held_reply_deadline[0] - time.monotonic() - .12))
        control('g4', 'show')
        # IPC replies acknowledge queueing, not host consumption. A subsequent
        # background import is persisted only after the host consumes Show.
        control('g4', 'add', 'text', '--background', 'Pending-park barrier')
        manifest = root/'data/ing.ovenl.pantry/g4/manifest.json'
        wait_for(lambda: manifest.exists() and len(json.loads(manifest.read_text())['items']) == 1,
                 'Host consumed Show while parking is still in flight',
                 seconds=max(0, held_reply_deadline[0] - time.monotonic()))
        check_proxy()
        assert time.monotonic() < held_reply_deadline[0], 'Pending park must still be held before Show completes'
        release_park.set()
        wait_for(lambda: drawn('g4'), 'Show during pending parking must draw without another event', seconds=3)
        print('PASS: show during pending parking wakes and draws', flush=True)
        check_proxy()
        assert all(p.poll() is None for p in processes), 'A fixture process exited'
    finally:
        stop.set()
        release_park.set()
        if proxy:
            proxy.close()
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
        for stream in streams:
            stream.close()


if __name__ == '__main__':
    main()
