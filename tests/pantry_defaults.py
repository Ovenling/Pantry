#!/usr/bin/env python3
"""Qualify Nix-generated named defaults and live inheritance in private Wayland."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import shlex
import tempfile
import tomllib
import traceback

from compositor_session import PROJECT, Session


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=PROJECT/'target/debug/pantry')
    parser.add_argument('--driver', type=Path, default=PROJECT/'target/debug/examples/input_driver')
    parser.add_argument('--nix-evaluation', type=Path, required=True)
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve()
    evaluation = json.loads(args.nix_evaluation.read_text())
    original = Path(evaluation['generated']).read_text()
    output = args.output or PROJECT/'target'/('pantry-defaults-' + datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%fZ'))
    output.mkdir(parents=True, exist_ok=False)
    root = Path(tempfile.mkdtemp(prefix='pantry-native-comp-', dir='/tmp'))
    session = Session(root, output, args.driver.resolve())
    config = root/'config/ing.ovenl.pantry/config.nix.toml'
    config.parent.mkdir(parents=True)
    config.write_text(original)
    result = dict(status='failed', runtime=str(root), checks=[],
                  binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                  config_sha256=hashlib.sha256(original.encode()).hexdigest())
    print('Artifacts:', output, flush=True)

    def check(name):
        result['checks'].append(name)
        print('PASS:', name, flush=True)

    def cli(*command):
        response = session.run([str(binary), *command], check=True)
        return response.stdout.decode()

    def shelf(name, *command):
        return cli('--shelf', name, *command)

    def resolved(name):
        return tomllib.loads(shelf(name, 'config', 'show'))

    def windows():
        return [w for w in session.windows() if w['app'] == 'ing.ovenl.pantry']

    def window(name):
        return next((w for w in windows() if w['title'] == 'Pantry · ' + name), None)

    def place(name, x, y):
        session.wait(lambda: window(name), name + ' did not map')
        session.wait(lambda: (w := window(name)) and w.get('above') and w['width'] == 640 and w['height'] == 400,
                     name + ' did not finish floating')
        session.place(window(name), x, y)

    def painted(name, color, tag):
        w = window(name)
        if not w:
            return False
        image = session.screenshot(tag)
        x, y = w['x'] + 25, w['y'] + w['height'] - 25
        return 0 <= x < image.width and 0 <= y < image.height and image.getpixel((x, y))[:3] == color

    def start(tag):
        # Use the real Nix module's arguments with the tested app in place of
        # the evaluation harness's package. Never invoke the stub package.
        process = session.launch([str(binary), *shlex.split(evaluation['execStart'])[1:]], tag)
        session.wait(lambda: all((root/'ing.ovenl.pantry'/f'{name}.sock').is_socket()
                                 for name in ('Main Shelf', 'Work')), 'Declared shelves did not start')
        assert not windows(), 'Managed startup revealed a shelf'
        return process

    try:
        session.start('sway')
        daemon = start('daemon')
        assert tomllib.loads(original)['pantries']['Main Shelf'] == {}, 'Nix materialized omitted fields'
        main_config, work = resolved('Main Shelf'), resolved('Work')
        assert main_config['theme'] == 'plain' and main_config['view']['mode'] == 'squares'
        assert main_config['view']['row_width'] == 240
        assert work['theme'] == 'dracula' and work['view']['mode'] == 'rows'
        assert work['view']['row_width'] == 320
        assert not any((root/'config/ing.ovenl.pantry/shelves'/f'{name}.toml').exists() for name in ('Main Shelf', 'Work'))
        check('nix_generated_sparse_tables_and_managed_arguments_resolve_independently')

        for name, position, color in [('Main Shelf', (20, 20), (241, 243, 246)),
                                       ('Work', (620, 460), (40, 42, 54))]:
            shelf(name, 'show')
            place(name, *position)
            session.wait(lambda: painted(name, color, 'initial'), name + ' did not paint its configured theme')
            shelf(name, 'add', 'text', '--background', 'Contents of ' + name)
        assert {w['pid'] for w in windows()} == {daemon.pid}
        check('actual_native_windows_render_different_configured_themes_in_one_daemon')

        cli('config', 'set', '--global', 'theme', 'nord')
        session.wait(lambda: painted('Main Shelf', (46, 52, 64), 'global-updated'), 'Global theme did not reload')
        assert painted('Work', (40, 42, 54), 'named-retained')
        assert resolved('Work')['view']['mode'] == 'rows'
        check('global_reload_updates_inherited_fields_and_retains_named_defaults')

        shelf('Work', 'config', 'set', 'theme', 'darcula')
        session.wait(lambda: painted('Work', (43, 43, 43), 'local-override'), 'Local override did not reload')
        saved_path = root/'config/ing.ovenl.pantry/shelves/Work.toml'
        saved = tomllib.loads(saved_path.read_text())
        assert saved.pop('theme') == 'darcula'
        saved_path.write_text(''.join(line for line in saved_path.read_text().splitlines(keepends=True)
                                      if not line.startswith('theme =')))
        cli('config', 'set', '--global', 'view.square_size', '160')
        session.wait(lambda: painted('Work', (40, 42, 54), 'reset-named'), 'Reset did not reveal named Nix theme')
        assert resolved('Work')['view']['square_size'] == 160
        assert 'theme' not in tomllib.loads(saved_path.read_text())
        check('saved_override_wins_and_reset_reveals_named_default_without_materializing_it')

        changed = original.replace('"Dracula"', '"Nord"').replace('row_width = 320', 'row_width = 224')
        assert changed != original and tomllib.loads(changed)['pantries']['Work']['row_width'] == 224
        config.write_text(changed)
        cli('config', 'set', '--global', 'view.square_size', '192')
        session.wait(lambda: painted('Work', (46, 52, 64), 'changed-nix'), 'Changed named Nix theme did not reload')
        assert resolved('Work')['view']['row_width'] == 224
        assert resolved('Main Shelf')['view']['row_width'] == 240
        assert config.read_text() == changed
        check('changed_named_nix_defaults_reload_live_and_preserve_global_and_saved_layers')

        for name in ('Main Shelf', 'Work'):
            manifest = root/'data/ing.ovenl.pantry'/name/'manifest.json'
            session.wait(manifest.exists, 'Missing persisted contents')
            assert len(json.loads(manifest.read_text())['items']) == 1
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        session.wait(lambda: not windows(), 'Stopped daemon left a window')
        daemon = start('restarted')
        assert resolved('Work')['theme'] == 'nord'
        assert resolved('Work')['view']['row_width'] == 224
        shelf('Work', 'show')
        session.wait(lambda: painted('Work', (46, 52, 64), 'restart'), 'Restart lost named theme')
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0
        check('contents_and_named_defaults_survive_hidden_restart_and_clean_shutdown')
        result['status'] = 'passed'
    except Exception:
        result['error'] = traceback.format_exc()
        print(result['error'], flush=True)
    finally:
        session.close()
        (output/'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return 0 if result['status'] == 'passed' else 1


if __name__ == '__main__':
    raise SystemExit(main())
