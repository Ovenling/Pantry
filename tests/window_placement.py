#!/usr/bin/env python3
"""Remembered placement in a private nested Hyprland with two virtual outputs.

All outputs, input, clipboard, data and IPC are private. The IPC proxy also
checks addressed commands and simulates a compositor that stops replying.
"""
import argparse
import json
import os
from pathlib import Path
import re
import select
import socket
import subprocess
import tempfile
import threading
import time

from native_smoke import wait_for


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--driver', required=True, type=Path)
    parser.add_argument('--hyprland', default='Hyprland')
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    # Hyprland includes its long build signature in Unix socket paths (108-byte limit).
    root = Path(tempfile.mkdtemp(prefix='pantry-hl-', dir='/tmp'))
    print('Artifacts:', root, flush=True)
    env = dict(os.environ)
    parent_env = dict(env)
    parent = Path(env['XDG_RUNTIME_DIR']) / env['WAYLAND_DISPLAY']
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK', 'HYPRLAND_INSTANCE_SIGNATURE', 'DBUS_SESSION_BUS_ADDRESS'):
        env.pop(key, None)
    env.update(WAYLAND_DISPLAY=str(parent), XDG_RUNTIME_DIR=str(root), XDG_CONFIG_HOME=str(root/'config'), XDG_CACHE_HOME=str(root/'cache'),
               XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"), DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/bus',
               HYPRLAND_NO_SD_VARS='1', HYPRLAND_NO_SD_NOTIFY='1', AQ_DRM_DEVICES='/dev/null')
    env.pop('LIBGL_ALWAYS_SOFTWARE', None)
    processes, streams, checks, requests = [], [], [], []
    initial_properties = {}
    deferred_moves = []
    proxy_socket = None
    stopping, stalled, capture_before_move, defer_moves = (threading.Event() for _ in range(4))

    def start(command, label, launch_env=None, **kwargs):
        stream = (root/(label+'.log')).open('wb'); streams.append(stream)
        p = subprocess.Popen(command, env=launch_env or env, cwd=root, stdout=stream, stderr=stream, **kwargs)
        processes.append(p)
        return p

    def run(command, **kwargs):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=15, **kwargs).stdout

    def ctl(*args): return run(['hyprctl', *args])
    def dispatch(expression):
        result = ctl('dispatch', expression).strip()
        assert result == b'ok', (expression, result)

    def monitors(): return json.loads(ctl('-j', 'monitors'))
    def window(p): return next((w for w in json.loads(ctl('-j', 'clients')) if w['pid'] == p.pid), None)
    def control(name, *args): return run([binary, '--shelf', name, *args])
    def log(label): return (root/(label+'.log')).read_text(errors='replace')
    def saved(name):
        path = root/'state/ing.ovenl.pantry'/name/'window.json'
        return json.loads(path.read_text()) if path.exists() else None
    def items(name):
        path = root/'data/ing.ovenl.pantry'/name/'manifest.json'
        return json.loads(path.read_text())['items'] if path.exists() else []
    def center(w): return [w['at'][i]+w['size'][i]/2 for i in (0,1)]
    def pixels_below_startup_banner(path):
        magic, size, depth, pixels = path.read_bytes().split(b'\n',3)
        assert magic==b'P6' and depth==b'255'
        width, height = map(int,size.split())
        assert height>100 and len(pixels)==width*height*3
        # The nested Hyprland startup warning has its own animated progress bar.
        return width,height,pixels[width*100*3:]
    def near(a,b): return max(abs(x-y) for x,y in zip(a,b)) <= 1
    def capture(name,p):
        w=window(p); m=next(m for m in monitors() if m['id']==w['monitor'])
        return {'version':1,'monitor':m['name'],'center':[center(w)[0]-m['x'],center(w)[1]-m['y']]}
    def expect_saved(name,p):
        expected=capture(name,p)
        wait_for(lambda: saved(name) and saved(name)['monitor']==expected['monitor'] and near(saved(name)['center'],expected['center']), 'Saved latest position')
        return expected
    def ready(p,label):
        wait_for(lambda: window(p) is not None, 'Window map')
        wait_for(lambda: (w:=window(p)) and w['floating'] and w['pinned'] and not w['xwayland'], 'Own-window integration')
        time.sleep(.8)
    def launch(name,label,*args):
        app_env=dict(env, HYPRLAND_INSTANCE_SIGNATURE='placement-proxy')
        return start([binary,'--shelf',name,*args],label,launch_env=app_env)
    def move(p,x,y,monitor=None):
        if monitor is not None: dispatch(f'hl.dsp.window.move({{window="pid:{p.pid}",monitor="{monitor}",follow=false}})')
        dispatch(f'hl.dsp.window.move({{window="pid:{p.pid}",x={x},y={y},relative=false}})')
        wait_for(lambda: near(window(p)['at'],[x,y]), 'Requested window move')
    def hide(name,p):
        control(name,'hide'); wait_for(lambda: window(p) is None, 'Hide releases window')
    def show(name,p,label):
        count=log(label).count('Window position restored.')
        control(name,'show'); ready(p,label)
        wait_for(lambda: log(label).count('Window position restored.') > count, 'Restore completion')
    def quit_app(name,p):
        control(name,'quit'); assert p.wait(timeout=5)==0
    def point(command):
        driver.stdin.write(command+'\n'); driver.stdin.flush()
        assert select.select([driver.stdout],[],[],5)[0], 'Virtual pointer response'
        assert driver.stdout.readline().strip()=='ok'
        time.sleep(.1)
    def check(message):
        checks.append(message); print('PASS:',message,flush=True)
    def render_test_outputs():
        if not parent_env.get('HYPRLAND_INSTANCE_SIGNATURE'): return
        def parent_ctl(*args):
            return subprocess.check_output(['hyprctl',*args],env=parent_env,timeout=5)
        def own_outputs():
            return [w for w in json.loads(parent_ctl('-j','clients')) if w['pid']==compositor.pid and w['mapped'] and re.fullmatch(r'0x[0-9a-fA-F]{1,16}',w['address'])]
        wait_for(lambda:len(own_outputs())>=len(monitors()),'Mapped test compositor outputs')
        outputs=own_outputs()
        # Only our temporary compositor windows receive this property. Otherwise
        # the parent can stop frame callbacks on another workspace, stalling the
        # nested compositor and making app lifecycle tests depend on desktop focus.
        for output in outputs:
            assert parent_ctl('dispatch',f'hl.dsp.window.set_prop({{window="address:{output["address"]}",prop="render_unfocused",value="1"}})').strip()==b'ok'
        (root/'parent-test-windows.json').write_text(json.dumps([{k:w[k] for k in ('pid','address','class')} for w in outputs],indent=2))

    try:
        config=root/'hyprland.lua'
        config.write_text('hl.monitor({output="",mode="preferred",position="auto",scale=0.5})\n'
                          'hl.config({animations={enabled=false},xwayland={enabled=false},debug={disable_scale_checks=true},decoration={blur={enabled=false},shadow={enabled=false}}})\n'
                          'hl.window_rule({name="pantry-float-on-map",match={class=[[^ing\\.ovenl\\.Pantry$]]},float=true,no_initial_focus=true,decorate=false,border_size=0,no_shadow=true,no_blur=true,no_anim=true,rounding=0,opacity="0 override 0 override 0 override"})\n'
                          'hl.window_rule({name="pantry-reveal-after-placement",match={class=[[^ing\\.ovenl\\.Pantry$]],tag="pantry-placed"},opacity="1 override 1 override 1 override"})\n')
        compositor=start([args.hyprland,'--config',str(config)],'hyprland')
        wait_for(lambda:list((root/'hypr').glob('*/.socket.sock')) and list(root.glob('wayland-*.lock')),'Private Hyprland')
        actual=next((root/'hypr').glob('*/.socket.sock'))
        env['HYPRLAND_INSTANCE_SIGNATURE']=actual.parent.name
        env['WAYLAND_DISPLAY']=next(p.name[:-5] for p in root.glob('wayland-*.lock'))
        assert not ctl('configerrors').strip()
        (root/'version.json').write_bytes(ctl('-j','version'))
        render_test_outputs()
        primary=monitors()[0]['name']
        assert ctl('output','create','wayland','PANTRY-2').strip()==b'ok'
        wait_for(lambda:len(monitors())==2,'Two private outputs')
        render_test_outputs()
        time.sleep(.7)
        # Parent window managers choose nested output pixel sizes. Use logical
        # coordinates at 0.5 scale to give both fixtures sufficient shelf space.
        offset=round(next(m for m in monitors() if m['name']==primary)['width']/.5)
        for name,position in ((primary,'0x0'),('PANTRY-2',f'{offset}x0')):
            assert ctl('eval',f'hl.monitor({{output={json.dumps(name)},mode="preferred",position={json.dumps(position)},scale=0.5}})').strip()==b'ok'
        wait_for(lambda: all(any(m['name']==name and m['x']==x and m['scale']==.5 for m in monitors()) for name,x in ((primary,0),('PANTRY-2',offset))), 'Configured output positions')
        m0=next(m for m in monitors() if m['name']==primary)
        m1=next(m for m in monitors() if m['name']=='PANTRY-2')
        (root/'initial-monitors.json').write_text(json.dumps(monitors(),indent=2))
        extent=[offset+round(m1['width']/.5),round(max(m0['height'],m1['height'])/.5)]
        # Disable only devices inside this nested session before creating virtual
        # test input. No pointer, clipboard or dispatcher targets the parent desktop.
        devices=json.loads(ctl('-j','devices'))
        for device in devices['mice']+devices['keyboards']:
            assert ctl('eval','hl.device({name='+json.dumps(device['name'])+',enabled=false})').strip()==b'ok'
        start(['wtype','-s','600000'],'keyboard')
        driver_log=(root/'input-driver.log').open('wb'); streams.append(driver_log)
        driver=subprocess.Popen([str(args.driver.resolve())],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=driver_log,text=True)
        processes.append(driver)
        assert select.select([driver.stdout],[],[],5)[0] and driver.stdout.readline().strip()=='ready'

        proxy_dir=root/'hypr/placement-proxy'; proxy_dir.mkdir(mode=0o700)
        proxy_socket=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); proxy_socket.bind(str(proxy_dir/'.socket.sock'))
        proxy_socket.listen(8); proxy_socket.settimeout(.2)
        def deliver_deferred_moves():
            time.sleep(1.2)
            defer_moves.clear()
            for command in deferred_moves:
                with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as upstream:
                    upstream.settimeout(2); upstream.connect(str(actual)); upstream.sendall(command)
                    assert upstream.recv(256).strip()==b'ok'
        def forward(peer):
            with peer:
                try:
                    command=peer.recv(8192); requests.append(command.decode())
                    if stalled.is_set() and command==b'j/clients':
                        stopping.wait(3); return
                    if command.startswith(b'/dispatch hl.dsp.window.set_prop') and not initial_properties:
                        match=re.search(rb'window="(address:0x[0-9a-fA-F]+)"',command)
                        assert match, command
                        selector=match.group(1).decode()
                        for prop in ('decorate','border_size','no_shadow'):
                            initial_properties[prop]=ctl('getprop',selector,prop).decode().strip()
                    if capture_before_move.is_set() and command.startswith(b'/dispatch hl.dsp.window.move'):
                        run(['grim','-t','ppm','-o',primary,str(root/'before-restore.ppm')])
                        capture_before_move.clear()
                    if defer_moves.is_set() and command.startswith(b'/dispatch hl.dsp.window.move'):
                        deferred_moves.append(command)
                        peer.sendall(b'ok')
                        if len(deferred_moves)==1:
                            threading.Thread(target=deliver_deferred_moves,daemon=True).start()
                        return
                    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as upstream:
                        upstream.settimeout(2); upstream.connect(str(actual)); upstream.sendall(command)
                        while data:=upstream.recv(65536): peer.sendall(data)
                except OSError: pass
        def proxy():
            while not stopping.is_set():
                try:
                    peer,_=proxy_socket.accept()
                    threading.Thread(target=forward,args=(peer,),daemon=True).start()
                except TimeoutError: pass
                except OSError: break
        threading.Thread(target=proxy,daemon=True).start()

        a=launch('main','main',*sum((['--text',f'Jar {i}'] for i in range(6)),[]))
        ready(a,'main'); wait_for(lambda:len(items('main'))==6 and window(a)['size']==[640,400],'Saved items and default window size')
        assert initial_properties=={'decorate':'false','border_size':'0','no_shadow':'true'},initial_properties
        check('On-map rule suppresses border and shadow before Pantry IPC sets window properties')
        assert json.loads(ctl('-j','activewindow')).get('pid')!=a.pid, 'Initial map focused Pantry'
        move(a,300,200,m0['id'])
        dispatch(f'hl.dsp.focus({{window="pid:{a.pid}"}})')
        before=window(a)
        point(f'move 430 222 {extent[0]} {extent[1]}'); point('press'); point(f'move 440 224 {extent[0]} {extent[1]}')
        time.sleep(.2); point(f'move 570 270 {extent[0]} {extent[1]}'); point('release')
        expected=window(a)
        assert not near(before['at'],expected['at']), 'Header drag did not move the window'
        wanted=capture('main',a)
        hide('main',a)
        wait_for(lambda:saved('main') and near(saved('main')['center'],wanted['center']),'Capture at immediate hide')
        run(['grim','-t','ppm','-o',primary,str(root/'hidden-baseline.ppm')])
        capture_before_move.set()
        show('main',a,'main')
        assert not capture_before_move.is_set(), 'No screenshot was captured before placement'
        assert pixels_below_startup_banner(root/'before-restore.ppm')==pixels_below_startup_banner(root/'hidden-baseline.ppm'), 'Temporary map rendered visible pixels'
        check('Temporary map renders no visible pixels before placement')
        wait_for(lambda:window(a)['size']==expected['size'],'Restored shelf height')
        assert near(window(a)['at'],expected['at']) and window(a)['size']==expected['size'], (window(a),expected)
        check('Header drag followed by immediate hide/show restores shelf position')

        before_ids=[i['id'] for i in items('main')]
        move(a,650,300); wanted=expect_saved('main',a)
        quit_app('main',a)
        a=launch('main','main-restarted','background')
        wait_for(lambda:'Restored 6' in log('main-restarted'),'Restored saved jars')
        assert window(a) is None and saved('main')==wanted
        show('main',a,'main-restarted')
        wait_for(lambda:window(a)['size']==[640,400],'Restarted shelf height')
        assert near(window(a)['at'],[650,300]) and [i['id'] for i in items('main')]==before_ids, (window(a),wanted)
        check('Position and jar order survive a clean restart; background startup stays hidden')

        quit_app('main',a)
        path=root/'state/ing.ovenl.pantry/main/window.json'
        path.write_text(json.dumps({'version':1,'monitor':primary,'center':[9999,9999]}))
        a=launch('main','main-restarted','show'); ready(a,'main-restarted')
        wait_for(lambda:window(a)['size']==[640,400],'Off-screen restored shelf height')
        time.sleep(.8)
        w=window(a); m=next(m for m in monitors() if m['id']==w['monitor'])
        assert all(w['at'][i]>=m[key] and w['at'][i]+w['size'][i]<=m[key]+round(m[dimension]/m['scale'])+1 for i,key,dimension in ((0,'x','width'),(1,'y','height'))), (w,m)
        check('Off-screen recovery keeps the shelf within the monitor bounds')
        move(a,650,300)

        b=launch('work','work','background','--text','Independent pantry')
        wait_for(lambda:len(items('work'))==1,'Hidden work pantry loaded')
        control('work','show'); ready(b,'work')
        move(b,offset+400,300,m1['id']); work_position=expect_saved('work',b)
        main_position=expect_saved('main',a)
        hide('main',a); hide('work',b)
        time.sleep(.7); count=len(requests); time.sleep(.8)
        assert len(requests)==count, 'Hidden windows keep polling the compositor'
        point(f'move 200 200 {extent[0]} {extent[1]}')
        run(['grim','-t','ppm','-o',primary,str(root/'cross-monitor-baseline.ppm')])
        run(['grim','-t','ppm','-o','PANTRY-2',str(root/'target-baseline.ppm')])
        capture_before_move.set()
        defer_moves.set()
        cursor_before=json.loads(ctl('-j','cursorpos'))
        focus_before=json.loads(ctl('-j','activewindow')).get('address')
        restored_count=log('work').count('Window position restored.')
        control('work','show')
        wait_for(lambda:len(deferred_moves)>0,'Deferred restore command')
        time.sleep(.25)
        assert window(b)['monitor']==m0['id'], 'Deferred move already reached the saved monitor'
        assert log('work').count('Window position restored.')==restored_count, 'Placement was marked ready before the compositor moved it'
        run(['grim','-t','ppm','-o',primary,str(root/'while-move-pending.ppm')])
        assert pixels_below_startup_banner(root/'while-move-pending.ppm')==pixels_below_startup_banner(root/'cross-monitor-baseline.ppm'), 'Pantry appeared before the compositor completed its move'
        check('An early move acknowledgement keeps Pantry hidden until Hyprland reports the saved geometry')
        ready(b,'work')
        wait_for(lambda:log('work').count('Window position restored.')>restored_count,'Delayed restore completion')
        assert not capture_before_move.is_set(), 'Cross-monitor move was not captured'
        assert pixels_below_startup_banner(root/'before-restore.ppm')==pixels_below_startup_banner(root/'cross-monitor-baseline.ppm'), 'Cross-monitor temporary map rendered visible pixels'
        check('Cross-monitor temporary map renders no visible pixels before placement')
        assert 'pantry-placed' in window(b)['tags'], 'Pantry did not release the compositor opacity gate'
        run(['grim','-t','ppm','-o','PANTRY-2',str(root/'work-restored.ppm')])
        assert pixels_below_startup_banner(root/'work-restored.ppm')!=pixels_below_startup_banner(root/'target-baseline.ppm'), 'Restored Pantry remained compositor-transparent'
        check('Compositor opacity gate releases only after Hyprland reports the restored geometry')
        show('main',a,'main-restarted')
        assert capture('main',a)==main_position and capture('work',b)==work_position
        check('Named pantries retain independent monitor positions and stop IPC polling while hidden')
        assert json.loads(ctl('-j','cursorpos'))==cursor_before, 'Restoration moved the cursor'
        assert json.loads(ctl('-j','activewindow')).get('address')==focus_before, 'Restoration changed focus'
        check('Cross-monitor restoration leaves focus and cursor in place')
        dispatch(f'hl.dsp.focus({{window="pid:{b.pid}"}})')
        before=log('work').count('Clipboard offer published')
        run(['wtype','-M','ctrl','-k','c','-m','ctrl'])
        wait_for(lambda:log('work').count('Clipboard offer published')>before,'Keyboard copy after restoration')
        assert run(['wl-paste','--no-newline'])==b'Independent pantry'
        check('Keyboard copy works after explicitly focusing the restored pantry')

        hide('work',b)
        left=-round(m1['width']/.5)
        assert ctl('eval',f'hl.monitor({{output="PANTRY-2",mode="preferred",position="{left}x0",scale=0.5}})').strip()==b'ok'
        wait_for(lambda:next(m for m in monitors() if m['name']=='PANTRY-2')['x']==left,'Moved monitor')
        show('work',b,'work')
        assert near(window(b)['at'],[left+400,300]),window(b)
        check('A monitor moved to negative desktop coordinates retains its relative shelf position')

        hide('work',b)
        mon=next(m for m in monitors() if m['name']=='PANTRY-2')
        # A nested output has no advertised preferred mode. Supply its actual
        # pixel mode so Hyprland applies the new scale as well as the position.
        assert ctl('eval',f'hl.monitor({{output="PANTRY-2",mode="{mon["width"]}x{mon["height"]}@60",position="{left}x0",scale=1.5}})').strip()==b'ok'
        wait_for(lambda:next(m for m in monitors() if m['name']=='PANTRY-2')['scale']==1.5,'Changed monitor scale')
        show('work',b,'work')
        mon=next(m for m in monitors() if m['name']=='PANTRY-2'); w=window(b)
        assert w['at'][0]>=mon['x'] and w['at'][0]+w['size'][0]<=mon['x']+round(mon['width']/mon['scale'])+1,w
        check('Fractional monitor scaling clamps the restored shelf into the available logical area')

        hide('work',b)
        assert ctl('output','remove','PANTRY-2').strip()==b'ok'
        wait_for(lambda:len(monitors())==1,'Removed secondary output')
        show('work',b,'work')
        assert window(b)['monitor']==m0['id'] and window(b)['at'][0]>=0
        check('An unplugged saved monitor falls back to an available screen')

        stable=expect_saved('main',a)
        quit_app('main',a)
        a=launch('main','crash','show'); ready(a,'crash')
        move(a,200,180); stable=expect_saved('main',a)
        a.kill(); a.wait(timeout=5)
        a=launch('main','after-crash','show'); ready(a,'after-crash')
        wait_for(lambda:'Window position restored.' in log('after-crash'),'Crash position restore')
        assert near(window(a)['at'],[200,180]) and len(items('main'))==6
        check('A settled position is saved before hiding and survives a forced process exit')

        quit_app('work',b)
        (root/'state/ing.ovenl.pantry/work/window.json').write_text('{invalid fixture')
        b=launch('work','invalid-placement','show'); ready(b,'invalid-placement')
        assert 'Saved window placement ignored' in log('invalid-placement') and len(items('work'))==1
        check('Invalid optional placement metadata does not prevent opening saved jars')

        stable=expect_saved('main',a)
        stalled.set(); began=time.monotonic(); hide('main',a)
        assert time.monotonic()-began<1.8, 'Compositor IPC stalled hiding'
        assert saved('main')==stable
        control('main','background','--text','Save while IPC is unavailable')
        wait_for(lambda:len(items('main'))==7,'Independent save worker')
        stalled.clear(); show('main',a,'after-crash')
        assert near(capture('main',a)['center'],stable['center'])
        check('Stalled compositor IPC cannot block hiding or jar saves and preserves the last placement')

        dispatches=[r for r in requests if r.startswith('/dispatch')]
        assert dispatches and all('window="address:0x' in r for r in dispatches),dispatches
        assert not any('hl.dsp.focus' in r for r in requests), 'Pantry requested focus during placement'
        (root/'ipc-requests.json').write_text(json.dumps(requests,indent=2))
        quit_app('main',a); quit_app('work',b)
        check('Integration addresses only validated Pantry windows and exits cleanly')
        (root/'report.json').write_text(json.dumps({'passed':checks},indent=2)+'\n')
        print(f'{len(checks)} checks passed',flush=True)
    except Exception:
        (root/'ipc-requests.json').write_text(json.dumps(requests,indent=2))
        states={}
        for p in processes:
            if p.poll() is not None: continue
            try:
                states[p.pid]=[(t.name,(t/'comm').read_text().strip(),(t/'wchan').read_text()) for t in Path(f'/proc/{p.pid}/task').iterdir()]
            except OSError: pass
        (root/'failure-threads.json').write_text(json.dumps(states,indent=2))
        if env.get('HYPRLAND_INSTANCE_SIGNATURE'):
            for query in ('monitors','clients','configerrors'):
                try: (root/('failure-'+query+'.json')).write_bytes(ctl('-j',query))
                except (OSError,subprocess.SubprocessError): pass
        raise
    finally:
        stopping.set()
        if proxy_socket: proxy_socket.close()
        for p in reversed(processes):
            if p.poll() is None:
                p.terminate()
                try:p.wait(timeout=5)
                except subprocess.TimeoutExpired:p.kill();p.wait()
        for stream in streams:stream.close()


if __name__=='__main__': main()
