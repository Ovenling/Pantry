#!/usr/bin/env python3
"""Hardware-rendered residency measurements in a private nested Hyprland.

Only the fixture's own outer compositor window is floated/pinned and sized to
960x640 for stable presentation, and receives render_unfocused.
Application data/input/clipboard/IPC are private. Profiling and trim experiments
are opt-in and their timing results must not be compared to uninstrumented runs.
"""
import argparse
import datetime
import json
import os
from pathlib import Path
import re
import shutil
import socket
import statistics
import struct
import subprocess
import tempfile
import time
import uuid
import xml.etree.ElementTree as ET
import zlib

from thumbnail_performance import wait


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--label', required=True)
    parser.add_argument('--counts', nargs='+', type=int, default=[0, 256])
    parser.add_argument('--cycles', type=int, default=20)
    parser.add_argument('--probe', type=Path)
    parser.add_argument('--trim', action='store_true')
    parser.add_argument('--expect-cleanup', action='store_true',
                        help='Require release of the EGL binding after every window teardown')
    parser.add_argument('--settle-seconds', type=float, default=5,
                        help='Wait before each idle sample; excluded from opening timing')
    args = parser.parse_args()
    assert not args.trim or args.probe, '--trim requires the allocator probe'
    assert args.cycles > 0 and all(count >= 0 for count in args.counts)
    assert args.settle_seconds >= 0
    root = Path(tempfile.mkdtemp(prefix='pantry-hl-', dir='/tmp'))
    print(f'Artifacts: {root}', flush=True)
    binary = str(args.binary.resolve())
    parent_env = dict(os.environ)
    parent = Path(parent_env['XDG_RUNTIME_DIR'])/parent_env['WAYLAND_DISPLAY']
    env = dict(parent_env)
    for key in ('DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK', 'HYPRLAND_INSTANCE_SIGNATURE',
                'LIBGL_ALWAYS_SOFTWARE', 'GALLIUM_DRIVER', 'MESA_LOADER_DRIVER_OVERRIDE',
                'WAYLAND_DEBUG', 'PANTRY_PREVIEW_STATS', 'LD_PRELOAD'):
        env.pop(key, None)
    env.update(WAYLAND_DISPLAY=str(parent), XDG_RUNTIME_DIR=str(root),
               XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"), XDG_CACHE_HOME=str(root/'cache'),
               XDG_CONFIG_HOME=str(root/'config'), DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/bus',
               HYPRLAND_NO_SD_VARS='1', HYPRLAND_NO_SD_NOTIFY='1', AQ_DRM_DEVICES='/dev/null')
    processes, streams = [], []
    def start(command, label, launch_env=None):
        stream = (root/(label+'.log')).open('wb'); streams.append(stream)
        p = subprocess.Popen(command, env=launch_env or env, cwd=root, stdout=stream, stderr=stream)
        processes.append(p); return p
    def run(command, launch_env=None):
        return subprocess.run(command, env=launch_env or env, check=True, capture_output=True, timeout=20).stdout
    def ctl(*arguments):
        return run(['hyprctl', *arguments])
    def query(command):
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(3); stream.connect(str(ipc))
            stream.sendall(command.encode()); data = b''
            while part := stream.recv(65536):
                data += part
                assert len(data) <= 1024*1024
            return json.loads(data)
    def window(pid):
        return next((w for w in query('j/clients') if w['pid'] == pid and w['mapped']), None)
    def output_ready():
        monitors = query('j/monitors')
        return (len(monitors) == 1 and
                all(monitors[0][k] == v for k,v in {'width':960,'height':640,'scale':1}.items()))
    def control(name, command):
        run([binary, '--shelf', name, command])
    def probe(pid, command='stats'):
        if not args.probe: return None
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(5); stream.connect(str(root/f'heap-{pid}.sock'))
            stream.sendall(command.encode()); stream.shutdown(socket.SHUT_WR)
            data = b''
            while part := stream.recv(65536): data += part
            return json.loads(data)
    def gpu(pid):
        tree = ET.fromstring(run(['nvidia-smi', '-q', '-x']))
        devices = []
        for device in tree.findall('gpu'):
            for p in device.findall('./processes/process_info'):
                if p.findtext('pid') == str(pid):
                    devices.append({'gpu': device.findtext('product_name'),
                                    'type': p.findtext('type'), 'used_memory': p.findtext('used_memory')})
        return devices
    def cpu(pid):
        fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
        return sum(int(fields[i]) for i in (11, 12))/os.sysconf('SC_CLK_TCK')
    def mappings(pid, label):
        text = Path(f'/proc/{pid}/smaps').read_text()
        (root/(label+'-smaps.txt')).write_text(text)
        groups = {}
        current = None
        for line in text.splitlines():
            if re.match(r'[0-9a-f]+-[0-9a-f]+ ', line):
                fields = line.split(maxsplit=5)
                name = fields[5] if len(fields) == 6 else '[anonymous]'
                current = groups.setdefault(name, {'Rss': 0, 'Pss': 0, 'Private_Dirty': 0})
            elif current is not None and ':' in line:
                key, value = line.split(':', 1)
                if key in current: current[key] += int(value.split()[0])/1024
        return sorted((dict(mapping=k, **v) for k, v in groups.items()), key=lambda g:g['Rss'], reverse=True)[:12]
    def idle(pid, label):
        time.sleep(args.settle_seconds)
        started = time.monotonic(); ticks = cpu(pid); samples = []
        for _ in range(10):
            values = {}
            for line in Path(f'/proc/{pid}/smaps_rollup').read_text().splitlines()[1:]:
                key, value = line.split(':', 1)
                if key in ('Rss', 'Pss', 'Private_Clean', 'Private_Dirty'):
                    values[key] = int(value.split()[0])/1024
            samples.append(values); time.sleep(.2)
        result = {k:statistics.median(s[k] for s in samples) for k in samples[0]}
        result['cpu_percent_one_core'] = 100*(cpu(pid)-ticks)/(time.monotonic()-started)
        result['heap'] = probe(pid)
        result['gpu'] = gpu(pid)
        result['mappings'] = mappings(pid, label)
        return result
    color = bytes((37, 181, 211))
    def ready(pid, count):
        w = window(pid)
        if not w or not w['floating'] or not w['pinned'] or w['xwayland'] or w['size'] != [640, 400]:
            return False
        x, y = w['at']
        data = run(['grim', '-s', '1', '-t', 'ppm', '-g', f'{x},{y} 640x400', '-'])
        magic, dimensions, maximum, pixels = data.split(b'\n', 3)
        assert (magic, dimensions, maximum) == (b'P6', b'640 400', b'255')
        def pixel(x,y): return pixels[(y*640+x)*3:(y*640+x)*3+3]
        # A fully painted default background fences the visibility fade.
        if pixel(10, 100) != bytes((241, 243, 246)):
            return False
        if count and any(max(abs(a-b) for a,b in zip(pixel(x,110), color)) > 2 for x in (82,226,370,514)):
            return False
        return data
    report = {'date': datetime.date.today().isoformat(), 'label': args.label, 'binary': binary, 'cycles': args.cycles,
              'instrumented': bool(args.probe), 'trim_experiment': args.trim, 'counts': [],
              'expect_cleanup': args.expect_cleanup, 'settle_seconds': args.settle_seconds,
              'kernel': os.uname().release}
    try:
        config = root/'hyprland.lua'
        config.write_text('hl.monitor({output="",mode="preferred",position="auto",scale=1})\n'
                          'hl.config({animations={enabled=false},xwayland={enabled=false},debug={vfr=false,damage_tracking=0},decoration={blur={enabled=false},shadow={enabled=false}}})\n')
        compositor = start(['Hyprland', '--config', str(config)], 'hyprland')
        wait(lambda:list((root/'hypr').glob('*/.socket.sock')) and list(root.glob('wayland-*.lock')), 'Private Hyprland')
        ipc = next((root/'hypr').glob('*/.socket.sock'))
        env['HYPRLAND_INSTANCE_SIGNATURE'] = ipc.parent.name
        env['WAYLAND_DISPLAY'] = next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        assert not ctl('configerrors').strip()
        if parent_env.get('HYPRLAND_INSTANCE_SIGNATURE'):
            def outer():
                return [w for w in json.loads(run(['hyprctl','-j','clients'],parent_env))
                        if w['pid']==compositor.pid and w['mapped'] and re.fullmatch(r'0x[0-9a-fA-F]{1,16}',w['address'])]
            outputs = wait(outer, 'Outer test window')
            for w in outputs:
                selector = 'address:'+w['address']
                assert run(['hyprctl','dispatch',f'hl.dsp.window.set_prop({{window="{selector}",prop="render_unfocused",value="1"}})'],parent_env).strip()==b'ok'
                for action in ('float','pin'):
                    assert run(['hyprctl','dispatch',f'hl.dsp.window.{action}({{window="{selector}",action="enable"}})'],parent_env).strip()==b'ok'
                assert run(['hyprctl','dispatch',f'hl.dsp.window.resize({{window="{selector}",x=960,y=640,relative=false}})'],parent_env).strip()==b'ok'
            report['outer_test_windows'] = [{k:w[k] for k in ('pid','address','class')} for w in outputs]
            time.sleep(.5)
        wait(output_ready, 'Fixed 960x640 scale-1 output')
        report['compositor'] = query('j/version')
        report['monitors'] = query('j/monitors')
        monitor = report['monitors'][0]
        assert monitor['width']/monitor['scale'] >= 640 and monitor['height']/monitor['scale'] >= 400, monitor
        for device in query('j/devices')['mice']+query('j/devices')['keyboards']:
            assert ctl('eval','hl.device({name='+json.dumps(device['name'])+',enabled=false})').strip()==b'ok'
        start(['wtype', '-s', '600000'], 'keyboard')
        report['gpu_environment'] = run(['nvidia-smi','--query-gpu=name,driver_version','--format=csv,noheader']).decode().strip()
        picture = root/'Image.png'
        def chunk(kind,data): return struct.pack('>I',len(data))+kind+data+struct.pack('>I',zlib.crc32(kind+data))
        picture.write_bytes(b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',768,512,8,2,0,0,0))+
                            chunk(b'IDAT',zlib.compress((b'\0'+color*768)*512))+chunk(b'IEND',b''))
        for count in args.counts:
            name = f'images-{count}'; directory = root/'data/ing.ovenl.pantry'/name
            directory.mkdir(parents=True,mode=0o700)
            (directory/'manifest.json').write_text(json.dumps({'version':1,'items':[
                {'id':str(uuid.uuid4()),'content':{'kind':'reference','path':{'unix':list(os.fsencode(picture))},'directory':False}}
                for _ in range(count)]}))
            app_env = dict(env)
            if args.probe: app_env['LD_PRELOAD'] = str(args.probe.resolve())
            app = start([binary,'--daemon','--managed-shelf',name],name,app_env)
            wait(lambda:f'Restored {count} saved item(s)' in (root/(name+'.log')).read_text(), 'Restore')
            result = {'items': count, 'initial_hidden': idle(app.pid,name+'-initial'), 'opening_ms': [], 'map_ms': [], 'window_sizes': [], 'samples': []}
            report['counts'].append(result)
            for cycle in range(1,args.cycles+1):
                assert output_ready(), 'Output size changed between openings'
                begun = time.monotonic(); control(name,'show')
                wait(lambda:window(app.pid), 'Window map')
                result['map_ms'].append(1000*(time.monotonic()-begun))
                frame = wait(lambda:ready(app.pid,count), 'Rendered shelf')
                result['opening_ms'].append(1000*(time.monotonic()-begun))
                assert output_ready(), 'Output size changed while rendering'
                result['window_sizes'].append(window(app.pid)['size'])
                if cycle in {1,5,args.cycles}:
                    (root/f'{name}-cycle-{cycle}.ppm').write_bytes(frame)
                    visible = idle(app.pid,f'{name}-visible-{cycle}')
                    assert any(g['type']=='G' for g in visible['gpu']), 'Pantry is not an NVIDIA graphics client'
                control(name,'hide'); wait(lambda:window(app.pid) is None, 'Window hidden')
                if args.expect_cleanup:
                    wait(lambda:(root/(name+'.log')).read_text().count(
                        'Released remaining EGL render-thread binding.') == cycle,
                        'EGL binding released after teardown')
                if cycle in {1,5,args.cycles}:
                    sample = {'cycle':cycle,'visible':visible,'hidden':idle(app.pid,f'{name}-hidden-{cycle}')}
                    if args.trim:
                        sample['trim'] = probe(app.pid,'trim')
                        sample['after_trim'] = idle(app.pid,f'{name}-trimmed-{cycle}')
                    result['samples'].append(sample)
                else: time.sleep(.2)
                print(f'{args.label}: {count} jars, cycle {cycle}/{args.cycles}',flush=True)
                (root/'report.json').write_text(json.dumps(report,indent=2)+'\n')
            run([binary, '--stop-daemon']); assert app.wait(timeout=10)==0
            result['completed'] = True
            (root/'report.json').write_text(json.dumps(report,indent=2)+'\n')
    except Exception:
        if 'app' in locals() and app.poll() is None:
            threads = []
            for task in Path(f'/proc/{app.pid}/task').iterdir():
                try:
                    threads.append({'tid':int(task.name), 'name':(task/'comm').read_text().strip(),
                                    'wait':(task/'wchan').read_text().strip()})
                except OSError: pass
            (root/'stalled-threads.json').write_text(json.dumps(threads,indent=2))
            (root/'stalled-window.json').write_text(json.dumps(window(app.pid),indent=2))
            if shutil.which('gdb'):
                with (root/'stalled-stacks.txt').open('wb') as output:
                    subprocess.run(['gdb','-q','-batch','-p',str(app.pid),'-ex','thread apply all bt'],
                                   env=env,stdout=output,stderr=output,timeout=30)
        raise
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:process.wait(timeout=4)
                except subprocess.TimeoutExpired:process.kill();process.wait()
        for stream in streams:stream.close()


if __name__ == '__main__': main()
