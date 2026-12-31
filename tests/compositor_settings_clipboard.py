#!/usr/bin/env python3
"""Native Settings editor clipboard checks in private GNOME sessions."""
import argparse
import ast
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import tempfile
import time
import traceback
import uuid

from compositor_session import PROJECT, Session
from compositors import pin_executable
from settings_native_driver import Accessibility


def qualify(renderer, report, binary, driver):
    report.mkdir()
    root = Path(tempfile.mkdtemp(prefix='pantry-native-comp-', dir='/tmp'))
    session = Session(root, report, driver)
    session.env['PANTRY_RENDERER'] = renderer
    result = dict(renderer=renderer, runtime=str(root), status='failed', checks=[])
    text = 'Native Ж bread 42'

    def cli(*args):
        command = session.run([str(binary), *args])
        assert command.returncode == 0, (command.stdout, command.stderr)
        return command.stdout

    def window(title):
        return next((w for w in session.windows() if w['title'] == title), None)

    def target_payloads():
        data = root / 'data/ing.ovenl.pantry/Target'
        path = data / 'manifest.json'
        if not path.exists():
            return []
        items = json.loads(path.read_text())['items']
        assert all(item['content']['kind'] == 'text' for item in items)
        return [(data / 'objects' / (uuid.UUID(item['id']).hex + '.txt')).read_text()
                for item in items]

    def check(name):
        result['checks'].append(name)
        print(f'PASS Settings {renderer}: {name}', flush=True)

    try:
        session.start('gnome')
        launcher = session.env['PANTRY_TEST_AT_SPI_LAUNCHER']
        session.launch([launcher, '--launch-immediately', '--a11y=1', '--screen-reader=1'], 'a11y-bus')

        def address():
            command = session.run(['gdbus', 'call', '--session', '--dest', 'org.a11y.Bus',
                                   '--object-path', '/org/a11y/bus', '--method', 'org.a11y.Bus.GetAddress'], text=True)
            return ast.literal_eval(command.stdout)[0] if not command.returncode else None

        bus = session.wait(address, 'Private accessibility bus did not start')
        session.env['AT_SPI_BUS_ADDRESS'] = bus
        session.launch([str(Path(launcher).parent / 'at-spi2-registryd')], 'a11y-registry')
        a11y = Accessibility.__new__(Accessibility)
        a11y.root, a11y.env, a11y.address, a11y.backend = report, session.env, bus, 'wayland'
        a11y.nodes = []
        a11y.run = lambda command, check=True: session.run(command, check=check, text=True)
        a11y.wait = session.wait

        daemon = session.launch([str(binary), '--daemon', '--managed-shelf', 'Source',
                                 '--managed-shelf', 'Target'], 'daemon',
                                env=session.env | {'WAYLAND_DEBUG': 'client'})
        session.wait(lambda: (root / 'ing.ovenl.pantry/Source.sock').exists(), 'Daemon did not start')
        cli('--shelf', 'Source', 'add', '--background', 'text', '--', text)
        cli('--shelf', 'Source', 'show')
        source = session.wait(lambda: window('Pantry · Source'), 'Source did not show')
        session.focus(source)
        session.key('Home')
        session.key('c', ctrl=True)
        cli('settings')
        settings = session.wait(lambda: window('Pantry Settings'), 'Settings did not show')
        session.focus(settings)
        a11y.click('Add shelf…')
        field = a11y.find('Shelf name', 'org.a11y.atspi.Text', role=79)

        def field_text():
            return a11y.call(field, 'org.a11y.atspi.Text.GetText', 0, -1)[0]

        session.wait(lambda: bool(a11y.call(field, 'org.a11y.atspi.Accessible.GetState')[0][0] & (1 << 12)),
                     'Settings text field did not receive focus')
        session.key('v', ctrl=True)
        session.wait(lambda: field_text() == text, 'Native clipboard did not paste into Settings field')
        check('native_text_paste_into_settings_editor')
        session.key('a', ctrl=True)
        session.key('c', ctrl=True)
        cli('--shelf', 'Target', 'show')
        target = session.wait(lambda: window('Pantry · Target'), 'Target did not show')
        session.focus(target)
        session.key('v', ctrl=True)
        session.wait(lambda: target_payloads() == [text], 'Settings Copy did not publish exact native text')
        check('settings_editor_copy_publishes_native_clipboard')

        session.focus(settings)
        assert a11y.call(field, 'org.a11y.atspi.Component.GrabFocus') == (True,)
        session.key('a', ctrl=True)
        session.key('x', ctrl=True)
        session.wait(lambda: field_text() == '', 'Settings Cut did not remove selected field text')
        session.focus(target)
        session.key('v', ctrl=True)
        session.wait(lambda: target_payloads() == [text, text], 'Settings Cut did not publish exact native text')
        check('settings_editor_cut_preserves_exact_clipboard_bytes')

        session.focus(settings)
        assert a11y.call(field, 'org.a11y.atspi.Component.GrabFocus') == (True,)
        session.key('v', ctrl=True)
        session.wait(lambda: field_text() == text, 'Cut content did not paste back into Settings')
        session.screenshot('settings-copy-cut-paste')
        check('settings_editor_cut_content_pastes_back')
        a11y.click('Cancel')
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        result['status'] = 'passed'
    except Exception:
        result['error'] = traceback.format_exc()
        if 'field' in locals():
            try:
                (report / 'failure-field-text.txt').write_text(field_text())
            except Exception:
                pass
        print(result['error'], flush=True)
        try:
            session.screenshot('failure')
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
    parser.add_argument('--renderer', nargs='+', choices=('cpu', 'glow'), default=['cpu', 'glow'])
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    output = args.output or PROJECT / 'target' / ('settings-clipboard-' + datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%fZ'))
    output.mkdir(parents=True, exist_ok=False)
    tested_binary, tested_driver = output / 'pantry', output / 'input_driver'
    pin_executable(args.binary.resolve(), tested_binary)
    pin_executable(args.driver.resolve(), tested_driver)
    print('Artifacts:', output, flush=True)
    results = [qualify(renderer, output / renderer, tested_binary.resolve(), tested_driver.resolve())
               for renderer in args.renderer]
    (output / 'results.json').write_text(json.dumps(dict(
        binary_sha256=hashlib.sha256(tested_binary.read_bytes()).hexdigest(), results=results), indent=2) + '\n')
    return 0 if all(result['status'] == 'passed' for result in results) else 1


if __name__ == '__main__':
    raise SystemExit(main())
