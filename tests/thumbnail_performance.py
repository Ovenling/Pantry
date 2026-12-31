#!/usr/bin/env python3
"""Measure optimized Pantry in a private, software-rendered native Wayland session.

No tracing/instrumentation in timed runs. Opening ends when a compositor capture
contains visible wood (empty case) or all four opaque image stickers.
The endpoint includes capture/poll overhead; it is not a GPU presentation timer.
"""
import argparse
import json
import os
import re
from pathlib import Path
import socket
import statistics
import struct
import subprocess
import tempfile
import time
import uuid
import zlib


def wait(predicate, label, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(.02)
    raise AssertionError(label)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--counts', nargs='+', type=int, default=[0, 24, 256])
    parser.add_argument('--repeats', type=int, default=5)
    parser.add_argument('--label', required=True)
    parser.add_argument('--stress', action='store_true', help='Traverse the full collection, verify eviction/Undo/copy, and enable budget counters; do not use these timings as benchmarks')
    args = parser.parse_args()
    root = Path(tempfile.mkdtemp(prefix='pantry-native-perf-', dir='/tmp'))
    print(f'Artifacts: {root}', flush=True)
    binary = str(args.binary.resolve())
    env = dict(os.environ)
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK',
                'DBUS_SESSION_BUS_ADDRESS', 'HYPRLAND_INSTANCE_SIGNATURE', 'WAYLAND_DEBUG', 'PANTRY_PREVIEW_STATS'):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"), XDG_CONFIG_HOME=str(root / "config"),
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman',
               LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2')
    if args.stress:
        env['PANTRY_PREVIEW_STATS'] = '1'
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1600x1100\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                      'focus_follows_mouse no\noutput * bg #264557 solid_color\n'
                      'for_window [app_id="ing.ovenl.pantry"] floating enable, move position 0 0\n')
    # Compressible synthetic images isolate preview growth from original-byte growth.
    def chunk(kind, data):
        return struct.pack('>I', len(data))+kind+data+struct.pack('>I', zlib.crc32(kind+data))
    picture = root/'Image.png'
    color = bytes((37, 181, 211))
    picture.write_bytes(b'\x89PNG\r\n\x1a\n' +
                       chunk(b'IHDR', struct.pack('>IIBBBBB', 768, 512, 8, 2, 0, 0, 0)) +
                       chunk(b'IDAT', zlib.compress((b'\0'+color*768)*512)) + chunk(b'IEND', b''))
    processes, streams = [], []
    def start(command, name):
        stream = (root/(name+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream)
        processes.append(process)
        return process
    def run(command):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=30).stdout
    def exact(stream, count):
        output = b''
        while len(output) < count:
            part = stream.recv(count-len(output))
            assert part, 'IPC disconnected'
            output += part
        return output
    def ipc(kind, payload=b''):
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(3); stream.connect(env['SWAYSOCK'])
            stream.sendall(b'i3-ipc'+struct.pack('=II', len(payload), kind)+payload)
            header = exact(stream, 14)
            return json.loads(exact(stream, struct.unpack_from('=I', header, 6)[0]))
    def window(pid):
        def visit(node):
            if node.get('pid') == pid and node.get('app_id') == 'ing.ovenl.pantry':
                return node
            return next((v for c in node.get('nodes', [])+node.get('floating_nodes', [])
                         if (v := visit(c))), None)
        return visit(ipc(4))
    def control(name, flag):
        run([binary, '--shelf', name, flag])
    def memory(pid):
        values = {}
        for line in Path(f'/proc/{pid}/smaps_rollup').read_text().splitlines()[1:]:
            key, value = line.split(':', 1)
            if key in ('Rss', 'Pss', 'Private_Clean', 'Private_Dirty'):
                values[key] = int(value.split()[0])/1024
        return values
    def idle(pid):
        time.sleep(2)
        samples = []
        for _ in range(5):
            samples.append(memory(pid)); time.sleep(.1)
        return {key: statistics.median(s[key] for s in samples) for key in samples[0]}
    def ready(pid, count):
        current = window(pid)
        if not current or current['window_rect']['width'] != 640:
            return False
        rect = current['rect']
        frame = run(['grim', '-t', 'ppm', '-g', f"{rect['x']},{rect['y']} 640x400", '-'])
        header, dimensions, maximum, pixels = frame.split(b'\n', 3)
        assert (header, dimensions, maximum) == (b'P6', b'640 400', b'255')
        def pixel(x, y):
            return pixels[(y*640+x)*3:(y*640+x)*3+3]
        # Guard timing against an unpainted or partly faded viewport.
        if pixel(10, 100) != bytes((241, 243, 246)):
            return False
        if count and any(max(abs(a-b) for a, b in zip(pixel(x, 110), color)) > 2
                         for x in (82, 226, 370, 514)):
            return False
        return frame
    report = {'label': args.label, 'binary': binary, 'counts': [],
              'compositor': 'Sway headless / pixman', 'app_renderer': 'Mesa software, LP_NUM_THREADS=2',
              'display': [1600, 1100, 1], 'idle_seconds': 2, 'repeats': args.repeats,
              'kernel': os.uname().release}
    try:
        start(['sway', '--unsupported-gpu', '-c', str(config)], 'sway')
        wait(lambda: list(root.glob('sway-ipc.*.sock')) and list(root.glob('wayland-*.lock')), 'Sway')
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        env['WAYLAND_DISPLAY'] = next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        start(['wtype', '-s', '600000'], 'keyboard')
        for count in args.counts:
            name = f'images-{count}'
            directory = root/'data'/'ing.ovenl.pantry'/name
            directory.mkdir(parents=True, mode=0o700)
            records = [{'id': str(uuid.uuid4()), 'content': {'kind': 'reference',
                        'path': {'unix': list(os.fsencode(picture))}, 'directory': False}}
                       for _ in range(count)]
            (directory/'manifest.json').write_text(json.dumps({'version': 1, 'items': records}))
            begun = time.monotonic()
            app = start([binary, '--daemon', '--managed-shelf', name], name)
            wait(lambda: f'Restored {count} saved item(s)' in (root/(name+'.log')).read_text(), 'Restore')
            result = {'items': count, 'restore_ms': (time.monotonic()-begun)*1000,
                      'hidden_before_open_mib': idle(app.pid), 'opening_ms': [], 'map_ms': []}
            for trial in range(args.repeats):
                begun = time.monotonic(); control(name, 'show')
                wait(lambda: window(app.pid), 'Map')
                result['map_ms'].append((time.monotonic()-begun)*1000)
                frame = wait(lambda: ready(app.pid, count), 'First shelf with full previews')
                result['opening_ms'].append((time.monotonic()-begun)*1000)
                if trial == 0:
                    (root/f'{name}-open.ppm').write_bytes(frame)
                    result['visible_idle_mib'] = idle(app.pid)
                    if count:
                        # Demand the other end, then return to the same opening view.
                        run(['wtype', '-k', 'End', '-s', '1000', '-k', 'Home', '-s', '1000'])
                    result['after_navigation_mib'] = idle(app.pid)
                    if args.stress and count >= 256:
                        log = root/(name+'.log')
                        result['stress_navigation_ready_ms'] = []
                        for step in range(count//16+2):
                            # Separate key presses by frames; egui's key_pressed
                            # reports a boolean, not the number in a rapid burst.
                            run(['wtype', *['-k', 'Down', '-s', '120']*4, '-s', '600'])
                            begun_navigation = time.monotonic()
                            last_frame = None
                            def navigation_ready():
                                nonlocal last_frame
                                current = window(app.pid)['rect']
                                last_frame = run(['grim', '-t', 'ppm', '-g',
                                                  f"{current['x']},{current['y']} 640x{current['height']}", '-'])
                                return last_frame if last_frame.split(b'\n', 3)[3].count(color) > 10000 else None
                            try:
                                wait(navigation_ready, 'Previews after asynchronous navigation', seconds=15)
                            except AssertionError:
                                if last_frame: (root/f'navigation-{step}-missing.ppm').write_bytes(last_frame)
                                raise
                            result['stress_navigation_ready_ms'].append(1000*(time.monotonic()-begun_navigation))
                        def shortcut(key, shift=False):
                            run(['wtype', '-M', 'ctrl', *(['-M', 'shift'] if shift else []),
                                 '-k', key, *(['-m', 'shift'] if shift else []), '-m', 'ctrl', '-s', '500'])
                        run(['wtype', '-k', 'End', '-s', '300'])
                        shortcut('c')
                        assert picture.as_uri().encode() in run(['wl-paste', '-n', '-t', 'text/uri-list'])
                        run(['wtype', '-k', 'Delete', '-s', '500'])
                        shortcut('z'); shortcut('z', shift=True); shortcut('z')
                        assert len(json.loads((directory/'manifest.json').read_text())['items']) == count
                        run(['wtype', '-k', 'Home', '-s', '600'])
                        wait(lambda: ready(app.pid, count), 'First-page previews after eviction and history')
                        stats = {kind: [tuple(map(int, pair)) for pair in re.findall(
                            rf'Preview {kind}: (\d+) bytes, (\d+) entries\.', log.read_text())]
                                 for kind in ('cache', 'textures')}
                        for kind, samples in stats.items():
                            assert samples and max(x[0] for x in samples) <= 16*1024*1024, kind
                            assert max(x[1] for x in samples) <= 128, kind
                        assert max(x[0] for x in stats['cache']) >= 14*1024*1024, 'Fixture did not pressure the cache'
                        assert len(stats['cache']) > 256, 'First-page eviction was not exercised'
                        result['stress_peak_bytes'] = {k: max(x[0] for x in v) for k, v in stats.items()}
                        result['stress_decodes'] = len(stats['cache'])
                        result['after_traversal_mib'] = idle(app.pid)
                control(name, 'hide'); wait(lambda: not window(app.pid), 'Hide')
                if trial == 0:
                    result['hidden_after_open_mib'] = idle(app.pid)
                    if args.stress:
                        text = (root/(name+'.log')).read_text()
                        assert 'Preview textures: 0 bytes, 0 entries.' in text
                        seen = text.count('Preview cache:')
                        time.sleep(.3)
                        assert (root/(name+'.log')).read_text().count('Preview cache:') == seen
                else:
                    time.sleep(.3)
            result['hidden_after_cycles_mib'] = idle(app.pid)
            run([binary, '--stop-daemon']); assert app.wait(timeout=10) == 0
            report['counts'].append(result)
            (root/'report.json').write_text(json.dumps(report, indent=2)+'\n')
            print(json.dumps(result), flush=True)
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=3)
                except subprocess.TimeoutExpired: process.kill(); process.wait()
        for stream in streams: stream.close()


if __name__ == '__main__':
    main()
