#!/usr/bin/env python3
"""Check native Wayland alpha, resize, and viewport screenshot callbacks."""
import argparse
from datetime import datetime, timezone
import io
import json
import os
from pathlib import Path
import re
import tempfile
import traceback

from PIL import Image

from compositor_session import PROJECT, Session
from compositors import digest, pin_executable


def qualify(renderer, report, binary, driver):
    report.mkdir()
    root = Path(tempfile.mkdtemp(prefix='pantry-native-comp-', dir='/tmp'))
    session = Session(root, report, driver)
    session.env['PANTRY_RENDERER'] = renderer
    result = dict(renderer=renderer, status='failed', checks=[])
    marker, background = (13, 244, 171), (40, 80, 120)

    def check(name):
        result['checks'].append(name)
        print(f'PASS rendering {renderer}: {name}', flush=True)

    def cli(*args, **kwargs):
        return session.run([str(binary), *args], check=True, **kwargs)

    def window():
        return next((w for w in session.windows() if w['title'] == 'Pantry · Alpha'), None)

    def floating_window():
        w = window()
        # Session normalizes Sway's floating tree membership as `above`.
        return w if w and w['above'] else None

    def rendered(label):
        w = floating_window()
        if not w:
            return False
        trace = (report / 'daemon.log').read_text()
        assert 'software paint failed:' not in trace, 'Native software painting failed'
        if renderer == 'cpu':
            # Compositor geometry can change before the app has submitted a new
            # buffer. Fence its actual attach/commit, not a stretched old frame.
            allocations = re.finditer(
                r'wl_shm_pool[#@]\d+\.create_buffer\(new id wl_buffer([#@]\d+), \d+, '
                + f'{w["width"]}, {w["height"]}, (\\d+), 0\\)', trace)
            submitted = False
            for allocation in allocations:
                attached = re.search(r'wl_surface([#@]\d+)\.attach\(wl_buffer'
                                     + re.escape(allocation[1]) + r', 0, 0\)',
                                     trace[allocation.end():])
                if attached:
                    tail = trace[allocation.end() + attached.end():]
                    submitted |= f'wl_surface{attached[1]}.commit()' in tail
            if not submitted:
                return False
        image = session.screenshot(label)
        x, y = int(w['x']), int(w['y'])
        return (image.getpixel((x + 80, y + 110)) == marker
                and image.getpixel((x + 1, y + 1)) == background
                and image.getpixel((x + w['width'] - 2, y + w['height'] - 2)) == background)

    try:
        session.start('sway')
        daemon = session.launch([str(binary), '--daemon', '--managed-shelf', 'Alpha'],
                                'daemon', env=session.env | {'WAYLAND_DEBUG': 'client'})
        session.critical.append(daemon)
        session.wait(lambda: (root / 'ing.ovenl.pantry/Alpha.sock').is_socket(), 'Daemon did not start')
        png = io.BytesIO()
        Image.new('RGB', (48, 32), marker).save(png, format='PNG')
        cli('--shelf', 'Alpha', 'add', '--background', input=png.getvalue())
        cli('--shelf', 'Alpha', 'show')
        mapped = session.wait(floating_window, 'Alpha shelf did not map and float')
        session.place(mapped, 120, 140)
        session.wait(lambda: rendered('rounded'), 'Opaque content and transparent corners did not render')
        assert window()['native'] and window()['pid'] == daemon.pid
        if renderer == 'cpu':
            # A native viewport-sized ARGB8888 buffer proves alpha was selected,
            # rather than matching a cursor or drag icon's smaller SHM buffer.
            w = window()
            pattern = (r'wl_shm_pool[#@]\d+\.create_buffer\(new id wl_buffer[#@]\d+, \d+, '
                       + f'{w["width"]}, {w["height"]}, {w["width"] * 4}, 0\\)')
            assert re.search(pattern, (report / 'daemon.log').read_text()), 'No native ARGB8888 viewport buffer'
        check('opaque_png_and_transparent_rounded_corners')

        session.resize(window(), 520, 320)
        session.wait(lambda: rendered('resized'), 'Resize lost alpha or pixel channel order')
        check('resized_native_buffer_preserves_alpha_and_colors')
        # Debug softbuffer deliberately pads odd-width rows. Require the exact
        # requested width so the fixture's normal resize tolerance cannot hide it.
        session.resize(window(), 521, 321)
        session.wait(lambda: window() and window()['width'] == 521
                     and window()['height'] == 321 and rendered('odd-width'),
                     'Odd-width padded buffer did not render at the requested size')
        check('odd_width_native_buffer_preserves_alpha_and_colors')
        cli('--shelf', 'Alpha', 'hide')
        session.wait(lambda: not window(), 'Shelf did not hide')
        cli('--shelf', 'Alpha', 'show')
        session.wait(lambda: rendered('reopened'), 'Reopened surface lost native alpha')
        check('recreated_surface_preserves_alpha_and_contents')
        session.critical.remove(daemon)
        cli('--stop-daemon')
        assert daemon.wait(timeout=15) == 0

        if renderer == 'glow':
            capture = report / 'viewport.png'
            process = session.launch([str(binary), '--shelf', 'Capture', '--screenshot', str(capture),
                                      '--exit-after', '6', 'show'], 'viewport-callback')

            def captured():
                if not capture.exists():
                    return False
                try:
                    with Image.open(capture) as image:
                        image.load()
                        assert image.mode == 'RGBA' and image.size == (640, 400)
                        assert image.getpixel((0, 0))[3] == 0
                        assert image.getpixel((40, 80))[3] == 255
                    return True
                except OSError:
                    return False

            session.wait(captured, 'Viewport screenshot callback did not save its RGBA frame')
            assert process.wait(timeout=15) == 0
            check('viewport_callback_saves_rgba_and_exits_cleanly')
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


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=PROJECT / 'target/debug/pantry')
    parser.add_argument('--driver', type=Path, default=PROJECT / 'target/debug/examples/input_driver')
    parser.add_argument('--renderer', nargs='+', choices=('cpu', 'glow'), default=['cpu', 'glow'])
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    output = args.output or PROJECT / 'target' / ('wayland-rendering-' + datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%fZ'))
    output.mkdir(parents=True, exist_ok=False)
    binary, driver = output / 'pantry', output / 'input_driver'
    pin_executable(args.binary.resolve(), binary)
    pin_executable(args.driver.resolve(), driver)
    cases = [qualify(renderer, output / renderer, binary, driver) for renderer in args.renderer]
    (output / 'results.json').write_text(json.dumps(dict(
        binary_sha256=digest(binary), driver_sha256=digest(driver), results=cases), indent=2) + '\n')
    return 0 if all(case['status'] == 'passed' for case in cases) else 1


if __name__ == '__main__':
    raise SystemExit(main())
