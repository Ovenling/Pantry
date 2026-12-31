#!/usr/bin/env python3
"""Capture a native image preview and text at 1x, 1.5x and 2x, plus density/remap recovery.

Private headless Wayland and synthetic content only. Dimensions and restored
frames are asserted; antialiasing quality still requires visual comparison.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from PIL import Image

from compositor_session import isolated_environment
from native_smoke import wait_for


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--renderer', choices=('cpu', 'glow'), default='cpu')
    args = parser.parse_args()
    root = Path(tempfile.mkdtemp(prefix='pantry-native-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = isolated_environment(os.environ, root)
    env.update(WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman',
               XDG_CURRENT_DESKTOP='sway', PANTRY_RENDERER=args.renderer,
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/test-bus',
               DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={root}/test-bus')
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1920x1440\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                      'focus_follows_mouse no\noutput * bg #264557 solid_color\n'
                      'for_window [app_id="ing.ovenl.pantry"] floating enable\n')
    processes, streams, passed = [], [], []
    binary = str(args.binary.resolve())
    def start(command, name):
        stream = (root/(name+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream)
        processes.append(process); return process
    def run(command):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=15).stdout
    def control(*flags):
        return run([binary, '--shelf', 'render', *flags])
    def window():
        def visit(node):
            if node.get('pid') == app.pid:
                return node
            return next((found for child in node.get('nodes', [])+node.get('floating_nodes', [])
                         if (found := visit(child))), None)
        return visit(json.loads(run(['swaymsg', '-r', '-t', 'get_tree'])))
    def capture(name, scale, reference=None):
        wait_for(lambda: window() and window()['window_rect']['height'] == 400,
                 'Resizable shelf mapped')
        run(['swaymsg', f'[pid={app.pid}] move position 20 20, focus'])
        current = window()
        assert current['window_rect']['width'] == 640 and not current.get('window'), current
        rect = current['rect']
        path = root/(name+'.png')
        size = (int(640*scale), int(400*scale))

        last_frame = None
        unchanged_since = 0.0

        def preview_rendered():
            nonlocal last_frame, unchanged_since
            run(['grim', '-g', f"{rect['x']},{rect['y']} 640x400", str(path)])
            with Image.open(path) as image:
                if image.size != size or image.convert('RGB').getpixel(
                    (int(80*scale), int(118*scale))
                ) != (232, 132, 42):
                    return False
            frame = path.read_bytes()
            if reference is not None:
                # A buffer at the requested scale can arrive before text and
                # preview textures have finished updating.
                return frame == reference
            now = time.monotonic()
            if frame != last_frame:
                last_frame, unchanged_since = frame, now
            return now - unchanged_since >= 0.25

        wait_for(preview_rendered, f'{scale}x preview settled at native density ({name})')
        (root/(name+'.json')).write_text(json.dumps({'scale': scale, 'pixels': size,
                                                    'window_rect': current['window_rect']}, indent=2))
        return path.read_bytes()
    def check(message):
        passed.append(message); print('PASS:',message,flush=True)
    try:
        start(['sway','--unsupported-gpu','-c',str(config)],'compositor')
        wait_for(lambda:list(root.glob('sway-ipc.*.sock')) and list(root.glob('wayland-*.lock')),
                 'Private compositor startup')
        env['WAYLAND_DISPLAY']=next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        env['SWAYSOCK']=str(next(root.glob('sway-ipc.*.sock')))
        start(['wtype','-s','600000'],'keyboard')
        image = Path(__file__).resolve().parent/'fixtures/previews/preview-colors.png'
        app = start([binary, '--daemon', '--managed-shelf', 'render'], 'app')
        wait_for(lambda: (root/'ing.ovenl.pantry/render.sock').is_socket(), 'Daemon ready')
        control('add', 'files', '--background', str(image))
        control('add', 'text', '--background', 'Sunday breakfast notes', 'https://example.org/recipes',
                'Shopping list', 'Fresh ideas')
        manifest = root/'data/ing.ovenl.pantry/render/manifest.json'
        wait_for(lambda: manifest.is_file() and len(json.loads(manifest.read_text())['items']) == 5,
                 'Image and text fixtures saved')
        control('show')
        original = capture('scale-1', 1)
        check('Native scale 1 renders the preview in a 640x400 logical shelf')
        for scale in (1.5,2):
            run(['swaymsg',f'output HEADLESS-1 scale {scale}'])
            capture(f'scale-{scale}',scale)
            check(f'scale {scale} uses the expected physical pixels with fixed logical dimensions')
        run(['swaymsg','output HEADLESS-1 scale 1'])
        capture('return-1', 1, reference=original)
        check('returning from high density restores the original scale-1 frame exactly')
        control('hide'); wait_for(lambda:window() is None,'Window fades and unmaps')
        control('show')
        capture('remapped-1', 1, reference=original)
        check('Hide/show restores the settled preview and text frame')
        run([binary, '--stop-daemon']); assert app.wait(timeout=12)==0
        check('renderer and resident shut down cleanly')
        (root/'results.json').write_text(json.dumps({'passed':passed},indent=2)+'\n')
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:process.wait(timeout=4)
                except subprocess.TimeoutExpired:process.kill();process.wait()
        for stream in streams:stream.close()


if __name__=='__main__':
    main()
