#!/usr/bin/env python3
"""Exercise production error reporting on private Wayland and D-Bus sessions.

The mock records protocol calls; it does not display notifications on the desktop.
No personal clipboard, compositor, notification bus, or saved pantry is accessed.
"""
import argparse
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import tempfile
import threading
import time

from native_smoke import wait_for


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--driver', required=True, type=Path)
    parser.add_argument('--server', required=True, type=Path)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-native-notifications-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = dict(os.environ)
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK',
                'HYPRLAND_INSTANCE_SIGNATURE', 'DBUS_SESSION_BUS_ADDRESS'):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"), XDG_CONFIG_HOME=str(root / "config"),
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/bus',
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1',
               WLR_RENDERER='pixman', LIBGL_ALWAYS_SOFTWARE='1')
    (root/'sway.conf').write_text(
        'output HEADLESS-1 resolution 1920x1000\nseat seat0 fallback true\nxwayland disable\n'
        'default_border pixel 0\ndefault_floating_border pixel 0\nfocus_follows_mouse no\n')
    (root/'bus.conf').write_text(
        '<busconfig><type>session</type><listen>unix:path='+str(root)+'/bus</listen>'
        '<auth>EXTERNAL</auth><policy context="default"><allow own="*"/>'
        '<allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>')
    processes, streams, passed = [], [], []
    stalled_socket, stalled_peers = None, []

    def start(command, label, **kwargs):
        stream = (root/(label+'.log')).open('wb'); streams.append(stream)
        p = subprocess.Popen(command, env=env, stdout=stream, stderr=stream, **kwargs)
        processes.append(p)
        return p

    def run(command, **kwargs):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=12, **kwargs).stdout

    def control(name, *flags):
        return run([binary, '--shelf', name, *flags])

    def clipboard_types():
        # An empty selection is normal while the new foreground owner connects.
        return subprocess.run(['wl-paste', '--list-types'], env=env, capture_output=True,
                              timeout=5).stdout

    def log(name):
        return (root/(name+'.log')).read_text(errors='replace')

    def notices():
        path = root/'notifications.jsonl'
        # The service can still be appending the last record. Parse only newline-
        # terminated records; malformed complete records must still fail the test.
        return [json.loads(line) for line in path.read_text().split('\n')[:-1]] if path.exists() else []

    def notice(name, needle):
        return next((n for n in reversed(notices()) if f'· {name} —' in n['summary']
                     and needle.lower() in (n['summary']+' '+n['body']).lower()), None)

    def expect(name, needle):
        wait_for(lambda: notice(name, needle), f'{name}: missing notification for {needle}')
        return notice(name, needle)

    def manifest(name):
        path = root/'data/ing.ovenl.pantry'/name/'manifest.json'
        return json.loads(path.read_text())['items'] if path.is_file() else []

    def count(name, expected):
        wait_for(lambda: len(manifest(name)) == expected, f'{name}: committed count {expected}')

    def window(pid):
        def visit(node):
            if node.get('pid') == pid: return node
            return next((n for child in node.get('nodes', [])+node.get('floating_nodes', [])
                         if (n := visit(child))), None)
        return visit(json.loads(run(['swaymsg', '-r', '-t', 'get_tree'])))

    def focus(p):
        wait_for(lambda: window(p.pid) is not None, 'Window mapped')
        run(['swaymsg', f'[pid={p.pid}] floating enable, move position 40 35, focus'])
        time.sleep(.25)

    def key(value, ctrl=True, shift=False):
        run(['wtype', *(['-M', 'ctrl'] if ctrl else []), *(['-M', 'shift'] if shift else []),
             '-k', value, *(['-m', 'shift'] if shift else []),
             *(['-m', 'ctrl'] if ctrl else []), '-s', '180'])

    def pointer(command):
        driver.stdin.write(command+'\n'); driver.stdin.flush()
        assert select.select([driver.stdout], [], [], 5)[0], 'Input driver timeout'
        assert driver.stdout.readline().strip() == 'ok'
        time.sleep(.1)

    def click_jar():
        pointer('move 160 145'); pointer('press'); pointer('release')

    def launch(name, *flags):
        p = start([binary, '--shelf', name, *flags], name)
        wait_for(lambda: 'Restored ' in log(name), f'{name}: restore')
        return p

    def quit_app(name, p):
        control(name, 'quit')
        assert p.wait(timeout=6) == 0, log(name)

    def server(label):
        p = start([str(args.server.resolve())], label, stdin=subprocess.PIPE)
        wait_for(lambda: 'ready' in log(label), 'Notification server ready')
        return p

    def check(label):
        passed.append(label); print('PASS:', label, flush=True)

    try:
        start(['dbus-daemon', '--nofork', '--config-file='+str(root/'bus.conf')], 'dbus')
        wait_for(lambda: (root/'bus').exists(), 'Private bus startup')
        mock = server('server')
        start(['sway', '--unsupported-gpu', '-c', str(root/'sway.conf')], 'sway')
        wait_for(lambda: list(root.glob('wayland-*')) and list(root.glob('sway-ipc.*.sock')), 'Sway startup')
        env['WAYLAND_DISPLAY'] = next(p.name for p in root.glob('wayland-*') if not p.name.endswith('.lock'))
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        start(['wtype', '-s', '600000'], 'keyboard')
        driver = subprocess.Popen([str(args.driver.resolve())], env=env, text=True,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        processes.append(driver)
        assert select.select([driver.stdout], [], [], 5)[0]
        assert driver.stdout.readline().strip() == 'ready'

        app = launch('main', '--text', 'Synthetic notification control')
        count('main', 1); focus(app); time.sleep(1); click_jar(); key('c')
        assert run(['wl-paste', '--no-newline', '--type', 'text/plain;charset=utf-8']) == b'Synthetic notification control'
        key('z'); count('main', 0); key('z', shift=True); count('main', 1)
        time.sleep(.6)
        pointer('move 160 145'); pointer('press'); pointer('move 195 145')
        time.sleep(.2); pointer('move 1100 600'); pointer('release')
        wait_for(lambda: 'Drag cancelled.' in log('main'), 'Cancelled native drag')
        control('main', 'hide'); wait_for(lambda: window(app.pid) is None, 'Hide control')
        control('main', 'show'); focus(app); time.sleep(.5)
        assert not notices(), notices()
        check('Successful save/copy/Undo/Redo, cancelled drag and hide/show stay quiet')

        run(['wl-copy', 'clear']); key('v')
        first = expect('main', 'clipboard')
        for _ in range(4): key('v')
        time.sleep(.3)
        assert len(notices()) == 1, notices()
        assert first['app_name'] == 'Pantry' and first['replaces_id'] == 0
        assert first['app_icon'] == first['desktop_entry'] == 'ing.ovenl.pantry'
        assert first['actions'] == [] and first['urgency'] == 1
        assert first['suppress_sound'] is True and first['expire_timeout'] == -1
        check('Empty clipboard has actionable desktop metadata; repeated failures are suppressed')

        source = start(['wl-copy', '--foreground', '--type', 'image/png'], 'invalid-png', stdin=subprocess.PIPE)
        source.stdin.write(b'synthetic invalid PNG'); source.stdin.close()
        wait_for(lambda: b'image/png' in clipboard_types(), 'PNG clipboard source')
        key('v'); expect('main', 'couldn’t add items'); count('main', 1)
        check('Malformed image paste reports an import failure and preserves the shelf')

        unsupported = start(['wl-copy', '--foreground', '--type', 'application/x-pantry-unsupported'],
                            'unsupported', stdin=subprocess.PIPE)
        unsupported.stdin.write(b'fixture'); unsupported.stdin.close()
        wait_for(lambda: b'application/x-pantry-unsupported' in clipboard_types(), 'Unsupported source')
        key('v'); expect('main', 'No supported clipboard format'); count('main', 1)
        check('Unsupported clipboard formats report a transfer failure without inserting a jar')

        hidden = launch('hidden', 'background', str(root/'missing-original'))
        expect('hidden', 'couldn’t add items')
        assert window(hidden.pid) is None and manifest('hidden') == []
        check('Failed imports notify while the pantry has never mapped a window')

        original = root/'original.txt'; original.write_text('original fixture data')
        file_app = launch('file', str(original)); count('file', 1)
        focus(file_app); time.sleep(.8); click_jar(); key('c')
        control('file', 'hide'); wait_for(lambda: window(file_app.pid) is None, 'Hide copied file')
        original.unlink()
        received = subprocess.run(['wl-paste', '--no-newline', '--type', 'text/uri-list'],
                                  env=env, capture_output=True, timeout=12)
        assert received.stdout == b'', 'Missing original unexpectedly transferred'
        expect('file', 'transfer failed')
        assert window(file_app.pid) is None
        check('Native file transfer failures notify immediately with the window hidden')

        saved = launch('save', 'background', '--text', 'Keep this committed jar')
        count('save', 1)
        target = root/'data/ing.ovenl.pantry/save/manifest.json'
        content = target.read_bytes(); target.unlink(); target.mkdir()
        control('save', 'background', '--text', 'Cannot commit this jar')
        error = expect('save', 'couldn’t save changes')
        assert 'Jars unchanged' in error['body'] and 'permissions' in error['body']
        target.rmdir(); target.write_bytes(content)
        control('save', 'show'); focus(saved); time.sleep(.8)
        click_jar(); key('c')
        assert run(['wl-paste', '--no-newline', '--type', 'text/plain;charset=utf-8']) == b'Keep this committed jar'
        assert len(manifest('save')) == 1
        check('Actual manifest replacement failure reports save guidance and retains committed contents')

        corrupt = launch('corrupt', 'background', '--text', 'fixture')
        count('corrupt', 1); quit_app('corrupt', corrupt)
        bad = root/'data/ing.ovenl.pantry/corrupt/manifest.json'; bad.write_text('{invalid fixture')
        failed = start([binary, '--shelf', 'corrupt', 'background'], 'corrupt-restart')
        assert failed.wait(timeout=6) != 0
        expect('corrupt', 'couldn’t open Pantry')
        assert bad.read_text() == '{invalid fixture'
        check('Startup corruption reaches the desktop before exit and keeps the original manifest')

        mock.terminate(); mock.wait(timeout=5)
        absent = launch('absent', 'background', str(root/'missing-absent'))
        wait_for(lambda: 'Desktop notification unavailable' in log('absent'), 'Missing service diagnostic')
        control('absent', 'background', '--text', 'Save without a notification service')
        count('absent', 1)
        mock = server('server-restarted')
        # A different failure detail avoids the intentional five-second duplicate gate.
        control('absent', 'background', '--text', '')
        expect('absent', 'couldn’t add items')
        check('Missing desktop service does not prevent saving; delivery recovers after service restart')

        (root/'notification-mode').write_text('reject')
        reject = launch('reject', 'background', str(root/'missing-reject'))
        wait_for(lambda: 'Fixture rejection' in log('reject'), 'Rejected Notify reply')
        control('reject', 'background', '--text', 'Save after rejected notification'); count('reject', 1)
        check('A rejected notification remains a diagnostic and does not cause recursive popups')

        (root/'notification-mode').write_text('hang')
        hang = launch('hang', 'background', str(root/'missing-hang'))
        expect('hang', 'couldn’t add items')
        began = time.monotonic()
        control('hang', 'background', '--text', 'Save during stalled notification'); count('hang', 1)
        assert time.monotonic()-began < 1.5, 'Notification blocked the save worker'
        wait_for(lambda: 'Desktop notification unavailable' in log('hang'), 'Notify deadline', seconds=4)
        assert 'timed out' in log('hang').lower() or 'Timeout' in log('hang')
        (root/'notification-mode').write_text('ok')
        control('hang', 'background', '--text', '')
        expect('hang', 'no content')
        quit_app('hang', hang)
        check('Stalled Notify calls have a deadline, leave saves responsive, and permit later recovery')

        # Accept the connection but never answer D-Bus authentication. This verifies
        # that the deadline covers connection setup, not merely the Notify method.
        stalled_socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        stalled_socket.bind(str(root/'stalled-bus')); stalled_socket.listen(8)
        stalled_socket.settimeout(.2)
        stopping = threading.Event()
        def accept_stalled():
            while not stopping.is_set():
                try: stalled_peers.append(stalled_socket.accept()[0])
                except TimeoutError: pass
        listener = threading.Thread(target=accept_stalled, daemon=True); listener.start()
        normal_address = env['DBUS_SESSION_BUS_ADDRESS']
        env['DBUS_SESSION_BUS_ADDRESS'] = f'unix:path={root}/stalled-bus'
        auth = launch('auth', 'background', str(root/'missing-auth'))
        began = time.monotonic()
        control('auth', 'background', '--text', 'Save with stalled authentication'); count('auth', 1)
        assert time.monotonic()-began < 1.5
        wait_for(lambda: 'Delivery timed out after 2 seconds' in log('auth'), 'Authentication deadline', seconds=4)
        control('auth', 'background', '--text', '')
        wait_for(lambda: log('auth').count('Import failed:') == 2, 'Second auth failure queued')
        began = time.monotonic(); quit_app('auth', auth)
        assert time.monotonic()-began < 3, 'Stalled bus prevented clean shutdown'
        env['DBUS_SESSION_BUS_ADDRESS'] = normal_address
        stopping.set(); listener.join(timeout=2)
        check('Stalled bus authentication is bounded and cannot block saving or shutdown')

        for name, p in [('main', app), ('hidden', hidden), ('file', file_app), ('save', saved),
                        ('absent', absent), ('reject', reject)]:
            quit_app(name, p)
        (root/'report.json').write_text(json.dumps({'passed': passed, 'notifications': notices()}, indent=2)+'\n')
        print(f'{len(passed)} checks passed', flush=True)
    finally:
        for p in reversed(processes):
            if p.poll() is None:
                p.terminate()
                try: p.wait(timeout=5)
                except subprocess.TimeoutExpired: p.kill(); p.wait()
        for stream in streams: stream.close()
        for peer in stalled_peers: peer.close()
        if stalled_socket: stalled_socket.close()


if __name__ == '__main__':
    main()
