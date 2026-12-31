#!/usr/bin/env python3
"""Verify system sans-serif matching with private Fontconfig configurations.

Requires the native-test shell and installed Inter/Fira Code test fonts. Uses
separate processes, a private compositor, and synthetic text; never edits the
desktop's Fontconfig configuration or clipboard.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from xml.sax.saxutils import escape

from native_smoke import wait_for


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    args = parser.parse_args()
    root = Path(tempfile.mkdtemp(prefix='pantry-fonts-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = dict(os.environ)
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK',
                'HYPRLAND_INSTANCE_SIGNATURE', 'DBUS_SESSION_BUS_ADDRESS'):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"), XDG_CONFIG_HOME=str(root / "config"), WLR_BACKENDS='headless',
               WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman', LIBGL_ALWAYS_SOFTWARE='1')
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1000x920\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                      'output * bg #264557 solid_color\n')
    processes, streams, results = [], [], []

    def start(command, name, child_env):
        stream = (root/(name+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=child_env, stdout=stream, stderr=stream)
        processes.append(process)
        return process

    def match(pattern, child_env):
        fields = subprocess.check_output(
            ['fc-match', '-f', '%{family[0]}\n%{style[0]}\n%{file}\n%{index}\n', pattern],
            env=child_env, timeout=15).decode().splitlines()
        return dict(zip(('family', 'style', 'file', 'index'), fields))

    def check(name, child_env, expected_family=None, empty=False):
        expected = {} if empty else {
            weight: match('sans-serif:slant=roman:weight='+fc_weight, child_env)
            for weight, fc_weight in [(500, 'medium'), (900, 'black')]
        }
        if expected_family:
            assert all(m['family'] == expected_family for m in expected.values()), expected
        process = start([str(args.binary.resolve()), '--shelf', name, '--exit-after', '3',
                         '--screenshot', str(root/(name+'.png')),
                         'add', 'text', 'Hyprland', 'Sunday breakfast notes for friends'],
                        name, child_env)
        code = process.wait(timeout=30)
        log = (root/(name+'.log')).read_text()
        if empty:
            assert code != 0 and 'No usable system sans-serif font found' in log, log
            assert not (root/(name+'.png')).exists()
        else:
            assert code == 0, log
            assert (root/(name+'.png')).exists(), log
            for weight, font in expected.items():
                assert f"System sans-serif {weight}: {font['family']} ({font['style']})." in log, (expected, log)
        results.append({'case':name, 'expected':expected, 'exit_code':code})
        print('PASS:',name,flush=True)

    try:
        start(['sway', '--unsupported-gpu', '-c', str(config)], 'compositor', env)
        wait_for(lambda:list(root.glob('sway-ipc.*.sock')) and list(root.glob('wayland-*.lock')),
                 'Private compositor')
        env['WAYLAND_DISPLAY'] = next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        start(['wtype', '-s', '600000'], 'keyboard', env)
        check('desktop-default', env)
        for name, family in [('collection', 'Inter'), ('variable', 'Fira Code')]:
            selected = match(family+':weight=medium', env)
            assert selected['family'] == family, f'Install {family} for this fixture: {selected}'
            directory = str(Path(selected['file']).parent)
            fontconfig = root/(name+'.conf')
            fontconfig.write_text(
                '<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">'
                '<fontconfig><dir>'+escape(directory)+'</dir><cachedir>'+str(root/'font-cache')+
                '</cachedir><alias binding="strong"><family>sans-serif</family><prefer><family>'+
                family+'</family></prefer></alias></fontconfig>')
            child_env = dict(env, FONTCONFIG_FILE=str(fontconfig))
            check(name, child_env, family)
        empty = root/'empty.conf'
        empty.write_text('<?xml version="1.0"?><fontconfig><cachedir>'+str(root/'empty-cache')+
                         '</cachedir></fontconfig>')
        check('no-fonts', dict(env, FONTCONFIG_FILE=str(empty)), empty=True)
        bitmap = match('Noto Color Emoji', env)
        assert bitmap['family'] == 'Noto Color Emoji', 'Install Noto Color Emoji for this fixture'
        bitmap_config = root/'bitmap-only.conf'
        bitmap_config.write_text('<?xml version="1.0"?><fontconfig><dir>'+
                                 escape(str(Path(bitmap['file']).parent))+'</dir><cachedir>'+
                                 str(root/'bitmap-cache')+'</cachedir></fontconfig>')
        check('bitmap-only', dict(env, FONTCONFIG_FILE=str(bitmap_config)), empty=True)
        (root/'results.json').write_text(json.dumps(results, indent=2)+'\n')
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=4)
                except subprocess.TimeoutExpired: process.kill(); process.wait()
        for stream in streams:
            stream.close()


if __name__ == '__main__':
    main()
