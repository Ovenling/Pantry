#!/usr/bin/env python3
"""Exercise shelf-wide CLI commands and confirmed deletion in private storage/Wayland."""
import argparse
import json
import tomllib
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time


def wait_for(predicate, label, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(.05)
    raise AssertionError(label)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-cli-', dir='/tmp'))
    print(f'Artifacts: {root}', flush=True)
    env = dict(os.environ)
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK', 'DBUS_SESSION_BUS_ADDRESS'):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"), XDG_CONFIG_HOME=str(root/'config'),
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman',
               LIBGL_ALWAYS_SOFTWARE='1')
    data = root/'data'/'ing.ovenl.pantry'
    data.mkdir(parents=True)
    config_dir = root/'config/ing.ovenl.pantry'
    prefs = config_dir/'shelves'
    prefs.mkdir(parents=True)
    for name in ('Main Shelf', 'pantry-', 'pantry-a', 'pantry-ab', 'other'):
        shelf = data/name
        shelf.mkdir()
        (shelf/'store.lock').touch()
        (prefs/f'{name}.toml').write_text('version = 1\ntheme = "plain"\n')

    def run(*flags, answer=''):
        result = subprocess.run([binary, *flags], input=answer, text=True, capture_output=True,
                                env=env, timeout=15)
        assert result.returncode == 0, (flags, result.stdout, result.stderr)
        return result.stdout

    def complete(*words):
        completion_env = dict(env, COMPLETE='bash', _CLAP_IFS='\v',
                              _CLAP_COMPLETE_INDEX=str(len(words)-1),
                              _CLAP_COMPLETE_COMP_TYPE='9', _CLAP_COMPLETE_SPACE='true')
        result = subprocess.run([binary, '--', *words], env=completion_env,
                                text=True, capture_output=True, timeout=15)
        assert result.returncode == 0, result.stderr
        return result.stdout.split('\v')

    help_text = run()
    assert 'Usage: pantry' in help_text and 'list-shelves' in help_text and 'list-themes' in help_text
    assert 'PNG images' not in help_text and 'files, text, links, and images' in help_text
    commands_help = help_text.split('Commands:\n', 1)[1].split('\nOptions:', 1)[0]
    assert [line.strip().split()[0] for line in commands_help.splitlines() if line.strip()] == [
        'settings', 'new', 'add', 'show', 'hide', 'toggle', 'list-shelves', 'clear', 'config',
        'quit', 'list-themes', 'help']
    assert {'new', 'list-shelves', 'list-themes', 'add', 'clear', 'config'} <= set(complete('pantry', ''))
    assert {'text', 'files'} <= set(complete('pantry', 'add', ''))
    assert {'plain', 'darcula', 'rows'} <= set(complete('pantry', 'config', 'set', 'theme', ''))
    themes = run('list-themes').splitlines()
    assert themes and all('\t' not in line for line in themes)
    assert len({'plain', 'dracula', 'catppuccin-latte'} & {line.split()[0] for line in themes}) == 3
    assert len({line.index(label) for line, label in
                [(next(line for line in themes if line.startswith('plain ')), 'Plain'),
                 (next(line for line in themes if line.startswith('dracula ')), 'Dracula'),
                 (next(line for line in themes if line.startswith('catppuccin-latte ')), 'Catppuccin Latte')]}) == 1
    runtime = root/'ing.ovenl.pantry'
    runtime.mkdir()
    for name in ('stale-one', 'stale-two'):
        stale = socket.socket(socket.AF_UNIX)
        stale.bind(str(runtime/f'{name}.sock'))
        stale.close()
        (runtime/f'{name}.lock').touch()
    started = time.monotonic()
    listed = run('list-shelves')
    assert time.monotonic() - started < 1.5, 'Stale runtime sockets slowed list-shelves'
    assert 'stale-one' not in listed and 'stale-two' not in listed
    error = subprocess.run([binary, 'clear'], text=True, capture_output=True, env=env, timeout=15)
    assert error.returncode != 0 and error.stderr.strip() == (
        'pantry: clear requires --all or at least one shelf-name pattern.'), error.stderr
    assert run('list-shelves').splitlines() == ['Main Shelf', 'other', 'pantry-', 'pantry-a', 'pantry-ab']
    assert 'darcula' in run('list-themes')
    managed = 'theme = "dracula"\n[view]\nmode = "rows"\nsquare_size = 80\n'
    (config_dir/'config.nix.toml').write_text(managed)
    run('config', 'set', '--global', 'theme', 'darcula')
    run('config', 'set', '--global', 'view.square_size', '96')
    run('config', 'set', '--global', 'view.row_width', '288')
    shown = run('config', 'show', '--global')
    assert ('theme = "darcula"' in shown and 'mode = "rows"' in shown
            and 'square_size = 96' in shown and 'row_width = 288' in shown)
    assert (config_dir/'config.nix.toml').read_text() == managed
    run('--all', 'config', 'set', 'theme', 'darcula')
    assert all(tomllib.loads((prefs/f'{name}.toml').read_text())['theme'] == 'darcula'
               for name in ('Main Shelf', 'pantry-', 'pantry-a', 'pantry-ab', 'other'))
    run('--shelf', 'other', 'config', 'set', 'theme', 'nord')
    run('--shelf', 'other', 'config', 'set', 'view.mode', 'squares')
    assert 'theme = "nord"' in run('--shelf', 'other', 'config', 'show')
    other = tomllib.loads((prefs/'other.toml').read_text())
    assert other['view'] == {'mode': 'squares'}, 'CLI must preserve size inheritance'
    assert 'square_size = 96' in run('--shelf', 'other', 'config', 'show')
    assert 'row_width = 288' in run('--shelf', 'other', 'config', 'show')
    run('--all', 'config', 'set', 'view.square_size', '120')
    assert all(tomllib.loads((prefs/f'{name}.toml').read_text())['view']['square_size'] == 120
               for name in ('Main Shelf', 'pantry-', 'pantry-a', 'pantry-ab', 'other'))
    assert '# Main Shelf' in run('--all', 'config', 'show')
    assert 'Main Shelf' in run('clear', 'Main Shelf', answer='no\n')
    assert (data/'Main Shelf').exists()
    preview = run('clear', 'pantry-?', answer='no\n')
    assert 'pantry-a' in preview and 'pantry-ab' not in preview
    assert (data/'pantry-a').exists()
    assert 'Type (y)es to confirm: ' in run('clear', 'pantry-?', answer='Y\n')
    assert not (data/'pantry-a').exists()
    accepted = run('clear', 'pantry-*', '--accept-clear')
    assert accepted.splitlines() == ['Deleted pantry-', 'Deleted pantry-ab'], accepted
    assert sorted(p.name for p in data.iterdir()) == ['.settings.lock', 'Main Shelf', 'other']
    assert sorted(p.name for p in prefs.iterdir()) == ['Main Shelf.toml', 'other.toml']

    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 800x600\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\n')
    processes = []
    streams = []
    try:
        def start(command, label):
            stream = (root/f'{label}.log').open('w')
            streams.append(stream)
            process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream)
            processes.append(process)
            return process

        start(['sway', '--unsupported-gpu', '-c', str(config)], 'sway')
        wait_for(lambda: list(root.glob('wayland-*')) and list(root.glob('sway-ipc.*.sock')),
                 'Private compositor startup')
        env['WAYLAND_DISPLAY'] = next(p.name for p in root.glob('wayland-*') if not p.name.endswith('.lock'))
        run('--all', 'show')
        wait_for(lambda: (root/'ing.ovenl.pantry/other.sock').exists(), 'All-show did not start saved shelf')
        run('--all', 'quit')
        wait_for(lambda: not (root/'ing.ovenl.pantry/other.sock').exists(), 'All-quit did not stop shelf')
        assert (data/'other').exists()
        assert "Opened shelf 'shelf-" in run('new', '--background')
        wait_for(lambda: list((root/'ing.ovenl.pantry').glob('shelf-*.sock')), 'New background shelf startup')
        generated_name = next((root/'ing.ovenl.pantry').glob('shelf-*.sock')).stem
        assert generated_name.startswith('shelf-') and (data/generated_name).exists()
        run('--shelf', generated_name, 'quit')
        wait_for(lambda: not (root/'ing.ovenl.pantry'/f'{generated_name}.sock').exists(), 'New background shelf quit')
        assert generated_name in run('list-shelves').splitlines()
        assert run('clear', generated_name, '--accept-clear') == f'Deleted {generated_name}\n'
        assert "Opened shelf 'shelf-" in run('new')
        wait_for(lambda: list((root/'ing.ovenl.pantry').glob('shelf-*.sock')), 'New visible shelf startup')
        visible_name = next((root/'ing.ovenl.pantry').glob('shelf-*.sock')).stem
        assert visible_name != generated_name
        run('--shelf', visible_name, 'quit')
        wait_for(lambda: not (root/'ing.ovenl.pantry'/f'{visible_name}.sock').exists(), 'New visible shelf quit')
        run('clear', visible_name, '--accept-clear')
        run('--shelf', 'piped-new', 'add', answer='New shelf from stdin')
        wait_for(lambda: (root/'ing.ovenl.pantry/piped-new.sock').exists() and
                 (data/'piped-new/manifest.json').exists(), 'Piped add did not start a shelf')
        run('--shelf', 'piped-new', 'quit')
        wait_for(lambda: not (root/'ing.ovenl.pantry/piped-new.sock').exists(), 'Piped shelf quit')
        run('clear', 'piped-new', '--accept-clear')
        run('--shelf', 'Main Shelf', 'new', '--background')
        wait_for(lambda: (root/'ing.ovenl.pantry/Main Shelf.sock').exists(), 'Default shelf name')
        run('--all', 'quit')
        wait_for(lambda: not (root/'ing.ovenl.pantry/Main Shelf.sock').exists(), 'Default shelf quit')
        one = start([binary, '--shelf', 'clear-one', 'new', '--background', '--replace'], 'clear-one')
        two = start([binary, '--shelf', 'clear-two', 'new', '--background', '--replace'], 'clear-two')
        wait_for(lambda: (root/'ing.ovenl.pantry/clear-one.sock').exists() and
                 (root/'ing.ovenl.pantry/clear-two.sock').exists(), 'Running shelves startup')
        run('--shelf', 'clear-one', 'add', 'text', '--background', 'First')
        run('--shelf', 'clear-two', 'add', 'text', '--background', 'Second')
        run('--shelf', 'clear-one', 'add', answer='Piped note\n')
        png = (Path(__file__).resolve().parents[1]/'assets/icons/64x64/ing.ovenl.pantry.png').read_bytes()
        piped_image = subprocess.run([binary, '--shelf', 'clear-one', 'add'], input=png,
                                     env=env, capture_output=True, timeout=15)
        assert piped_image.returncode == 0, piped_image.stderr
        wait_for(lambda: len(json.loads((data/'clear-one/manifest.json').read_text())['items']) == 3,
                 'Piped text and image were not saved')
        kinds = [item['content']['kind'] for item in
                 json.loads((data/'clear-one/manifest.json').read_text())['items']]
        assert kinds == ['text', 'text', 'png'], kinds
        run('--shelf', 'clear-one', 'config', 'set', 'view.mode', 'rows')
        run('--shelf', 'clear-one', 'config', 'set', 'theme', 'nord')
        wait_for(lambda: (prefs/'clear-one.toml').exists(), 'Running config changes saved')
        assert 'mode = "rows"' in run('--shelf', 'clear-one', 'config', 'show')
        preview = run('clear', 'clear-?ne', answer='no\n')
        assert 'clear-one' in preview and 'clear-two' not in preview
        assert (root/'ing.ovenl.pantry/clear-one.sock').exists() and (root/'ing.ovenl.pantry/clear-two.sock').exists()
        deleted = run('clear', 'clear-*', '--accept-clear')
        assert 'Delete these' not in deleted and 'Type yes' not in deleted
        assert 'Deleted clear-one' in deleted and 'Deleted clear-two' in deleted
        wait_for(lambda: not (root/'ing.ovenl.pantry/clear-one.sock').exists() and
                 not (root/'ing.ovenl.pantry/clear-two.sock').exists(), 'Cleared shelves quit')
        assert one.wait(timeout=5) == two.wait(timeout=5) == 0
        assert not (data/'clear-one').exists() and not (data/'clear-two').exists()
        run('clear', '--all', answer='YeS\n')
        assert list(data.iterdir()) == [data/'.settings.lock']
        assert not list(prefs.glob('*.toml'))
        print('Passed: help, list commands, config, all-show/quit, wildcard confirmation, accept-clear, running quit, and deletion')
    finally:
        try:
            run('--all', 'quit')
        except (AssertionError, subprocess.TimeoutExpired):
            pass
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        for stream in streams:
            stream.close()


if __name__ == '__main__':
    main()
