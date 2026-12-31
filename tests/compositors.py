#!/usr/bin/env python3
"""Qualify Pantry in owned native Wayland compositor sessions."""
import argparse
from datetime import datetime, timezone
import errno
import hashlib
import io
import json
import os
from pathlib import Path
import tempfile
import time
import traceback
import uuid
import shutil

from PIL import Image

from compositor_session import HEIGHT, PROJECT, Session


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def pin_executable(source, destination):
    try:
        os.link(source, destination)
    except OSError as error:
        if error.errno not in (errno.EXDEV, errno.EPERM, errno.EOPNOTSUPP):
            raise
        shutil.copy2(source, destination)


def qualify(name, report, binary, driver, renderer, window_management=True, session_class=Session):
    report.mkdir()
    root = Path(tempfile.mkdtemp(prefix='pantry-native-comp-', dir='/tmp'))
    result = dict(compositor=name, renderer=renderer, runtime=str(root), checks=[], status='failed')
    session = session_class(root, report, driver)
    session.env['PANTRY_RENDERER'] = renderer
    data = root / 'data/ing.ovenl.pantry'

    def check(label):
        result['checks'].append(label)
        print(f'PASS {name}: {label}', flush=True)

    def cli(*args, input=None):
        command = session.run([str(binary), *args], input=input)
        assert command.returncode == 0, (args, command.stdout.decode(errors='replace'), command.stderr.decode(errors='replace'))
        return command.stdout

    def shelf(shelf_name, *args, input=None):
        return cli('--shelf', shelf_name, *args, input=input)

    def items(shelf_name):
        path = data / shelf_name / 'manifest.json'
        return json.loads(path.read_text())['items'] if path.exists() else []

    def payload(shelf_name, item):
        kind = item['content']['kind']
        if kind == 'reference':
            return kind, os.fsdecode(bytes(item['content']['path']['unix'])), item['content']['directory']
        extension = 'png' if kind == 'png' else 'txt'
        path = data / shelf_name / 'objects' / (uuid.UUID(item['id']).hex + '.' + extension)
        return kind, path.read_bytes()

    def windows():
        return [w for w in session.windows() if w.get('app') in ('ing.ovenl.pantry', 'ing.ovenl.pantry.settings')]

    def window(shelf_name):
        return next((w for w in windows() if w['title'] == 'Pantry · ' + shelf_name), None)

    def focus(shelf_name):
        session.focus(session.wait(lambda: window(shelf_name), f'{shelf_name} mapped'))

    def copy_selection():
        # The GUI prepares Copy asynchronously. A compositor input roundtrip
        # does not mean the client has published the new selection yet.
        log = report / 'daemon.log'
        published = log.read_text().count('Clipboard offer published')
        session.key('c', ctrl=True)
        session.wait(lambda: log.read_text().count('Clipboard offer published') > published,
                     'Native clipboard selection was not published')

    def center(w):
        # The matrix has one logical output at (0, 0). Compare independently
        # observed compositor geometry with the stored monitor-relative center.
        return [w['x'] + w['width'] / 2, w['y'] + w['height'] / 2]

    def near(a, b):
        return all(abs(x - y) <= 3 for x, y in zip(a, b))

    color = (13, 244, 171)

    def marker(name):
        image = session.screenshot(name)
        return sum(1 for pixel in image.get_flattened_data() if pixel == color)

    def rendered_png(shelf_name, label):
        w = window(shelf_name)
        if not w or (window_management and not w.get('floating', w.get('above'))) or w['width'] < 400 or w['height'] < 200:
            return False
        image = session.screenshot(label)
        # Item 1's opaque PNG interior, away from headers and neighboring tiles.
        # Sample an area so a compositor-drawn cursor cannot hide the one point
        # left under it by the preceding drag. This fences actual view readiness.
        x, y = int(w['x'] + 200), int(w['y'] + 80)
        if not (0 <= x and 0 <= y and x + 50 <= image.width and y + 50 <= image.height):
            return False
        return sum(pixel == color for pixel in image.crop((x, y, x + 50, y + 50)).get_flattened_data()) > 100

    def start_daemon(tag):
        process = session.launch([str(binary), '--daemon', '--managed-shelf', 'Source',
                                  '--managed-shelf', 'Target'], tag,
                                 env=session.env | {'WAYLAND_DEBUG': 'client'})
        session.wait(lambda: (root / 'ing.ovenl.pantry/Source.sock').is_socket() and
                     (root / 'ing.ovenl.pantry/Target.sock').is_socket(), 'Daemon managed sockets')
        assert process.poll() is None, 'Daemon exited during startup'
        return process

    try:
        session.start(name)
        registry = session.run(['wayland-info'], check=True)
        (report / 'registry.txt').write_bytes(registry.stdout)
        (report / 'environment.json').write_text(json.dumps({
            k: session.env.get(k) for k in ('WAYLAND_DISPLAY', 'SWAYSOCK', 'NIRI_SOCKET',
                                          'XDG_CURRENT_DESKTOP', 'DBUS_SESSION_BUS_ADDRESS', 'DBUS_SYSTEM_BUS_ADDRESS')
        }, indent=2))
        daemon = start_daemon('daemon')
        assert not windows(), 'Managed shelves must start hidden'
        check('managed_startup_hidden')

        original_text = '  Native Pantry\r\n\tЖ и 🍞\n'
        reference = root / 'Original reference.txt'
        reference.write_bytes(b'original bytes\x00\xff')
        image_stream = io.BytesIO()
        Image.new('RGB', (48, 32), color).save(image_stream, format='PNG')
        png = image_stream.getvalue()
        shelf('Source', 'add', '--background', 'text', '--', original_text)
        shelf('Source', 'add', '--background', input=png)
        shelf('Source', 'add', '--background', 'files', str(reference))
        session.wait(lambda: len(items('Source')) == 3, 'Background imports persisted')
        expected = [('text', original_text.encode()), ('png', png), ('reference', str(reference), False)]
        assert [payload('Source', item) for item in items('Source')] == expected
        assert not windows(), 'Background import mapped a window'
        assert marker('hidden-imports') == 0, 'Hidden shelf rendered pixels'
        check('exact_background_text_png_reference_imports')

        shelf('Source', 'show')
        session.wait(lambda: window('Source'), 'Source window did not map')
        session.wait(lambda: marker('shown') > 100, 'Shelf PNG did not render')
        source = window('Source')
        assert source['native'] and source['pid'] == daemon.pid, source
        assert 'Wayland native transfers ready' in (report / 'daemon.log').read_text()
        (report / 'source-window.json').write_text(json.dumps(source, indent=2))
        check('native_wayland_rendering_and_shared_pid')

        if window_management:
            session.wait(lambda: (w := window('Source')) and w.get('floating', w.get('above')), 'Shelf did not become floating/above')
            if name in ('sway', 'gnome', 'plasma', 'wayfire', 'mangowc'):
                assert window('Source').get('sticky'), 'Shelf must follow workspaces where supported'
            session.resize(window('Source'), 640, 400)
            session.place(window('Source'), 180, 150)
            observed_center = center(window('Source'))
            placement = root / 'state/ing.ovenl.pantry/Source/window.json'
            session.wait(lambda: placement.exists(), 'Window placement was not saved')
            session.wait(lambda: near(json.loads(placement.read_text())['center'], observed_center), 'Moved placement not captured')
            saved = json.loads(placement.read_text())
            (report / 'moved-placement.json').write_text(json.dumps(saved, indent=2))
            check('floating_stacking_and_placement_capture')

        for _ in range(3):
            shelf('Source', 'hide')
            session.wait(lambda: not window('Source'), 'Shelf remained mapped after hide')
            assert marker('hidden') == 0, 'Hide left shelf pixels'
            shelf('Source', 'show')
            session.wait(lambda: window('Source'), 'Shelf did not reopen')
            session.wait(lambda: marker('reopened') > 100, 'Reopened shelf did not render')
            if window_management:
                session.wait(lambda: near(center(window('Source')), saved['center']), 'Reopen did not restore actual placement')
            assert daemon.poll() is None
        check('rendered_hide_show_repeated')

        for index, expected_payload in enumerate(expected):
            focus('Source')
            session.key('Home')
            for _ in range(index):
                session.key('Right')
            copy_selection()
            # Destroying the source view must keep its native offer alive.
            shelf('Source', 'hide')
            session.wait(lambda: not window('Source'), 'Source did not hide after Copy')
            shelf('Target', 'show')
            focus('Target')
            session.key('v', ctrl=True)
            session.wait(lambda: len(items('Target')) == index + 1, f'Native clipboard paste {index} failed')
            actual = payload('Target', items('Target')[-1])
            assert actual == expected_payload, (index, actual, expected_payload)
            shelf('Target', 'hide')
            session.wait(lambda: not window('Target'), 'Target did not hide')
            shelf('Source', 'show')
            session.wait(lambda: marker('clipboard-restored') > 100, 'Source did not restore')
        check('exact_native_text_png_uri_clipboard_after_source_hide')

        # Mutter routes selection to a client, rather than to each surface.
        # Both shelves share the same native display and must handle changes
        # without relying on a detour through a foreign application's focus.
        shelf('Target', 'show')
        session.wait(lambda: len(windows()) == 2, 'Two visible clipboard shelves')
        session.wait(lambda: rendered_png('Target', 'two-visible-ready'), 'Visible clipboard target did not render')
        for index in (0, 1):
            focus('Source')
            session.key('Home')
            if index:
                session.key('Right')
            copy_selection()
            focus('Target')
            session.key('v', ctrl=True)
            session.wait(lambda: len(items('Target')) == 4, 'Clipboard change between visible shelves failed')
            actual = payload('Target', items('Target')[-1])
            assert actual == expected[index], (index, actual, expected[index])
            session.key('z', ctrl=True)
            session.wait(lambda: len(items('Target')) == 3, 'Undo visible-shelf paste')
        shelf('Target', 'hide')
        session.wait(lambda: not window('Target'), 'Visible clipboard target did not hide')
        check('clipboard_changes_between_simultaneously_visible_shelves')

        focus('Source')
        session.key('Home')
        session.key('Delete')
        session.wait(lambda: len(items('Source')) == 2, 'Native Delete failed')
        session.key('z', ctrl=True)
        session.wait(lambda: len(items('Source')) == 3, 'Native Undo failed')
        assert [payload('Source', item) for item in items('Source')] == expected
        session.key('z', ctrl=True, shift=True)
        session.wait(lambda: len(items('Source')) == 2, 'Native Redo failed')
        session.key('z', ctrl=True)
        session.wait(lambda: len(items('Source')) == 3, 'Native Undo after Redo failed')
        check('native_selection_delete_undo_redo')

        if window_management:
            # Exercise independent clients, both transfer directions, and exact
            # original PNG bytes. Only the test peer gets explicit fixture rules.
            def peer(mode, path, mime='image/png'):
                env = session.env | {
                    'GI_TYPELIB_PATH': session.env['PANTRY_TEST_GTK_TYPELIB_PATH'] + ':' + session.env.get('GI_TYPELIB_PATH', ''),
                    'GDK_BACKEND': 'wayland', 'GSK_RENDERER': 'cairo',
                }
                process = session.launch(['gjs', '-m', str(PROJECT / 'tests/compositor_peer.js'), mode, str(path), mime],
                                         'peer-' + mode, env=env)
                target = session.wait(lambda: next((w for w in session.windows() if w['pid'] == process.pid), None),
                                      'Independent GTK peer did not map')
                session.arrange_peer(target)
                return process, next(w for w in session.windows() if w['pid'] == process.pid)

            def drag(start, end, pantry_source=False, gtk_source=False):
                previous = (report / 'daemon.log').read_text().count('Native drag started')
                peer_log = report / 'peer-source.log'
                peer_trace = peer_log.read_text() if gtk_source else ''
                # The first enter in a nested KWin window can carry only a
                # frame. A second distinct motion commits the hit-test point
                # before the button, as a physical pointer approach does.
                session.point('move', max(1, start[0] - 12), start[1])
                session.point('move', *start)
                if gtk_source:
                    session.wait(lambda: peer_log.read_text().count('pointer\n') > peer_trace.count('pointer\n'),
                                 'Independent GTK source did not receive the pointer')
                session.point('press')
                session.point('move', start[0] + 35, start[1])
                if pantry_source:
                    session.wait(lambda: (report / 'daemon.log').read_text().count('Native drag started') > previous,
                                 'Pantry did not start a native drag at the pressed item')
                if gtk_source:
                    session.wait(lambda: peer_log.read_text().count('drag-begin\n') > peer_trace.count('drag-begin\n'),
                                 'Independent GTK source did not start its native drag')
                for step in range(1, 8):
                    session.point('move', start[0] + (end[0] - start[0]) * step / 7,
                                  start[1] + (end[1] - start[1]) * step / 7)
                time.sleep(.25)
                session.point('release')

            for index, mime in enumerate(('text/plain;charset=utf-8', 'image/png', 'text/uri-list')):
                focus('Source')
                session.key('Home')
                for _ in range(index):
                    session.key('Right')
                copy_selection()
                shelf('Source', 'hide')
                session.wait(lambda: not window('Source'), 'Clipboard source remained mapped')
                destination = root / ('foreign-clipboard-' + str(index))
                peer_process, consumer = peer('clipboard', destination, mime)
                session.focus(consumer)
                session.wait(lambda: destination.exists() and 'received' in (report / 'peer-clipboard.log').read_text(),
                             'Independent GTK clipboard consumer received no complete data')
                received = destination.read_bytes()
                if index < 2:
                    assert received == expected[index][1], 'Independent clipboard bytes changed'
                else:
                    assert received.decode().splitlines() == [reference.as_uri()]
                session.close_window(consumer)
                assert peer_process.wait(timeout=10) == 0
                shelf('Source', 'show')
                session.wait(lambda: marker('foreign-clipboard-restored') > 100, 'Clipboard source did not restore')
            check('text_png_uri_clipboard_to_independent_gtk')

            if name in ('gnome', 'plasma', 'wayfire', 'mangowc'):
                peer_process, ordinary = peer('idle', root / 'unused')
                session.place(ordinary, 180, 150)
                session.focus(ordinary)
                assert marker('above-focused-peer') > 100, 'Focused ordinary window covered shelf pixels'
                time.sleep(.35)
                assert any(w['id'] == ordinary['id'] and w.get('focused') for w in session.windows()), 'Shelf integration stole focus'
                session.close_window(ordinary)
                assert peer_process.wait(timeout=10) == 0
                check('rendered_above_focused_native_window_without_focus_theft')

            focus('Source')
            session.place(window('Source'), 180, 150)
            png_path = root / 'fixture.png'
            png_path.write_bytes(png)
            received = root / 'received.png'
            peer_process, target = peer('target', received)
            image = session.screenshot('drag-out-before')
            coords = [(i % image.width, i // image.width) for i, p in enumerate(image.get_flattened_data()) if p == color]
            assert coords, 'PNG drag source not visible'
            source_point = (sum(x for x, _ in coords) / len(coords), sum(y for _, y in coords) / len(coords))
            target_point = (target['x'] + target['width'] / 2, min(HEIGHT - 30, target['y'] + target['height'] / 2))
            drag(source_point, target_point, pantry_source=True)
            session.wait(lambda: received.exists() and 'received' in (report / 'peer-target.log').read_text(),
                         'Independent native PNG drop was not completely received')
            assert received.read_bytes() == png, 'Outgoing drag changed original PNG bytes'
            session.close_window(target)
            assert peer_process.wait(timeout=10) == 0
            assert len(items('Source')) == 3
            check('exact_png_drag_out_to_independent_gtk')

            peer_process, source_peer = peer('source', png_path)
            focus_point = (source_peer['x'] + source_peer['width'] / 2,
                           min(HEIGHT - 30, source_peer['y'] + source_peer['height'] / 2))
            source_window = window('Source')
            destination = (source_window['x'] + 90, source_window['y'] + 250)
            drag(focus_point, destination, gtk_source=True)
            session.wait(lambda: len(items('Source')) == 4, 'Incoming independent native PNG drop did not persist')
            assert payload('Source', items('Source')[-1]) == ('png', png)
            session.close_window(source_peer)
            assert peer_process.wait(timeout=10) == 0
            focus('Source')
            session.key('z', ctrl=True)
            session.wait(lambda: len(items('Source')) == 3, 'Undo native drop failed')
            check('exact_png_drag_in_from_independent_gtk')

            shelf('Target', 'show')
            target = session.wait(lambda: window('Target'), 'Same-client drag target did not show')
            session.wait(lambda: rendered_png('Target', 'same-client-target-ready'), 'Same-client drag target did not render')
            # Resizing a restored view keeps its saved center. Wait for that
            # independent compositor correction before arranging the endpoint.
            resize_center = center(window('Target'))
            session.resize(window('Target'), 440, 200)
            session.wait(lambda: near(center(window('Target')), resize_center),
                         'Target resize-center correction did not settle')
            session.place(window('Target'), 50, 650)
            session.wait(lambda: rendered_png('Target', 'same-client-target-positioned'),
                         'Same-client drag target did not render at its arranged position')
            target = window('Target')
            source_window = window('Source')
            image = session.screenshot('same-client-drag-before')
            points = [(i % image.width, i // image.width) for i, p in enumerate(image.get_flattened_data())
                      if p == color and source_window['x'] <= i % image.width < source_window['x'] + source_window['width']
                      and source_window['y'] <= i // image.width < source_window['y'] + source_window['height']]
            assert points, 'Same-client PNG drag source not visible'
            start = (sum(x for x, _ in points) / len(points), sum(y for _, y in points) / len(points))
            # A position-aware drop inserts at the visible marker. Aim at the
            # leading half of the first item, away from the grid midpoints.
            previous = [item['id'] for item in items('Target')]
            drag(start, (target['x'] + 44, target['y'] + 102), pantry_source=True)
            session.wait(lambda: len(items('Target')) == 4, 'Same-client shelf drag did not import')
            inserted, *rest = items('Target')
            assert inserted['id'] not in previous
            assert payload('Target', inserted) == ('png', png)
            assert [item['id'] for item in rest] == previous
            assert len(items('Source')) == 3, 'Copy drag removed its source'
            focus('Target')
            session.key('z', ctrl=True)
            session.wait(lambda: len(items('Target')) == 3, 'Undo same-client drag')
            shelf('Target', 'hide')
            session.wait(lambda: not window('Target'), 'Same-client target did not hide')
            check('copy_drag_between_shelves_in_same_client')

        focus('Source')
        session.key('Escape')
        session.wait(lambda: not window('Source'), 'Escape did not hide focused shelf')
        assert daemon.poll() is None
        check('escape_hides_without_stopping_daemon')

        cli('settings')
        session.wait(lambda: len(windows()) == 1 and windows()[0]['title'] == 'Pantry Settings', 'Settings window missing')
        settings = windows()[0]
        assert settings['native'] and settings['pid'] == daemon.pid
        cli('settings')
        time.sleep(.2)
        assert len(windows()) == 1 and windows()[0]['id'] == settings['id'], 'Settings is not a singleton'
        session.screenshot('settings')
        session.focus(settings)
        session.close_window(settings)
        session.wait(lambda: not windows(), 'Settings close left a window')
        assert daemon.poll() is None
        check('native_settings_singleton_close_keeps_daemon')

        shelf('Source', 'show')
        shelf('Target', 'show')
        session.wait(lambda: len(windows()) == 2, 'Two shelves did not show together')
        assert {w['pid'] for w in windows()} == {daemon.pid}
        session.wait(lambda: rendered_png('Source', 'post-settings-source-ready'),
                     'Post-Settings source did not render')
        session.wait(lambda: rendered_png('Target', 'post-settings-target-ready'),
                     'Post-Settings target did not render')
        focus('Source')
        session.key('Home')
        copy_selection()
        focus('Target')
        session.key('v', ctrl=True)
        session.wait(lambda: len(items('Target')) == 4, 'Clipboard stopped working after Settings')
        actual = payload('Target', items('Target')[-1])
        assert actual == expected[0], (actual, expected[0])
        session.key('z', ctrl=True)
        session.wait(lambda: len(items('Target')) == 3, 'Undo post-Settings paste')
        check('native_clipboard_after_settings_lifecycle')
        shelf('Target', 'quit')
        session.wait(lambda: len(windows()) == 1, 'Quit did not release target')
        assert daemon.poll() is None
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        session.wait(lambda: not windows(), 'Stopped daemon left windows')
        check('independent_shelves_and_clean_shutdown')

        restarted = start_daemon('restarted')
        assert not windows()
        assert [payload('Source', item) for item in items('Source')] == expected
        assert [payload('Target', item) for item in items('Target')] == expected
        shelf('Source', 'show')
        session.wait(lambda: marker('restart') > 100, 'Persisted shelf failed to render after restart')
        if window_management:
            session.wait(lambda: (w := window('Source')) and w.get('floating', w.get('above')), 'Restart did not restore floating/above')
            restored = json.loads((root / 'state/ing.ovenl.pantry/Source/window.json').read_text())
            assert restored['monitor'] == saved['monitor']
            session.wait(lambda: near(center(window('Source')), saved['center']), 'Restart did not restore actual placement')
            assert near(restored['center'], saved['center']), (saved, restored)
        assert reference.read_bytes() == b'original bytes\x00\xff'
        cli('--stop-daemon')
        assert restarted.wait(timeout=15) == 0
        check('persistent_contents_and_placement_restart' if window_management else 'persistent_contents_restart')
        result['status'] = 'passed'
    except Exception:
        result['error'] = traceback.format_exc()
        print(result['error'], flush=True)
        try:
            session.screenshot('failure')
            (report / 'failure-windows.json').write_text(json.dumps(session.windows(), indent=2))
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
    parser.add_argument('--compositor', choices=('sway', 'niri', 'plasma', 'gnome', 'mangowc', 'labwc', 'wayfire'), nargs='+',
                        default=['sway', 'niri', 'plasma', 'gnome', 'mangowc', 'labwc', 'wayfire'])
    parser.add_argument('--renderer', choices=('cpu', 'glow'), default='cpu')
    parser.add_argument('--without-window-management', action='store_true', help='Core compatibility diagnostic only')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    binary, driver = args.binary.resolve(), args.driver.resolve()
    for executable in (binary, driver):
        if not executable.is_file() or not os.access(executable, os.X_OK):
            parser.error(f'Build the native test executable first: {executable}')
    output = args.output or PROJECT / 'target' / ('compositors-' + datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%fZ'))
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    # Cargo can replace build outputs while another independent check is
    # running. Pin this run to the original inodes and record their hashes.
    tested_binary = output / 'pantry'
    tested_driver = output / 'input_driver'
    pin_executable(binary, tested_binary)
    pin_executable(driver, tested_driver)
    binary_hash, driver_hash = digest(tested_binary), digest(tested_driver)
    print('Artifacts:', output, flush=True)
    results = []
    for name in args.compositor:
        if name == 'labwc':
            from compositor_labwc import qualify_labwc
            case = qualify_labwc(output / name, tested_binary, tested_driver, args.renderer, not args.without_window_management)
        elif name == 'mangowc':
            from compositor_vm import qualify_mangowc_vm
            case = qualify_mangowc_vm(output / name, tested_binary, tested_driver, args.renderer, not args.without_window_management)
        else:
            case = qualify(name, output / name, tested_binary, tested_driver, args.renderer, not args.without_window_management)
        results.append(case)
    report = dict(binary=str(binary), tested_binary=str(tested_binary), binary_sha256=binary_hash,
                  driver_sha256=driver_hash, results=results)
    (output / 'results.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps({r['compositor']: r['status'] for r in results}), flush=True)
    return 0 if all(r['status'] == 'passed' for r in results) else 1


if __name__ == '__main__':
    raise SystemExit(main())
