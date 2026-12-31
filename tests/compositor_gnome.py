#!/usr/bin/env python3
"""Qualify the optional Pantry policy in a real private GNOME Wayland Shell."""

import argparse
from datetime import datetime, timezone
import hashlib
import io
import json
import os
from pathlib import Path
import tempfile
import time
import traceback

from PIL import Image

from compositor_session import PROJECT, Session


def change_scale(session, scale):
    """Apply only to the owned Shell's documented DisplayConfig service."""
    return session.gnome("""(async()=>{
        const call=(method,args)=>new Promise((resolve,reject)=>Gio.DBus.session.call(
            'org.gnome.Mutter.DisplayConfig','/org/gnome/Mutter/DisplayConfig',
            'org.gnome.Mutter.DisplayConfig',method,args,null,0,3000,null,
            (bus,result)=>{try{resolve(bus.call_finish(result).deep_unpack());}catch(e){reject(e);}}));
        const [serial,monitors]=await call('GetCurrentState',null);
        if(monitors.length!==1)throw new Error('Expected the private single-output fixture');
        const monitor=monitors[0],mode=monitor[1].find(m=>m[6]['is-current']?.get_boolean());
        if(!mode[5].includes(SCALE))throw new Error('Requested output scale unavailable: '+mode[5]);
        await call('ApplyMonitorsConfig',new GLib.Variant('(uua(iiduba(ssa{sv}))a{sv})',
            [serial,1,[[0,0,SCALE,0,true,[[monitor[0][0],mode[0],{}]]]],{}]));
        return true;
    })()""".replace('SCALE', str(float(scale))))


