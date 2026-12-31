#!/usr/bin/env python3
"""Native PNG drops into a private Chromium File API or Firefox file input.

No Discord account, external upload, user clipboard, or browser profile is used.
The page only reports metadata and hashes to a loopback server in this process.
Use --firefox /path/to/firefox for the native file input. No script handles its
drop or assigns its FileList. Use --expect-no-image-file to check an old binary.
"""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import select
import struct
import subprocess
import tempfile
import threading
import time
import zlib

from native_smoke import wait_for


PAGE = b'''<!doctype html><meta charset="utf-8"><title>Pantry image receiver</title>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src blob:">
<style>body{margin:0;padding:30px;background:#eee;color:#222;font:18px sans-serif;min-height:100vh;box-sizing:border-box}pre{white-space:pre-wrap}
#upload{position:fixed;inset:0;width:100%;height:100%;font:24px sans-serif;z-index:10;background:#ddd}
#upload::file-selector-button{width:100%;height:100%}</style>
<input id="upload" type="file" hidden>
<h1>Native file drop receiver</h1><p>Files stay in this private test.</p><pre id="result">Ready</pre>
<script>
let sequence=0;
const fileInput=__FILE_INPUT__;
const upload=document.getElementById('upload');
upload.hidden=!fileInput;
fetch('/ready');
addEventListener('error',e=>fetch('/trace',{method:'POST',body:JSON.stringify({error:e.message})}));
for(const kind of ['dragenter','dragover','dragleave','drop']) addEventListener(kind,e=>{
 fetch('/trace',{method:'POST',body:JSON.stringify({event:kind,types:[...e.dataTransfer.types]})});
});
addEventListener('dragover',e=>{
 if(fileInput)return;
 e.preventDefault();e.dataTransfer.dropEffect='copy';
 fetch('/trace',{method:'POST',body:JSON.stringify({accepted:e.defaultPrevented,allowed:e.dataTransfer.effectAllowed,effect:e.dataTransfer.dropEffect})});
});
async function reportFiles(files,metadata){
 const report={sequence:++sequence,...metadata,files:[]};
 try {
  for(const file of files) {
   const bytes=await file.arrayBuffer();
   const hash=[...new Uint8Array(await crypto.subtle.digest('SHA-256',bytes))].map(b=>b.toString(16).padStart(2,'0')).join('');
   const entry={name:file.name,type:file.type,size:file.size,sha256:hash};
   const bitmap=await createImageBitmap(file);
   entry.width=bitmap.width;entry.height=bitmap.height;bitmap.close();
   report.files.push(entry);
  }
 }catch(error){report.error=String(error);}
 document.getElementById('result').textContent=JSON.stringify(report,null,2);
 await fetch('/result',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(report)});
}
addEventListener('drop',async e=>{
 if(fileInput)return;
 e.preventDefault();
 await reportFiles([...e.dataTransfer.files],{types:[...e.dataTransfer.types],text:e.dataTransfer.getData('text/plain'),uri:e.dataTransfer.getData('text/uri-list')});
});
upload.addEventListener('change',async()=>reportFiles([...upload.files],{types:['Files'],text:'',uri:''}));
</script>'''


