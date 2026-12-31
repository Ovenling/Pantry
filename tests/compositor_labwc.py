#!/usr/bin/env python3
"""Native LabWC qualification without compositor window-query assumptions."""
import io
import json
import os
from pathlib import Path
import re
import signal
import tempfile
import time
import traceback
import uuid

from PIL import Image
from compositor_session import PROJECT, Session


def qualify_labwc(report, binary, driver, renderer, window_management=True):
    report.mkdir()
    root = Path(tempfile.mkdtemp(prefix='pantry-native-comp-', dir='/tmp'))
    result = dict(compositor='labwc', renderer=renderer, runtime=str(root), checks=[],
                  unsupported=['remembered absolute placement: LabWC exposes no suitable window geometry API'],
                  status='failed')
    session = Session(root, report, driver)
    session.env['PANTRY_RENDERER'] = renderer
    data = root / 'data/ing.ovenl.pantry'
    color = (13, 244, 171)

    def check(label):
        result['checks'].append(label)
        print(f'PASS labwc: {label}', flush=True)

    def cli(*args, input=None):
        command = session.run([str(binary), *args], input=input)
        assert command.returncode == 0, (args, command.stdout.decode(errors='replace'),
                                          command.stderr.decode(errors='replace'))
        return command.stdout

    def shelf(name, *args, input=None):
        return cli('--shelf', name, *args, input=input)

    def items(name):
        path = data / name / 'manifest.json'
        return json.loads(path.read_text())['items'] if path.exists() else []

    def payload(name, item):
        content = item['content']
        kind = content['kind']
        if kind == 'reference':
            return kind, os.fsdecode(bytes(content['path']['unix'])), content['directory']
        suffix = 'png' if kind == 'png' else 'txt'
        return kind, (data / name / 'objects' / (uuid.UUID(item['id']).hex + '.' + suffix)).read_bytes()

    def marker(label):
        image = session.screenshot(label)
        return [(i % image.width, i // image.width) for i, pixel in enumerate(image.get_flattened_data())
                if pixel == color]

    def visible(label):
        points = marker(label)
        return points if len(points) > 100 else None

    def hidden(label):
        return not marker(label)

    def click(x, y):
        session.point('move', x, y)
        session.point('press')
        session.point('release')

    def focus_shelf():
        points = session.wait(lambda: visible('focus-shelf'), 'Shelf image was not visible')
        x = sum(p[0] for p in points) / len(points)
        y = sum(p[1] for p in points) / len(points)
        click(x, y)
        return x, y

    def start_daemon(tag):
        process = session.launch([str(binary), '--daemon', '--managed-shelf', 'Source',
                                  '--managed-shelf', 'Target'], tag,
                                 env=session.env | {'WAYLAND_DEBUG': 'client'})
        session.wait(lambda: (root / 'ing.ovenl.pantry/Source.sock').is_socket() and
                     (root / 'ing.ovenl.pantry/Target.sock').is_socket(), 'Managed sockets missing')
        assert process.poll() is None
        return process

    def stop_peer(process):
        os.killpg(process.pid, signal.SIGTERM)
        process.wait(timeout=10)

    def peer(mode, path, mime='image/png'):
        env = session.env | {
            'GI_TYPELIB_PATH': session.env['PANTRY_TEST_GTK_TYPELIB_PATH'] + ':' + session.env.get('GI_TYPELIB_PATH', ''),
            'GDK_BACKEND': 'wayland', 'GSK_RENDERER': 'cairo',
        }
        process = session.launch(['gjs', '-m', str(PROJECT / 'tests/compositor_peer.js'), mode, str(path), mime],
                                 'peer-' + mode, env=env)
        session.wait(lambda: 'ready' in (report / ('peer-' + mode + '.log')).read_text(), 'GTK peer did not start')
        return process

    def drag(start, end, pantry_source=False):
        previous = (report / 'daemon.log').read_text().count('Native drag started')
        session.point('move', start[0] - 12, start[1])
        session.point('move', *start)
        session.point('press')
        session.point('move', start[0] + 35, start[1])
        if pantry_source:
            session.wait(lambda: (report / 'daemon.log').read_text().count('Native drag started') > previous,
                         'Pantry native drag did not start')
        for step in range(1, 8):
            session.point('move', start[0] + (end[0] - start[0]) * step / 7,
                          start[1] + (end[1] - start[1]) * step / 7)
        time.sleep(.25)
        session.point('release')

    try:
        # These fixed positions belong to this isolated test compositor, not the
        # user's desktop and not Pantry's remembered-placement implementation.
        rules = (PROJECT / 'nix/labwc-window-rules.xml').read_text() if window_management else ''
        config = root / 'config/labwc'
        config.mkdir()
        (config / 'rc.xml').write_text('''<labwc_config><core><decoration>client</decoration></core>
<desktops number="2"><popupTime>0</popupTime></desktops>
<keyboard><default />
 <keybind key="C-A-Right"><action name="GoToDesktop" to="right" wrap="yes"/></keybind>
 <keybind key="C-A-S-Right"><action name="GoToDesktop" to="left" wrap="yes"/></keybind>
</keyboard>
<windowRules>
 <windowRule identifier="ing.ovenl.pantry" title="Pantry · Source">
  <action name="MoveTo" x="80" y="80"/><action name="ResizeTo" width="640" height="400"/>
 </windowRule>
 <windowRule identifier="ing.ovenl.pantry" title="Pantry · Target">
  <action name="MoveTo" x="80" y="80"/><action name="ResizeTo" width="640" height="400"/>
 </windowRule>
 <windowRule title="Pantry native test peer">
  <action name="MoveTo" x="760" y="650"/><action name="ResizeTo" width="440" height="180"/>
 </windowRule>
 <windowRule title="Pantry stacking cover">
  <action name="MoveTo" x="40" y="40"/><action name="ResizeTo" width="720" height="480"/>
 </windowRule>
</windowRules>''' + rules + '</labwc_config>\n')
        session.start('labwc')
        (report / 'registry.txt').write_bytes(session.run(['wayland-info'], check=True).stdout)
        daemon = start_daemon('daemon')
        assert hidden('startup-hidden')
        check('managed_startup_hidden')
        text = '  Native Pantry\r\n\tЖ и 🍞\n'
        reference = root / 'Original reference.txt'
        reference.write_bytes(b'original bytes\x00\xff')
        stream = io.BytesIO()
        Image.new('RGB', (48, 32), color).save(stream, format='PNG')
        png = stream.getvalue()
        expected = [('text', text.encode()), ('png', png), ('reference', str(reference), False)]
        shelf('Source', 'add', '--background', 'text', '--', text)
        shelf('Source', 'add', '--background', input=png)
        shelf('Source', 'add', '--background', 'files', str(reference))
        session.wait(lambda: len(items('Source')) == 3, 'Background imports missing')
        assert [payload('Source', item) for item in items('Source')] == expected
        assert hidden('hidden-imports')
        check('exact_background_text_png_reference_imports')
        shelf('Source', 'show')
        session.wait(lambda: visible('shown'), 'Shelf did not render')
        log = (report / 'daemon.log').read_text()
        assert 'Wayland native transfers ready' in log and 'ing.ovenl.pantry' in log
        check('native_wayland_shelf_rendering')
        if window_management:
            points = session.wait(lambda: visible('before-cover'), 'Shelf marker missing')
            marker_point = (round(sum(x for x, _ in points) / len(points)),
                            round(sum(y for _, y in points) / len(points)))
            env = session.env | {
                'GI_TYPELIB_PATH': session.env['PANTRY_TEST_GTK_TYPELIB_PATH'] + ':' + session.env.get('GI_TYPELIB_PATH', ''),
                'GDK_BACKEND': 'wayland', 'GSK_RENDERER': 'cairo',
            }
            cover = session.launch(['gjs', '-m', str(PROJECT / 'tests/compositor_labwc_cover.js')],
                                   'cover', env=env)
            session.wait(lambda: 'focused' in (report / 'cover.log').read_text(), 'Cover did not receive focus')
            shelf('Source', 'hide')
            session.wait(lambda: session.screenshot('cover-alone').getpixel(marker_point) == (216, 32, 112),
                         'Cover did not occupy the marker position')
            shelf('Source', 'show')
            session.wait(lambda: visible('shelf-over-cover'), 'Shelf failed to reopen above cover')
            focus_shelf()
            focused = (report / 'cover.log').read_text().count('focused')
            click(50, 50)
            session.wait(lambda: (report / 'cover.log').read_text().count('focused') > focused,
                         'Cover did not regain focus')
            session.wait(lambda: session.screenshot('above-focused-cover').getpixel(marker_point) == color,
                         'Focused cover hid the shelf marker')
            image = session.screenshot('above-focused-cover-evidence')
            assert sum(1 for p in image.get_flattened_data() if p == (216, 32, 112)) > 100, \
                'Cover pixels were not visible around the shelf'
            session.key('Right', ctrl=True, alt=True)
            session.wait(lambda: (im := session.screenshot('workspace-two')) and
                         im.getpixel((50, 50)) != (216, 32, 112) and im.getpixel(marker_point) == color,
                         'Workspace switch did not hide ordinary cover while retaining shelf')
            session.key('Right', ctrl=True, alt=True, shift=True)
            session.wait(lambda: (im := session.screenshot('workspace-one')) and
                         im.getpixel((50, 50)) == (216, 32, 112) and im.getpixel(marker_point) == color,
                         'Original workspace did not restore cover and shelf')
            stop_peer(cover)
            check('shelf_above_focused_ordinary_window')
            check('shelf_visible_across_workspaces')
        for _ in range(3):
            shelf('Source', 'hide')
            session.wait(lambda: hidden('hidden'), 'Shelf pixels remained after hide')
            shelf('Source', 'show')
            session.wait(lambda: visible('reopened'), 'Shelf did not render on reopen')
        check('rendered_hide_show_repeated')
        for index, mime in enumerate(('text/plain;charset=utf-8', 'image/png', 'text/uri-list')):
            focus_shelf()
            session.key('Home')
            for _ in range(index):
                session.key('Right')
            session.key('c', ctrl=True)
            shelf('Source', 'hide')
            session.wait(lambda: hidden('copy-hidden'), 'Copied shelf stayed visible')
            destination = root / ('foreign-clipboard-' + str(index))
            consumer = peer('clipboard', destination, mime)
            session.wait(lambda: destination.exists() and 'received' in (report / 'peer-clipboard.log').read_text(),
                         'Independent GTK clipboard receive failed')
            received = destination.read_bytes()
            if index < 2:
                assert received == expected[index][1]
            else:
                assert received.decode().splitlines() == [reference.as_uri()]
            stop_peer(consumer)
            shelf('Source', 'show')
            session.wait(lambda: visible('copy-restored'), 'Source failed to reopen')
        check('exact_text_png_uri_clipboard_to_gtk_after_source_hide')
        focus_shelf()
        session.key('Home')
        session.key('c', ctrl=True)
        shelf('Source', 'hide')
        session.wait(lambda: hidden('source-hidden-before-target'), 'Source failed to hide')
        shelf('Target', 'show')
        # The isolated fixture places this initially empty shelf at (80,80).
        # Successful paste below is the focus and native clipboard fence.
        time.sleep(.5)
        click(180, 150)
        session.key('v', ctrl=True)
        session.wait(lambda: len(items('Target')) == 1, 'Same-client clipboard paste failed')
        assert payload('Target', items('Target')[0]) == expected[0]
        session.key('z', ctrl=True)
        session.wait(lambda: len(items('Target')) == 0, 'Undo target paste failed')
        shelf('Target', 'hide')
        shelf('Source', 'show')
        session.wait(lambda: visible('source-after-target'), 'Source failed to reopen after target')
        check('same_client_clipboard_after_source_hide')
        focus_shelf()
        session.key('Home')
        session.key('Delete')
        session.wait(lambda: len(items('Source')) == 2, 'Delete failed')
        session.key('z', ctrl=True)
        session.wait(lambda: len(items('Source')) == 3, 'Undo failed')
        session.key('z', ctrl=True, shift=True)
        session.wait(lambda: len(items('Source')) == 2, 'Redo failed')
        session.key('z', ctrl=True)
        session.wait(lambda: len(items('Source')) == 3, 'Second undo failed')
        assert [payload('Source', item) for item in items('Source')] == expected
        session.wait(lambda: (points := visible('undo-repaint')) and
                     sum(x for x, _ in points) / len(points) > 220,
                     'Undo did not render the restored item order')
        check('native_selection_delete_undo_redo')
        png_path = root / 'fixture.png'
        png_path.write_bytes(png)
        received = root / 'received.png'
        target = peer('target', received)
        start = focus_shelf()
        drag(start, (980, 740), pantry_source=True)
        session.wait(lambda: received.exists() and 'received' in (report / 'peer-target.log').read_text(),
                     'Independent GTK drop did not complete')
        assert received.read_bytes() == png
        stop_peer(target)
        check('exact_png_drag_out_to_gtk')
        source = peer('source', png_path)
        drag((980, 740), (170, 330))
        session.wait(lambda: len(items('Source')) == 4, 'Incoming GTK PNG drop failed')
        assert payload('Source', items('Source')[-1]) == ('png', png)
        stop_peer(source)
        focus_shelf()
        session.key('z', ctrl=True)
        session.wait(lambda: len(items('Source')) == 3, 'Undo incoming drop failed')
        check('exact_png_drag_in_from_gtk')
        focus_shelf()
        session.key('Escape')
        session.wait(lambda: hidden('escape-hidden'), 'Escape failed to hide shelf')
        assert daemon.poll() is None
        check('escape_hides_without_stopping_daemon')
        settings_re = re.compile(r'(xdg_toplevel[#@]\d+)\.set_title\("Pantry Settings"\)')
        cli('settings')
        session.wait(lambda: settings_re.search((report / 'daemon.log').read_text()),
                     'Native Settings toplevel was not created')
        titles = settings_re.findall((report / 'daemon.log').read_text())
        assert len(titles) == 1, titles
        cli('settings')
        time.sleep(.5)
        assert settings_re.findall((report / 'daemon.log').read_text()) == titles, 'Settings created another toplevel'
        session.key('F4', alt=True)
        session.wait(lambda: titles[0] + '.destroy()' in (report / 'daemon.log').read_text(),
                     'Settings toplevel did not close')
        assert daemon.poll() is None
        check('native_settings_singleton_close_keeps_daemon')
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        restarted = start_daemon('restarted')
        assert [payload('Source', item) for item in items('Source')] == expected
        shelf('Source', 'show')
        session.wait(lambda: visible('restart'), 'Shelf did not render after restart')
        assert reference.read_bytes() == b'original bytes\x00\xff'
        cli('--stop-daemon')
        assert restarted.wait(timeout=15) == 0
        check('persistent_contents_restart')
        result['status'] = 'passed'
    except Exception:
        result['error'] = traceback.format_exc()
        print(result['error'], flush=True)
        try:
            session.screenshot('failure')
        except Exception:
            pass
    finally:
        session.close()
        (report / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result