def qualify(report, binary, driver):
    report.mkdir(parents=True, exist_ok=False)
    root = Path(tempfile.mkdtemp(prefix='pantry-native-comp-', dir='/tmp'))
    result = dict(compositor='gnome', runtime=str(root), status='failed', checks=[],
                  binary=str(binary), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest())
    session = Session(root, report, driver)
    session.env['PANTRY_RENDERER'] = 'cpu'
    data = root / 'data/ing.ovenl.pantry'
    marker_color = (13, 244, 171)
    title = 'Pantry · Native'

    def check(name):
        result['checks'].append(name)
        print('PASS gnome policy:', name, flush=True)

    def cli(*args, input=None):
        command = session.run([str(binary), *args], input=input)
        assert command.returncode == 0, (args, command.stdout.decode(errors='replace'),
                                         command.stderr.decode(errors='replace'))
        return command.stdout

    def shelf(*args, input=None):
        return cli('--shelf', 'Native', *args, input=input)

    def window():
        return next((w for w in session.windows() if w['title'] == title), None)

    def marker(name):
        image = session.screenshot(name)
        return sum(pixel == marker_color for pixel in image.get_flattened_data())

    def center(w):
        return [w['x'] + w['width'] / 2, w['y'] + w['height'] / 2]

    def near(first, second):
        return all(abs(a - b) <= 3 for a, b in zip(first, second))

    def extension(expression):
        return session.gnome("(async()=>{const e=(await import('resource:///org/gnome/shell/ui/main.js'))"
                             ".extensionManager.lookup('ing.ovenl.pantry').stateObj;return (" + expression + ");})()")

    def toggle_extension(enabled):
        method = 'enableExtension' if enabled else 'disableExtension'
        session.gnome(f"(await import('resource:///org/gnome/shell/ui/main.js')).extensionManager.{method}('ing.ovenl.pantry')")

    def lock_mode(enabled):
        method = 'pushMode' if enabled else 'popMode'
        session.gnome(f"(await import('resource:///org/gnome/shell/ui/main.js')).sessionMode.{method}('unlock-dialog')")

    def saved():
        path = root / 'state/ing.ovenl.pantry/Native/window.json'
        return json.loads(path.read_text()) if path.exists() else None

    def evidence(name):
        (report / (name + '-windows.json')).write_text(json.dumps(session.windows(), indent=2) + '\n')
        session.screenshot(name)

    try:
        session.start('gnome')
        result['version'] = session.run(['gnome-shell', '--version'], check=True).stdout.decode().strip()
        daemon = session.launch([str(binary), '--daemon', '--managed-shelf', 'Native'], 'daemon')
        session.wait(lambda: (root / 'ing.ovenl.pantry/Native.sock').is_socket(), 'Hidden daemon did not start')
        stream = io.BytesIO()
        Image.new('RGB', (48, 32), marker_color).save(stream, format='PNG')
        shelf('add', '--background', input=stream.getvalue())
        shelf('show')
        session.wait(lambda: marker('initial') > 100, 'Native shelf did not render')
        session.wait(lambda: (w := window()) and w['above'] and w['sticky'], 'Native shelf policy did not apply')
        assert window()['native'] and window()['pid'] == daemon.pid
        session.place(window(), 180, 150)
        moved_center = center(window())
        session.wait(lambda: saved() and near(saved()['center'], moved_center), 'Moved placement was not captured')
        evidence('placed')
        check('native_above_sticky_and_logical_placement_capture')

        # Settings shares the daemon PID but must never receive shelf privileges.
        cli('settings')
        settings = session.wait(lambda: next((w for w in session.windows()
            if w['app'] == 'ing.ovenl.pantry.settings'), None), 'Settings did not map')
        assert settings['pid'] == daemon.pid and not settings['above'] and not settings['sticky'], settings
        session.close_window(settings)
        session.wait(lambda: not any(w['app'] == 'ing.ovenl.pantry.settings'
                                    for w in session.windows()), 'Settings did not close')
        check('same_pid_settings_excluded_from_shelf_policy')

        env = session.env | {
            'GI_TYPELIB_PATH': session.env['PANTRY_TEST_GTK_TYPELIB_PATH'] + ':' + session.env.get('GI_TYPELIB_PATH', ''),
            'GDK_BACKEND': 'wayland', 'GSK_RENDERER': 'cairo',
        }
        peer = session.launch(['gjs', '-m', str(PROJECT / 'tests/compositor_peer.js'),
                               'idle', str(root / 'unused')], 'ordinary-peer', env=env)
        ordinary = session.wait(lambda: next((w for w in session.windows() if w['pid'] == peer.pid), None),
                                'Ordinary native peer did not map')
        session.place(ordinary, 180, 150)
        session.focus(ordinary)
        assert marker('above-focused-peer') > 100, 'Focused ordinary client obscured the shelf marker'
        time.sleep(.5)
        assert any(w['id'] == ordinary['id'] and w['focused'] for w in session.windows()), 'Shelf policy stole focus'
        check('rendered_above_focused_native_peer_without_focus_theft')
        session.close_window(ordinary)
        assert peer.wait(timeout=10) == 0

        before_lock = saved()
        lock_mode(True)
        session.wait(lambda: marker('locked') == 0, 'Lock mode left shelf pixels visible')
        assert extension('e._bridge !== null && e._locked() && e._states.size === 1')
        assert daemon.poll() is None
        time.sleep(.5)
        assert saved() == before_lock, 'Locked observations overwrote saved placement'
        lock_mode(False)
        session.wait(lambda: marker('unlocked') > 100, 'Unlock did not restore native shelf mapping')
        assert near(center(window()), before_lock['center'])
        assert window()['above'] and window()['sticky']
        check('shell_lock_mode_retains_bridge_hides_shelf_and_restores_without_saved_position_changes')

        shelf('hide')
        session.wait(lambda: not window(), 'Manual hide did not destroy native shelf view')
        lock_mode(True)
        lock_mode(False)
        assert not window() and marker('hidden-after-lock') == 0, 'Unlock resurrected a manually hidden shelf'
        shelf('show')
        session.wait(lambda: marker('shown-after-lock') > 100, 'Show after lock did not render')
        session.wait(lambda: near(center(window()), before_lock['center']), 'Show after lock lost saved placement')
        check('manual_hide_survives_fast_lock_unlock_and_restores_placement')

        old_id = window()['id']
        change_scale(session, 1.25)
        session.wait(lambda: session.gnome('global.display.get_monitor_geometry(0).width') == 1024,
                     'Actual Mutter output scale did not change')
        session.wait(lambda: marker('fractional-scale') > 100, 'Shelf did not render after scale change')
        assert window()['id'] == old_id and daemon.poll() is None, 'Scale change replaced the shelf or killed its daemon'
        metadata = extension('e._snapshot([...e._bridge.registry._entries.values()][0])')
        assert metadata['monitors'][0]['width'] == 1024 and metadata['monitors'][0]['height'] == 720, metadata
        assert metadata['monitors'][0]['scale'] == 1 and metadata['monitors'][0]['transform'] == 0, metadata
        (report / 'fractional-scale-metadata.json').write_text(json.dumps(metadata, indent=2) + '\n')
        shelf('hide')
        session.wait(lambda: not window(), 'Scaled shelf did not hide')
        shelf('show')
        session.wait(lambda: marker('fractional-scale-reopened') > 100, 'Scaled shelf did not reopen')
        session.wait(lambda: (w := window()) and w['x'] >= 0 and w['x'] < 1024 and w['y'] >= 32 and w['y'] < 720,
                     'Scaled restore did not keep the leading shelf area reachable')
        change_scale(session, 1)
        session.wait(lambda: session.gnome('global.display.get_monitor_geometry(0).width') == 1280,
                     'Mutter output scale did not return to one')
        session.wait(lambda: marker('scale-one-restored') > 100, 'Scale restoration lost shelf pixels')
        evidence('scale-one-restored')
        check('real_output_scale_change_uses_normalized_logical_bounds_and_reachable_restore')

        toggle_extension(False)
        session.wait(lambda: (w := window()) and not w['above'] and not w['sticky'],
                     'Extension disable did not restore ordinary window policy')
        assert marker('extension-disabled') > 100 and daemon.poll() is None
        shelf('hide')
        session.wait(lambda: not window(), 'Disabled-extension shelf did not hide')
        started = time.monotonic()
        shelf('show')
        session.wait(lambda: marker('extension-unavailable') > 100,
                     'Missing extension left an invisible shelf', timeout=5)
        result['unavailable_show_seconds'] = time.monotonic() - started
        assert not window()['above'] and not window()['sticky']
        log = (report / 'daemon.log').read_text()
        assert 'ing.ovenl.pantry' in log and 'Enable the optional' in log, log[-3000:]
        check('disable_releases_privileges_and_missing_extension_has_prompt_visible_actionable_fallback')

        toggle_extension(True)
        session.wait(lambda: extension('e._bridge !== null'), 'Extension did not restart')
        shelf('hide')
        session.wait(lambda: not window(), 'Fallback shelf did not hide')
        shelf('show')
        session.wait(lambda: (w := window()) and w['above'] and w['sticky'], 'Re-enabled extension did not reacquire shelf')
        lock_mode(True)
        session.wait(lambda: marker('locked-before-disable') == 0, 'Relock did not inhibit shelf')
        toggle_extension(False)
        lock_mode(False)
        session.wait(lambda: marker('disabled-while-locked-unlock') > 100,
                     'Disabling while locked left a permanently inhibited ordinary shelf')
        assert not window()['above'] and not window()['sticky'] and daemon.poll() is None
        check('disable_while_locked_releases_temporary_inhibit_and_preserves_ordinary_window')

        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        result['status'] = 'passed'
    except Exception:
        result['error'] = traceback.format_exc()
        print(result['error'], flush=True)
        try:
            evidence('failure')
        except Exception:
            pass
    finally:
        session.close()
        (report / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=PROJECT / 'target/debug/pantry')
    parser.add_argument('--driver', type=Path, default=PROJECT / 'target/debug/examples/input_driver')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    output = args.output or PROJECT / 'target' / ('gnome-policy-' + datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%fZ'))
    print('Artifacts:', output.resolve(), flush=True)
    result = qualify(output.resolve(), args.binary.resolve(), args.driver.resolve())
    print('GNOME policy:', result['status'], flush=True)
    return 0 if result['status'] == 'passed' else 1


if __name__ == '__main__':
    raise SystemExit(main())