def png(width, height):
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    # Uncompressed, synthetic RGBA pixels also exercise transfers over 8 MiB.
    data = (b'\0' + bytes((72, 126, 179, 255)) * width) * height
    return (b'\x89PNG\r\n\x1a\n'
            + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(data, level=0)) + chunk(b'IEND', b''))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--driver', required=True, type=Path)
    parser.add_argument('--chromium', default='chromium')
    parser.add_argument('--firefox', help='Use this Firefox executable and its native file input')
    parser.add_argument('--hyprland', action='store_true')
    parser.add_argument('--expect-no-image-file', action='store_true')
    parser.add_argument('--link-only', action='store_true', help='Check a URL drag as plain text without image transfers')
    args = parser.parse_args()
    assert not (args.firefox and (args.hyprland or args.link_only)), 'Firefox input fixture uses headless Sway and image drops'
    root = Path(tempfile.mkdtemp(prefix='pantry-hl-' if args.hyprland else 'pantry-native-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = dict(os.environ)
    parent = Path(env.get('XDG_RUNTIME_DIR', '/tmp')) / env.get('WAYLAND_DISPLAY', 'unused')
    for name in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'HYPRLAND_INSTANCE_SIGNATURE', 'SWAYSOCK', 'DBUS_SESSION_BUS_ADDRESS'):
        env.pop(name, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_CONFIG_HOME=str(root/'config'),
               XDG_CACHE_HOME=str(root/'cache'), XDG_DATA_HOME=str(root/'data'),
               XDG_STATE_HOME=str(root/'state'), LIBGL_ALWAYS_SOFTWARE='1')
    temporary = root/'transfers'
    temporary.mkdir(mode=0o700)
    env['TMPDIR']=str(temporary)
    if args.firefox:
        env.update(MOZ_ENABLE_WAYLAND='1', GDK_BACKEND='wayland', GTK_USE_PORTAL='0')
    if args.hyprland:
        env.update(WAYLAND_DISPLAY=str(parent), HYPRLAND_NO_SD_VARS='1',
                   HYPRLAND_NO_SD_NOTIFY='1', AQ_DRM_DEVICES='/dev/null')
        config = root/'hyprland.lua'
        config.write_text('hl.monitor({output="",mode="preferred",position="auto",scale=1})\n'
                          'hl.config({animations={enabled=false},xwayland={enabled=false}})\n')
    else:
        env.update(WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman')
        config = root/'sway.conf'
        config.write_text('output HEADLESS-1 resolution 1920x1000\nseat seat0 fallback true\n'
                          'xwayland disable\ndefault_border pixel 0\ndefault_floating_border pixel 0\n'
                          'focus_follows_mouse no\n'
                          'for_window [app_id="firefox"] floating enable, resize set 700 520, move position 780 320\n')
    events = queue.Queue()
    ready = threading.Event()
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass
        def do_GET(self):
            if self.path == '/ready':
                ready.set(); self.send_response(204); self.end_headers(); return
            page=PAGE.replace(b'__FILE_INPUT__', b'true' if args.firefox else b'false')
            self.send_response(200)
            self.send_header('Content-Type', 'text/html; charset=utf-8')
            self.send_header('Content-Length', str(len(page)))
            self.end_headers(); self.wfile.write(page)
        def do_POST(self):
            size = int(self.headers.get('Content-Length', '0'))
            if self.path not in ('/result', '/trace') or not 0 < size < 16384:
                self.send_error(400); return
            data=json.loads(self.rfile.read(size))
            if self.path == '/result':
                events.put(data)
            else:
                with (root/'browser-events.jsonl').open('a') as f:
                    f.write(json.dumps(data)+'\n')
            self.send_response(204); self.end_headers()
    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True); thread.start()
    processes, streams, passed, received = [], [], [], []
    binary = str(args.binary.resolve())
    def start(command, name, **kwargs):
        stream = (root/(name+'.log')).open('wb'); streams.append(stream)
        process = subprocess.Popen(command, env=env, cwd=root, stdout=stream, stderr=stream, **kwargs)
        processes.append(process); return process
    def run(command, **kwargs):
        result = subprocess.run(command, env=env, capture_output=True, timeout=20, **kwargs)
        assert result.returncode == 0, (command, result.stdout, result.stderr)
        return result.stdout
    def control(*flags):
        return run([binary, '--shelf', 'images', *flags])
    def log():
        return (root/'pantry.log').read_text()
    def clients():
        if args.hyprland:
            return json.loads(run(['hyprctl', '-j', 'clients']))
        def visit(node):
            found = []
            if node.get('pid'):
                r=node['rect']
                found.append({'pid':node['pid'],'title':node.get('name'),
                              'at':[r['x'],r['y']],'size':[r['width'],r['height']],
                              'xwayland':bool(node.get('window'))})
            return found + [w for n in node.get('nodes', [])+node.get('floating_nodes', []) for w in visit(n)]
        return visit(json.loads(run(['swaymsg','-r','-t','get_tree'])))
    def focus(pid):
        if args.hyprland:
            run(['hyprctl','dispatch',f'hl.dsp.focus({{window="pid:{pid}"}})'])
        else:
            run(['swaymsg',f'[pid={pid}] focus'])
        time.sleep(.12)
    def place(pid, x, y, size=None):
        if args.hyprland:
            run(['hyprctl','dispatch',f'hl.dsp.window.float({{window="pid:{pid}",action="enable"}})'])
            if size:
                w,h=size
                run(['hyprctl','dispatch',f'hl.dsp.window.resize({{window="pid:{pid}",x={w},y={h},relative=false}})'])
            run(['hyprctl','dispatch',f'hl.dsp.window.move({{window="pid:{pid}",x={x},y={y},relative=false}})'])
        else:
            commands=['floating enable']
            if size: commands.append(f'resize set width {size[0]} px height {size[1]} px')
            commands.append(f'move position {x} {y}')
            for command in commands:
                run(['swaymsg',f'[pid={pid}] {command}'])
    def check(message):
        passed.append(message); print('PASS:',message,flush=True)
    def event():
        result=events.get(timeout=12); received.append(result)
        (root/'received.json').write_text(json.dumps(received,indent=2))
        assert 'error' not in result, result
        return result
    def image_result(result, content, name, size):
        assert result['files']==[{'name':name,'type':'image/png','size':len(content),
                                 'sha256':hashlib.sha256(content).hexdigest(),
                                 'width':size[0],'height':size[1]}], result
        assert 'Files' in result['types'], result
    try:
        compositor=start(['Hyprland','--config',str(config)] if args.hyprland else ['sway','--unsupported-gpu','-c',str(config)],'compositor')
        wait_for(lambda:list(root.glob('wayland-*.lock')) and (list((root/'hypr').glob('*/.socket.sock')) if args.hyprland else list(root.glob('sway-ipc.*.sock'))),'Private compositor startup')
        env['WAYLAND_DISPLAY']=next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        if args.hyprland:
            env['HYPRLAND_INSTANCE_SIGNATURE']=next((root/'hypr').glob('*/.socket.sock')).parent.name
            assert not run(['hyprctl','configerrors']).strip()
            (root/'compositor-version.json').write_bytes(run(['hyprctl','-j','version']))
            devices=json.loads(run(['hyprctl','-j','devices']))
            for d in devices['mice']+devices['keyboards']:
                assert run(['hyprctl','eval','hl.device({name='+json.dumps(d['name'])+',enabled=false})']).strip()==b'ok'
        else:
            env['SWAYSOCK']=str(next(root.glob('sway-ipc.*.sock')))
            (root/'compositor-version.txt').write_bytes(run(['sway','--version']))
        if args.hyprland:
            output=json.loads(run(['hyprctl','-j','monitors']))[0]
            extent=f"{output['width']} {output['height']}"
        else:
            extent='1920 1000'
        start(['wtype','-s','600000'],'keyboard')
        driver=subprocess.Popen([str(args.driver.resolve())],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        processes.append(driver)
        def reply():
            assert select.select([driver.stdout],[],[],10)[0]
            return driver.stdout.readline().strip()
        assert reply()=='ready'
        def pointer(command):
            driver.stdin.write(command+'\n'); driver.stdin.flush()
            assert reply()=='ok'; time.sleep(.08)
        url='http://127.0.0.1:'+str(server.server_port)
        if args.firefox:
            profile=root/'firefox-profile'; profile.mkdir()
            (profile/'user.js').write_text('''user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("toolkit.telemetry.enabled", false);
user_pref("extensions.enabledScopes", 1);
user_pref("extensions.autoDisableScopes", 15);
user_pref("browser.tabs.inTitlebar", 1);
''')
            (root/'firefox-version.txt').write_bytes(run([args.firefox,'--version']))
            browser=start([args.firefox,'--no-remote','--profile',str(profile),'--new-window',url],'firefox')
        else:
            (root/'chromium-version.txt').write_bytes(run([args.chromium,'--version']))
            browser=start([args.chromium,'--user-data-dir='+str(root/'profile'), '--ozone-platform=wayland',
                       '--no-first-run','--no-default-browser-check','--disable-background-networking',
                       '--disable-component-update','--disable-sync','--disable-extensions',
                       '--password-store=basic','--disable-gpu',
                       '--app='+url],'chromium')
        wait_for(lambda:any('Pantry image receiver' in (w['title'] or '') for w in clients()),'Browser receiver maps',30)
        assert ready.wait(timeout=10),'Receiver script did not initialize'
        receiver=next(w for w in clients() if 'Pantry image receiver' in (w['title'] or ''))
        assert not receiver['xwayland'],receiver
        # Fit even the smaller parent output used by nested Hyprland.
        place(receiver['pid'],780 if not args.hyprland else 360,320,(700,520))
        text='Native text before PNG\r\n  exact текст\t'
        env['WAYLAND_DEBUG']='1'
        app=start([binary,'--daemon','--managed-shelf','images'],'pantry')
        env.pop('WAYLAND_DEBUG')
        wait_for(lambda:'images' in run([binary,'list-shelves']).decode(),'Private daemon ready')
        control('show')
        control('add','text',text)
        wait_for(lambda:log().count('Added ')==1 and any(w['pid']==app.pid for w in clients()),'Source pantry ready')
        if args.hyprland:
            wait_for(lambda:'Hyprland shelf is floating and always on top' in log(),'Native window integration')
        time.sleep(.5)
        for _ in range(4):
            place(app.pid,20,20,(640,400)); time.sleep(.35)
            if next(w for w in clients() if w['pid']==app.pid)['size'][0] <= 650:
                break
        wait_for(lambda: next(w for w in clients() if w['pid']==app.pid)['size'][0] <= 650,
                 'Source shelf resized clear of the receiver')
        assert not next(w for w in clients() if w['pid']==app.pid)['xwayland']
        def begin(index):
            focus(app.pid)
            source=next(w for w in clients() if w['pid']==app.pid)
            x=round(source['at'][0]+18+64+144*index); y=source['at'][1]+40+18+64
            pointer(f'move {x} {y} {extent}'); pointer('press')
            pointer(f'move {x+35} {y} {extent}'); time.sleep(.15)
        def drop(index):
            begin(index)
            target=next(w for w in clients() if w['pid']==receiver['pid'])
            x=target['at'][0]+target['size'][0]//2; y=target['at'][1]+target['size'][1]//2
            pointer(f'move {x} {y} {extent}'); time.sleep(.3)
            pointer(f'move {x+5} {y+5} {extent}'); time.sleep(.8)
            pointer(f'move {x+10} {y+10} {extent}'); time.sleep(.8); pointer('release')
        def copy_png(expected):
            focus(app.pid)
            run(['wtype','-M','ctrl','-k','c','-m','ctrl'])
            time.sleep(.15)
            assert run(['wl-paste','-n','-t','image/png'])==expected
            assert run(['wl-paste','--list-types']).decode().splitlines()==['image/png']
        def paste_png(content):
            before=log().count('Added ')
            publisher=start(['wl-copy','--foreground','-t','image/png'],
                            f'clipboard-{before}',stdin=subprocess.PIPE)
            publisher.stdin.write(content); publisher.stdin.close()
            time.sleep(.2)
            focus(app.pid)
            run(['wtype','-M','ctrl','-k','v','-m','ctrl'])
            wait_for(lambda:log().count('Added ')==before+1,'PNG pasted as one jar')
            time.sleep(.65)
            copy_png(content)
        if not args.firefox:
            drop(0)
            result=event(); assert result['text']==text and result['files']==[],result
            check('ordinary text reaches Chromium as exact text with native Wayland on both ends')
        if args.link_only:
            link='https://example.org/a?q=1#fragment'
            control('add','text',link)
            wait_for(lambda:log().count('Added ')==2,'URL saved as second jar')
            time.sleep(.65); drop(1)
            result=event()
            (root/'link-result.json').write_text(json.dumps(result,indent=2)+'\n')
            assert result['text']==link and result['files']==[],result
            assert 'Files' not in result['types'] and 'text/plain' in result['types'],result
            assert '.offer("text/uri-list")' not in log(), 'Pantry offered a URI instead of plain text'
            check('link drag offers only native text and reaches Chromium without a file')
            focus(app.pid)
            run(['wtype','-k','End'])
            run(['wtype','-M','ctrl','-k','c','-m','ctrl'])
            wait_for(lambda: run(['wl-paste','-n','-t','text/plain;charset=utf-8'])==link.encode(),
                     'URL clipboard copy is exact text')
            clipboard_types=run(['wl-paste','--list-types']).decode().splitlines()
            assert 'text/uri-list' not in clipboard_types,clipboard_types
            assert 'text/plain;charset=utf-8' in clipboard_types,clipboard_types
            check('link clipboard copy offers exact text with no URI list')
            run([binary,'--stop-daemon']); assert app.wait(timeout=5)==0
            return
        small=png(13,7); path=root/'original image.png'; path.write_bytes(small)
        control('add','files',str(path)); wait_for(lambda:log().count('Added ')==2,'Image-file reference imported')
        time.sleep(.65); drop(1)
        image_result(event(),small,path.name,(13,7))
        assert path.read_bytes()==small
        check('original image-file references reach the browser File API without changing their source')
        paste_png(small)
        check('pasted image clipboard keeps exactly its original PNG bytes and MIME type')
        drop(2)
        if args.expect_no_image_file:
            time.sleep(1)
            while not events.empty():
                assert event()['files']==[]
            check('old binary cannot deliver a pasted image as a browser File')
        else:
            image_result(event(),small,'pantry-image.png',(13,7))
            assert 'application/octet-stream;name=' in log()
            check('pasted PNG becomes one named image/png File with exact bytes and decodable dimensions')
            width,height=map(int,extent.split())
            begin(2); pointer(f'move {width-10} {height-10} {extent}'); pointer('release')
            time.sleep(.3); drop(2)
            image_result(event(),small,'pantry-image.png',(13,7))
            check('cancelled image drags leave subsequent image attachments usable')
            large=png(1536,1536); assert len(large)>8*1024*1024
            paste_png(large); drop(3)
            image_result(event(),large,'pantry-image.png',(1536,1536))
            copy_png(large)
            check('PNG above the text-transfer limit arrives intact and clipboard data remains unchanged')
        assert log().count('Added ')==(3 if args.expect_no_image_file else 4)
        assert path.read_bytes()==small
        run(['grim',str(root/'receiver.png')])
        run([binary,'--stop-daemon']); assert app.wait(timeout=5)==0
        assert not list(temporary.glob('ing.ovenl.pantry.file_drag-*')), 'PNG drag staging survived daemon shutdown'
        check('image drags do not duplicate shelf items or modify original files, and shutdown is clean')
        (root/'results.json').write_text(json.dumps({'passed':passed,'expected_missing_format':args.expect_no_image_file},indent=2)+'\n')
    finally:
        if processes and processes[0].poll() is None:
            try:
                subprocess.run(['grim',str(root/'final.png')],env=env,capture_output=True,timeout=5)
            except (OSError,subprocess.TimeoutExpired):
                pass
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=4)
                except subprocess.TimeoutExpired: process.kill(); process.wait()
        server.shutdown(); server.server_close(); thread.join(timeout=2)
        for stream in streams:stream.close()


if __name__=='__main__':
    main()
