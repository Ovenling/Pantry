#!/usr/bin/env python3
"""Preview orientation/freshness in private native Wayland, with original-byte checks.

Synthetic references and a private clipboard only. Counter tracing checks cache
reuse and absence of idle/hidden filesystem work, not performance timings.
"""
import argparse
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile
import time
import uuid
import zlib

from thumbnail_performance import wait


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix='pantry-preview-', dir='/tmp'))
    print(f'Artifacts: {root}', flush=True)
    env = dict(os.environ)
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK',
                'HYPRLAND_INSTANCE_SIGNATURE', 'DBUS_SESSION_BUS_ADDRESS', 'WAYLAND_DEBUG'):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"),
               XDG_CONFIG_HOME=str(root/'config'), XDG_CACHE_HOME=str(root/'cache'),
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman',
               LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2', PANTRY_PREVIEW_STATS='1')
    config = root/'sway.conf'
    config.write_text('output HEADLESS-1 resolution 1600x1100\nseat seat0 fallback true\n'
                      'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                      'focus_follows_mouse no\noutput * bg #264557 solid_color\n'
                      'for_window [app_id="ing.ovenl.pantry"] floating enable, move position 0 0\n')
    processes, streams, passed = [], [], []
    def start(command, name, **kwargs):
        stream = (root/(name+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream, **kwargs)
        processes.append(process); return process
    def run(command):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=20).stdout
    def control(*flags):
        run([binary, '--shelf', 'previews', *flags])
    def window():
        def visit(node):
            if node.get('pid') == app.pid: return node
            return next((found for c in node.get('nodes', [])+node.get('floating_nodes', [])
                         if (found := visit(c))), None)
        return visit(json.loads(run(['swaymsg', '-r', '-t', 'get_tree'])))
    def capture():
        w = window()
        if not w or w['window_rect']['width'] != 640: return None
        assert not w.get('window'), 'XWayland must not be used'
        r = w['rect']
        return run(['grim', '-s', '1', '-t', 'ppm', '-g', f"{r['x']},{r['y']} 640x{r['height']}", '-'])
    def pixels(frame): return frame.split(b'\n', 3)[3]
    def solid(slot, color):
        frame = capture()
        if not frame: return None
        data = pixels(frame)
        left = 18 + 144*slot
        paper = b''.join(data[(y*640+left)*3:(y*640+left+128)*3] for y in range(58,186))
        return frame if paper.count(bytes(color)) > 5000 else None
    def placeholder(slot):
        frame = capture()
        if not frame: return None
        data = pixels(frame); x = 54 + 144*slot
        r,g,b = data[(100*640+x)*3:(100*640+x)*3+3]
        return frame if r > 190 and g > 180 and b > 150 and r >= g >= b else None
    def shortcut(key):
        run(['wtype', '-M', 'ctrl', '-k', key, '-m', 'ctrl', '-s', '350'])
    log = root/'app.log'
    def counts():
        text = log.read_text()
        return (text.count('Preview source check:'), text.count('Preview cache:'))
    def quiet():
        # Wait for pending first-frame work before observing a full idle interval.
        previous = counts()
        for _ in range(20):
            time.sleep(.3); current = counts()
            if current == previous: return current
            previous = current
        raise AssertionError('Preview work did not settle')
    def hide():
        control('hide'); wait(lambda: window() is None, 'Window hidden')
    def show():
        control('show'); wait(window, 'Window mapped')
        run(['swaymsg', f'[pid={app.pid}] focus'])
    def check(label):
        passed.append(label); print('PASS:', label, flush=True)
    def chunk(kind, data):
        return struct.pack('>I',len(data))+kind+data+struct.pack('>I',zlib.crc32(kind+data))
    colors = [(230,20,30), (20,180,40), (30,50,220), (230,180,20)]
    def png(color=None, orientation=None):
        w,h = (120,180) if color is None else (96,64)
        rows = b''.join(b'\0'+b''.join(bytes(color or colors[(x>=w//2)+2*(y>=h//2)]) for x in range(w)) for y in range(h))
        exif = b''
        if orientation is not None:
            tiff = b'II'+struct.pack('<HIHHHIHHI',42,8,1,0x112,3,1,orientation,0,0)
            exif = chunk(b'eXIf',tiff)
        return (b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',w,h,8,2,0,0,0))+
                exif+chunk(b'IDAT',zlib.compress(rows,level=0))+chunk(b'IEND',b''))
    photo, changing, disappearing, missing, filler, prefetched = [root/name for name in
        ('Rotated.png','Changing.png','Disappearing.png','Missing.png','Filler.png','Prefetched.png')]
    original = png(orientation=6)
    photo.write_bytes(original)
    changing.write_bytes(png(colors[1])); disappearing.write_bytes(png(colors[0]))
    filler.write_bytes(png((70,110,160))); prefetched.write_bytes(png(colors[1]))
    paths = [photo,changing,disappearing,missing]+[filler]*28
    # Row four is below the viewport and within the prefetch window.
    prefetched_index = 12
    paths[prefetched_index] = prefetched
    ids = [str(uuid.uuid4()) for _ in paths]
    directory = root/'data/ing.ovenl.pantry/previews'; directory.mkdir(parents=True, mode=0o700)
    manifest = directory/'manifest.json'
    records = [{'id':id,'content':{'kind':'reference','path':{'unix':list(os.fsencode(path))},'directory':False}}
               for id,path in zip(ids,paths)]
    manifest.write_text(json.dumps({'version':1,'items':records}))
    try:
        start(['sway','--unsupported-gpu','-c',str(config)],'sway')
        wait(lambda:list(root.glob('sway-ipc.*.sock')) and list(root.glob('wayland-*.lock')), 'Private Sway')
        env['SWAYSOCK'] = str(next(root.glob('sway-ipc.*.sock')))
        env['WAYLAND_DISPLAY'] = next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        start(['wtype','-s','600000'],'keyboard')
        app = start([binary,'--daemon','--managed-shelf','previews'],'app')
        wait(lambda:'Restored 32 saved item(s)' in log.read_text(), 'Restored references')
        assert counts() == (0,0), 'Hidden startup must not inspect files'
        show(); wait(lambda:solid(1,colors[1]) and solid(2,colors[0]) and placeholder(3), 'Initial tile previews')
        frame = capture(); (root/'initial.ppm').write_bytes(frame)
        data = pixels(frame); centers = []
        for color in colors:
            points = [(x,y) for y in range(58,186) for x in range(18,146)
                      if all(abs(a-b)<=2 for a,b in zip(data[(y*640+x)*3:(y*640+x)*3+3],color))]
            assert len(points)>800, (color,len(points))
            centers.append(tuple(sum(p[i] for p in points)/len(points) for i in (0,1)))
        # Orientation 6: blue/red across the top, yellow/green below.
        assert centers[2][0]<centers[0][0] and centers[3][0]<centers[1][0], centers
        assert centers[2][1]<centers[3][1] and centers[0][1]<centers[1][1], centers
        check('EXIF orientation renders upright, with missing references retaining their tiles')

        before = quiet(); time.sleep(.6); assert counts()==before
        hide(); show(); wait(lambda:solid(1,colors[1]), 'Warm reopen')
        assert quiet()[1]==before[1], 'Unchanged files must reuse decoded pixels'
        check('Idle frames do not inspect files; unchanged reopening reuses cached pixels')

        hide(); before = quiet()
        stat = changing.stat(); replacement = root/'Replacement.png'
        replacement.write_bytes(png(colors[2])); assert replacement.stat().st_size == stat.st_size
        os.utime(replacement,ns=(stat.st_atime_ns,stat.st_mtime_ns)); os.replace(replacement,changing)
        disappearing.unlink(); missing.write_bytes(png(colors[1]))
        time.sleep(.6); assert counts()==before, 'Hidden file changes must not trigger work'
        show(); wait(lambda:solid(1,colors[2]) and placeholder(2) and solid(3,colors[1]), 'Changed, deleted, and restored previews')
        check('Reopen detects same-size/mtime replacement, deletion and a newly restored missing file')

        hide(); disappearing.write_bytes(png(colors[0])); show()
        wait(lambda:solid(2,colors[0]), 'Deleted file returns')
        check('A deleted image regains its preview when its original path returns')

        # The fourth row was prefetched while off screen. Reveal it without dropping
        # its existing demand/texture; a revision must replace the old image.
        wait(lambda:log.read_text().count(f'Preview source check: {ids[prefetched_index]}.')>=2, 'Nearby preview prepared')
        quiet(); purple = (180,50,180); prefetched.write_bytes(png(purple))
        run(['wtype','-k','Home','-s','200', *['-k','Down','-s','180']*3, '-s','600'])
        wait(lambda:(f:=capture()) and pixels(f).count(bytes(purple))>5000, 'Prefetched image refreshed on entry')
        check('An already-prefetched texture refreshes when its tile enters view')

        run(['wtype','-k','End','-s','600']); quiet()
        changing.write_bytes(png(colors[0])); run(['wtype','-k','Home','-s','600'])
        wait(lambda:solid(1,colors[0]), 'Changed cached image after scrolling')
        check('Scrolling away and back revalidates cached references without recreating the window')

        hide(); changing.write_bytes(b'unsupported replacement'); show()
        wait(lambda: solid(1, (255, 255, 255)) and not solid(1, colors[0]),
             'Unsupported file replaces the stale preview with a file tile')
        hide(); changing.write_bytes(png(colors[2])); show()
        wait(lambda:solid(1,colors[2]), 'Unsupported file becomes an image again')
        assert json.loads(manifest.read_text())['items']==records
        run(['wtype','-k','Home','-s','200','-k','Right','-s','200']); shortcut('c')
        assert changing.as_uri().encode() in run(['wl-paste','-n','-t','text/uri-list'])
        assert photo.read_bytes()==original
        check('Unsupported replacements recover; refresh preserves item order, paths and original file bytes')

        publisher = start(['wl-copy','--foreground','--type','image/png'],'publisher',stdin=subprocess.PIPE)
        publisher.stdin.write(original); publisher.stdin.close()
        def published():
            try: return run(['wl-paste','-n','-t','image/png'])==original
            except subprocess.CalledProcessError: return False
        wait(published, 'Private PNG clipboard')
        shortcut('v'); wait(lambda:len(json.loads(manifest.read_text())['items'])==33, 'Pasted oriented PNG')
        time.sleep(.5); shortcut('c')
        assert run(['wl-paste','-n','-t','image/png'])==original
        hide(); assert run(['wl-paste','-n','-t','image/png'])==original
        check('An oriented pasted PNG copies byte-for-byte, including metadata, while visible and hidden')
        quiet(); before = counts(); time.sleep(.6); assert counts()==before
        for kind in ('cache','textures'):
            stats = [tuple(map(int,p)) for p in re.findall(rf'Preview {kind}: (\d+) bytes, (\d+) entries\.',log.read_text())]
            assert stats and max(b for b,_ in stats)<=16*1024*1024 and max(n for _,n in stats)<=128
        assert 'Preview textures: 0 bytes, 0 entries.' in log.read_text()
        run([binary, '--stop-daemon']); assert app.wait(timeout=10)==0
        check('Cache/texture budgets, hidden inactivity, texture release and clean shutdown are preserved')
        (root/'results.json').write_text(json.dumps({'passed':passed},indent=2)+'\n')
    except Exception:
        if 'app' in locals() and app.poll() is None:
            try:
                frame = capture()
                if frame: (root/'failure.ppm').write_bytes(frame)
                (root/'failure-window.json').write_text(json.dumps(window(),indent=2))
            except (OSError, subprocess.SubprocessError): pass
        raise
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:process.wait(timeout=4)
                except subprocess.TimeoutExpired:process.kill();process.wait()
        for stream in streams:stream.close()


if __name__ == '__main__': main()
