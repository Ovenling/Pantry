#!/usr/bin/env python3
"""Link/file labels and single-emoji pixels in private native Wayland.

Uses synthetic files and an isolated clipboard, compositor and saved state.
Captures also support visual review of label wrapping and emoji placement.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

from thumbnail_performance import wait


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-labels-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = dict(os.environ)
    for name in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK',
                 'HYPRLAND_INSTANCE_SIGNATURE', 'DBUS_SESSION_BUS_ADDRESS', 'WAYLAND_DEBUG'):
        env.pop(name, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"),
               XDG_CONFIG_HOME=str(root/'config'), XDG_CACHE_HOME=str(root/'cache'),
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman',
               LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2', PANTRY_PREVIEW_STATS='1')
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1920x1200\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                      'focus_follows_mouse no\noutput * bg #264557 solid_color\n'
                      'for_window [app_id="ing.ovenl.pantry"] floating enable, move position 20 20\n')
    processes, streams, passed = [], [], []
    app, name, log = None, '', None

    def start(command, label):
        stream = (root/(label+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream)
        processes.append(process); return process

    def run(command):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=20).stdout

    def control(*flags):
        run([binary, '--shelf', name, *flags])

    def window():
        def visit(node):
            if app and node.get('pid') == app.pid: return node
            return next((found for child in node.get('nodes', [])+node.get('floating_nodes', [])
                         if (found := visit(child))), None)
        return visit(json.loads(run(['swaymsg', '-r', '-t', 'get_tree'])))

    def snapshot(label=None):
        w = window()
        if not w or w['window_rect']['height'] != 400: return None
        assert w['window_rect']['width'] == 640 and not w.get('window')
        r = w['rect']; geometry = f"{r['x']},{r['y']} 640x400"
        if label: run(['grim', '-g', geometry, str(root/(label+'.png'))])
        return run(['grim', '-s', '1', '-t', 'ppm', '-g', geometry, '-']).split(b'\n', 3)[3]

    def settle(label=None):
        wait(window, 'Mapped native window')
        run(['swaymsg', f'[pid={app.pid}] move position 20 20, focus'])
        # Allow emoji textures to settle after changing output density.
        time.sleep(4)
        return wait(lambda: snapshot(label), 'Settled grid')

    def key(key):
        run(['wtype', '-k', key, '-s', '180'])

    def shortcut(key, shift=False):
        run(['wtype', '-M', 'ctrl', *(['-M', 'shift'] if shift else []), '-k', key,
             *(['-m', 'shift'] if shift else []), '-m', 'ctrl', '-s', '350'])

    def copy(index, original, mime='text/plain;charset=utf-8'):
        key('Home')
        for _ in range(index): key('Right')
        shortcut('c')
        def exact():
            try: return run(['wl-paste', '-n', '-t', mime]) == original
            except subprocess.CalledProcessError: return False
        wait(exact, 'Exact original clipboard bytes')

    def manifest():
        path = root/'data/ing.ovenl.pantry'/name/'manifest.json'
        return json.loads(path.read_text())['items'] if path.is_file() else []

    def launch(label, text=(), files=()):
        nonlocal app, name, log
        name = label; log = root/(label+'.log')
        app = start([binary, '--daemon', '--managed-shelf', name], label)
        wait(lambda: (root/'ing.ovenl.pantry'/f'{name}.sock').is_socket(), 'Daemon ready')
        if text:
            control('add', 'text', '--background', '--', *text)
        if files:
            control('add', 'files', '--background', *(str(path) for path in files))
        wait(lambda: len(manifest()) == len(text) + len(files), 'Imports saved')
        control('show')
        return settle(label)

    def close():
        run([binary, '--stop-daemon']); assert app.wait(timeout=10) == 0

    def check(label):
        passed.append(label); print('PASS:', label, flush=True)

    def tile(frame, slot):
        left = 18 + 144*slot
        return b''.join(frame[(y*640+left)*3:(y*640+left+128)*3] for y in range(58, 186))

    def emoji_pixels():
        frame = snapshot()
        if not frame: return None
        for slot in range(4):
            region = tile(frame, slot)
            # Each of the selected Twemoji SVGs contains saturated colors.
            colored = sum(max(rgb)-min(rgb) > 50
                          for rgb in zip(region[::3], region[1::3], region[2::3]))
            if colored < 300: return None
        return frame

    try:
        start(['sway', '--unsupported-gpu', '-c', str(config)], 'compositor')
        wait(lambda: list(root.glob('sway-ipc.*.sock')) and list(root.glob('wayland-*.lock')), 'Private compositor')
        env['WAYLAND_DISPLAY'] = next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        start(['wtype', '-s', '600000'], 'keyboard')

        links = ['https://example.org/', 'https://docs.example.org/guides/getting%20started',
                 '  https://example.org/search?q=pantry&tracking='+'x'*90+'\n',
                 'https://[::1]:8080/folder#section']
        launch('links', text=links)
        for i, original in enumerate(links): copy(i, original.encode())
        settle('links-copied')
        assert len(manifest()) == 4
        check('Friendly link labels retain complete URLs, ports, query strings and whitespace on copy')
        close()

        paths = [root/'drafts/report.pdf', root/'final/report.pdf',
                 root/(('Weekly project backup '*9)+'.tar.gz'), root/'Recording.flac']
        for path in paths:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'Pantry synthetic file fixture: '+path.name.encode())
        originals = {path: path.read_bytes() for path in paths}
        launch('files', files=paths)
        before_order = [item['id'] for item in manifest()]
        for i, path in enumerate(paths):
            copy(i, (path.as_uri()+'\r\n').encode(), 'text/uri-list')
        before = settle('files-context')
        check('File labels, duplicate-name context and long extension-preserving labels keep exact URI copies')
        key('Home'); key('Right'); key('Delete')
        wait(lambda: len(manifest()) == 3, 'Delete saved')
        removed = settle('files-context-removed')
        assert tile(before, 0) != tile(removed, 0), 'Remaining filename should lose its redundant folder context'
        shortcut('z'); wait(lambda: len(manifest()) == 4, 'Undo saved')
        restored = settle('files-context-undo')
        assert tile(before, 0) == tile(restored, 0), 'Undo should restore the exact first-jar context'
        assert [item['id'] for item in manifest()] == before_order
        assert all(path.read_bytes() == original for path, original in originals.items())
        check('Deleting and restoring a same-named file updates the other label without changing paths, bytes or order')
        close()

        for label, emojis in [('emoji', ['  🍞\n', '👍🏽', '👩🏽‍💻', '🇷🇸']),
                               ('emoji-sequences', ['1️⃣', '❤️', '👨‍👩‍👧‍👦', '🏳️‍🌈'])]:
            launch(label, text=emojis)
            wait(emoji_pixels, 'All four large color emoji previews')
            for i, original in enumerate(emojis): copy(i, original.encode())
            if label == 'emoji':
                copy(0, emojis[0].encode()); key('Delete')
                wait(lambda: len(manifest()) == 3, 'Emoji deletion saved')
                shortcut('z'); wait(lambda: len(manifest()) == 4, 'Emoji Undo saved')
                copy(0, emojis[0].encode()); copy(3, emojis[3].encode())
                check('Undo restores the emoji jar and its original surrounding whitespace')
            baseline = settle(label+'-ready')
            check(label+': complete color glyphs render and copy exact original sequences')
            if label == 'emoji':
                for scale in (1.5, 2):
                    run(['swaymsg', f'output HEADLESS-1 scale {scale}'])
                    settle(f'emoji-scale-{scale}'); wait(emoji_pixels, 'Scaled emoji pixels')
                run(['swaymsg', 'output HEADLESS-1 scale 1'])
                assert settle('emoji-return-1') == baseline
                check('Emoji geometry and antialiasing survive 1x, 1.5x and 2x density changes')
                before = log.read_text().count('Preview cache:')
                time.sleep(.4)
                assert log.read_text().count('Preview cache:') == before
                control('hide'); wait(lambda: window() is None, 'Hidden')
                assert 'Preview textures: 0 bytes, 0 entries.' in log.read_text()
                time.sleep(.4)
                assert log.read_text().count('Preview cache:') == before
                control('show'); assert settle('emoji-remapped') == baseline
                assert log.read_text().count('Preview cache:') == before
                check('Emoji previews reuse the warm cache and release textures with no hidden work')
            for kind in ('cache', 'textures'):
                samples = re.findall(rf'Preview {kind}: (\d+) bytes, (\d+) entries\.', log.read_text())
                assert samples and all(int(size) <= 16*1024*1024 and int(count) <= 128 for size, count in samples)
            close()

        launch('plain-text', text=['1', '😀😀', 'hello 😀', 'red\nnotes'])
        assert 'Preview cache:' not in log.read_text()
        for i, original in enumerate(['1', '😀😀', 'hello 😀', 'red\nnotes']): copy(i, original.encode())
        check('Digits, prose and multiple emoji remain ordinary text with no emoji preview work')
        close()
        (root/'results.json').write_text(json.dumps({'passed': passed}, indent=2)+'\n')
    except BaseException:
        if app and app.poll() is None:
            try: snapshot('failure')
            except Exception: pass
        raise
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=4)
                except subprocess.TimeoutExpired: process.kill(); process.wait()
        for stream in streams: stream.close()


if __name__ == '__main__':
    main()
