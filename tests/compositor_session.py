"""Owned native Wayland sessions, shared by the Pantry desktop matrix."""
from contextlib import suppress
import json
import os
from pathlib import Path
import select
import shutil
import signal
import subprocess
import time

from PIL import Image

PROJECT = Path(__file__).resolve().parents[1]
WIDTH, HEIGHT = 1280, 900


def isolated_environment(source, root):
    env = dict(source)
    for key in tuple(env):
        if key.startswith(('DBUS_', 'WLR_', 'HYPRLAND_', 'SWAY', 'NIRI_', 'MANGO_',
                           'WAYFIRE_', '_WAYFIRE_', 'LABWC_', 'QT_')) or key in (
            'DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'XAUTHORITY',
            'XDG_SESSION_ID', 'XDG_SEAT', 'XDG_VTNR', 'XDG_ACTIVATION_TOKEN',
            'SESSION_MANAGER', 'NOTIFY_SOCKET', 'AT_SPI_BUS_ADDRESS', 'GBM_BACKEND',
            'DESKTOP_SESSION', 'GDK_BACKEND', 'GDK_SCALE', 'GDK_DPI_SCALE',
            'WAYLAND_DEBUG', 'PANTRY_RENDERER',
        ):
            env.pop(key, None)
    env.update(
        HOME=str(root), XDG_RUNTIME_DIR=str(root), XDG_CONFIG_HOME=str(root / 'config'),
        XDG_CONFIG_DIRS=str(root / 'system-config'), XDG_CACHE_HOME=str(root / 'cache'),
        XDG_DATA_HOME=str(root / 'data'), XDG_STATE_HOME=str(root / 'state'),
        XDG_SESSION_TYPE='wayland', XDG_CURRENT_DESKTOP='', GSETTINGS_BACKEND='memory',
        GTK_USE_PORTAL='0', GIO_USE_VFS='local', GIO_USE_VOLUME_MONITOR='unix',
        QT_QPA_PLATFORM='wayland', QT_FORCE_STDERR_LOGGING='1',
        LIBGL_ALWAYS_SOFTWARE='1', GALLIUM_DRIVER='llvmpipe', LP_NUM_THREADS='2',
        LIBSEAT_BACKEND='none', PANTRY_PRIVATE_COMPOSITOR_TEST='1',
    )
    if mesa := env.get('PANTRY_TEST_MESA'):
        env['__EGL_VENDOR_LIBRARY_FILENAMES'] = str(Path(mesa) / 'share/glvnd/egl_vendor.d/50_mesa.json')
        env['LIBGL_DRIVERS_PATH'] = str(Path(mesa) / 'lib/dri')
    return env


class Session:
    HELPER_REPLY_TIMEOUT = 10

    def __init__(self, root, report, driver):
        self.root, self.report, self.driver = root, report, driver
        self.env = isolated_environment(os.environ, root)
        self.processes, self.logs, self.critical = [], [], []
        self.name = None
        self.inputs = None
        for name in ('config', 'data', 'cache', 'state', 'system-config'):
            (root / name).mkdir(exist_ok=True)

    def launch(self, command, tag, **kwargs):
        log = (self.report / (tag + '.log')).open('wb')
        self.logs.append(log)
        process = subprocess.Popen(command, env=kwargs.pop('env', self.env),
                                   stdout=kwargs.pop('stdout', log), stderr=log,
                                   start_new_session=True, **kwargs)
        self.processes.append(process)
        return process

    @classmethod
    def line(cls, stream):
        # A readable pipe can contain only half a line. Keep the same deadline
        # through newline/EOF rather than blocking indefinitely in readline().
        deadline = time.monotonic() + cls.HELPER_REPLY_TIMEOUT
        line = bytearray()
        while True:
            remaining = deadline - time.monotonic()
            assert remaining > 0 and select.select([stream], [], [], remaining)[0], 'Native helper response timed out'
            byte = os.read(stream.fileno(), 1)
            assert byte, 'Native helper closed its response stream'
            if byte == b'\n':
                break
            line.extend(byte)
            assert len(line) <= 65536, 'Native helper response exceeds limit'
        result = line.decode().strip()
        assert result, 'Native helper returned an empty response'
        return result

    def run(self, command, **kwargs):
        return subprocess.run(command, env=kwargs.pop('env', self.env),
                              capture_output=True, timeout=15, **kwargs)

    def wait(self, predicate, message, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for process in self.critical:
                assert process.poll() is None, f'Private compositor exited ({process.returncode}): {message}'
            value = predicate()
            if value:
                return value
            time.sleep(.05)
        raise AssertionError(message)

    def start(self, name):
        self.name = name
        bus_config = self.root / 'session-bus.conf'
        bus_config.write_text(
            '<busconfig><type>session</type><listen>unix:path=' + str(self.root / 'session-bus') +
            '</listen><auth>EXTERNAL</auth><policy context="default">'
            '<allow send_destination="*"/><allow receive_sender="*"/>'
            '<allow own="*"/></policy></busconfig>')
        bus = self.launch(['dbus-daemon', '--config-file=' + str(bus_config), '--nofork', '--print-address=1'],
                          'session-bus', stdout=subprocess.PIPE, text=True)
        self.env['DBUS_SESSION_BUS_ADDRESS'] = self.line(bus.stdout)
        assert self.env['DBUS_SESSION_BUS_ADDRESS'].startswith('unix:path=' + str(self.root))
        # Unprovided system services fail privately rather than reaching the host.
        self.env['DBUS_SYSTEM_BUS_ADDRESS'] = self.env['DBUS_SESSION_BUS_ADDRESS']
        if name == 'gnome':
            self.start_gnome()
            return

        config = self.root / 'sway.conf'
        config.write_text(
            'xwayland disable\nseat seat0 fallback true\ndefault_border none\n'
            'focus_follows_mouse no\n'
            f'output HEADLESS-1 mode {WIDTH}x{HEIGHT} position 0 0 bg #285078 solid_color\n' +
            ('for_window [app_id=".*"] fullscreen enable\n' if name != 'sway' else ''))
        parent_env = self.env | dict(WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1',
                                     WLR_RENDERER='pixman', WLR_LIBINPUT_NO_DEVICES='1')
        parent = self.launch(['sway', '--unsupported-gpu', '--config', str(config)], 'sway', env=parent_env)
        self.critical.append(parent)
        self.wait(lambda: list(self.root.glob('wayland-*.lock')) and list(self.root.glob('sway-ipc.*.sock')),
                  'Private Sway socket missing')
        self.env['WAYLAND_DISPLAY'] = next(self.root.glob('wayland-*.lock')).name.removesuffix('.lock')
        self.env['SWAYSOCK'] = str(next(self.root.glob('sway-ipc.*.sock')))
        self.parent_env = self.env.copy()
        self.inputs = self.launch([str(self.driver)], 'input', env=self.parent_env,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert self.line(self.inputs.stdout) == 'ready'
        if name == 'sway':
            self.env['XDG_CURRENT_DESKTOP'] = 'sway'
            return

        # Never expose the outer Sway's IPC to Pantry in a nested desktop.
        self.env.pop('SWAYSOCK')
        if name == 'niri':
            self.env['XDG_CURRENT_DESKTOP'] = 'niri'
            config = self.root / 'niri.kdl'
            config.write_text('animations { off; }\nhotkey-overlay { skip-at-startup; }\n'
                              'output "winit" { scale 1; }\n')
            before = set(self.root.glob('wayland-*.lock'))
            process = self.launch(['niri', '--config', str(config)], 'niri')
            self.critical.append(process)
            display = self.wait(lambda: next(iter(set(self.root.glob('wayland-*.lock')) - before), None),
                                'Private Niri socket missing')
            self.env['WAYLAND_DISPLAY'] = display.name.removesuffix('.lock')
            self.env['NIRI_SOCKET'] = str(self.wait(lambda: next(self.root.glob('niri.*.sock'), None),
                                                  'Niri IPC socket missing'))
        elif name == 'plasma':
            self.env['XDG_CURRENT_DESKTOP'] = 'KDE'
            desktop = Path(self.env['PANTRY_TEST_PLASMA_DESKTOP'])
            self.env['XDG_DATA_DIRS'] = str(desktop / 'share') + ':' + self.env.get('XDG_DATA_DIRS', '')
            self.env['QML_IMPORT_PATH'] = str(desktop / 'lib/qt-6/qml')
            (self.root / 'config/kwinrc').write_text('[Compositing]\nAnimationSpeed=0\n')
            process = self.launch(['kwin_wayland', '--wayland-display', self.env['WAYLAND_DISPLAY'],
                                   '--socket', 'pantry-plasma', '--width', str(WIDTH), '--height', str(HEIGHT),
                                   '--no-lockscreen', '--no-global-shortcuts', '--no-kactivities'], 'kwin')
            self.critical.append(process)
            self.wait(lambda: (self.root / 'pantry-plasma').is_socket(), 'KWin socket missing')
            self.env['WAYLAND_DISPLAY'] = 'pantry-plasma'
            self.run(['wayland-info'], check=True)
            self.env.update(KDE_FULL_SESSION='true', KDE_SESSION_VERSION='6')
            self.critical.append(self.launch([self.env['PANTRY_TEST_KACTIVITYMANAGERD']], 'kactivitymanagerd'))
            self.critical.append(self.launch(['plasmashell', '--no-respawn'], 'plasmashell'))
        elif name in ('mangowc', 'labwc', 'wayfire'):
            self.env.update(WLR_BACKENDS='wayland', WLR_WL_OUTPUTS='1',
                            WLR_RENDERER_FORCE_SOFTWARE='1',
                            WLR_RENDERER='gles2' if name == 'mangowc' else 'pixman')
            before = set(self.root.glob('wayland-*.lock'))
            if name == 'labwc':
                self.env.update(XDG_CURRENT_DESKTOP='labwc', LABWC_UPDATE_ACTIVATION_ENV='0')
                config = self.root / 'config/labwc'
                config.mkdir(exist_ok=True)
                if not (config / 'rc.xml').exists():
                    (config / 'rc.xml').write_text('<labwc_config><core><decoration>client</decoration></core></labwc_config>\n')
                for script in ('autostart', 'shutdown', 'environment'):
                    (config / script).write_text('')
                command = ['labwc', '--config-dir', str(config)]
            elif name == 'wayfire':
                self.env['XDG_CURRENT_DESKTOP'] = 'Wayfire'
                self.env['WAYFIRE_SOCKET'] = self.env['_WAYFIRE_SOCKET'] = str(self.root / 'wayfire-ipc.sock')
                config = self.root / 'wayfire.ini'
                config.write_text('[core]\nplugins = place ipc ipc-rules wm-actions\nxwayland = false\n'
                                  'vwidth = 1\nvheight = 1\n[autostart]\nautostart_wf_shell = false\n')
                command = ['wayfire', '--config', str(config)]
            else:
                self.env['XDG_CURRENT_DESKTOP'] = 'mango'
                config = self.root / 'mango.conf'
                config.write_text('animations=0\nlayer_animations=0\nblur=0\nblur_layer=0\n'
                                  'shadows=0\nlayer_shadows=0\nborder_radius=0\nborderpx=0\n')
                command = ['mango', '-c', str(config)]
            process = self.launch(command, name)
            self.critical.append(process)
            display = self.wait(lambda: next(iter(set(self.root.glob('wayland-*.lock')) - before), None),
                                name + ' Wayland socket missing')
            self.env['WAYLAND_DISPLAY'] = display.name.removesuffix('.lock')
            if name == 'mangowc':
                self.env['MANGO_INSTANCE_SIGNATURE'] = str(self.wait(
                    lambda: next(self.root.glob('mango-*.sock'), None), 'Mango IPC socket missing'))
            self.run(['wayland-info'], check=True)
        else:
            raise ValueError(name)

    def gnome(self, source, check=True):
        result = self.run(['gjs', '-m', str(PROJECT / 'tests/compositor_control.js'), 'eval',
                           '(async()=>(' + source + '))()'])
        if check:
            assert result.returncode == 0, result.stderr.decode()
            return json.loads(result.stdout)
        return result.returncode == 0

    def start_gnome(self):
        self.env['XDG_CURRENT_DESKTOP'] = 'GNOME'
        extension = PROJECT / 'gnome/extension'
        if extension.exists():
            shutil.copytree(extension, self.root / 'data/gnome-shell/extensions/ing.ovenl.pantry')
        (self.root / 'background.ppm').write_bytes(b'P6\n1 1\n255\n' + bytes((40, 80, 120)))
        process = self.launch([
            'bwrap', '--die-with-parent', '--ro-bind', '/', '/', '--dev', '/dev', '--proc', '/proc',
            '--bind', str(self.root), str(self.root), 'gnome-shell', '--headless', '--wayland', '--no-x11',
            f'--virtual-monitor={WIDTH}x{HEIGHT}', '--wayland-display=pantry-gnome', '--unsafe-mode'], 'gnome-shell')
        self.critical.append(process)
        self.wait(lambda: (self.root / 'pantry-gnome').is_socket(), 'GNOME socket missing')
        self.env['WAYLAND_DISPLAY'] = 'pantry-gnome'
        self.parent_env = self.env.copy()
        self.wait(lambda: self.gnome('true', check=False), 'Private GNOME Shell D-Bus missing', timeout=30)
        # Shell exports D-Bus before its startup overview animation completes.
        # Hiding it earlier can be undone by runStartupAnimation(), so wait for
        # the owned Shell's startup fence before changing its test appearance.
        self.wait(lambda: self.gnome("(await import('resource:///org/gnome/shell/ui/main.js')).layoutManager._startingUp===false"),
                  'Private GNOME Shell startup did not complete', timeout=30)
        self.gnome('''(async()=>{
            const {default:Clutter}=await import('gi://Clutter');
            const Main=await import('resource:///org/gnome/shell/ui/main.js');
            new Gio.Settings({schema_id:'org.gnome.desktop.interface'}).set_boolean('enable-animations',false);
            // A newly created virtual pointer begins at (0, 0). Its first
            // motion can activate Shell's hot corner and route later drag
            // events to the overview instead of the native client.
            new Gio.Settings({schema_id:'org.gnome.desktop.interface'}).set_boolean('enable-hot-corners',false);
            const bg=new Gio.Settings({schema_id:'org.gnome.desktop.background'});
            for(const key of ['picture-uri','picture-uri-dark'])
                bg.set_string(key,'file://'+GLib.getenv('HOME')+'/background.ppm');
            Main.overview.hide();
            const seat=global.stage.get_context().get_backend().get_default_seat();
            global._pantryPointer=seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
            global._pantryKeyboard=seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
            global._pantryPointer.notify_absolute_motion(GLib.get_monotonic_time(),700,500);
            return true;
        })()''')
        self.wait(lambda: self.gnome("!(await import('resource:///org/gnome/shell/ui/main.js')).overview.visible"),
                  'GNOME overview remained open')
        if extension.exists():
            self.gnome("(await import('resource:///org/gnome/shell/ui/main.js')).extensionManager.enableExtension('ing.ovenl.pantry')")
            self.wait(lambda: self.gnome("(await import('resource:///org/gnome/shell/ui/main.js')).extensionManager.lookup('ing.ovenl.pantry')?.state===1"),
                      'Private Pantry extension did not enable')

    def windows(self):
        if self.name in ('mangowc', 'wayfire'):
            return self.extra_control().windows(self.env)
        if self.name == 'gnome':
            return self.gnome('''global.display.list_all_windows().filter(w=>w.get_client_type()===Meta.WindowClientType.WAYLAND).map(w=>{
                const r=w.get_frame_rect();return {id:String(w.get_id()),pid:w.get_pid(),title:w.get_title(),
                app:w.get_wm_class(),native:true,x:r.x,y:r.y,width:r.width,height:r.height,
                focused:w.has_focus(),above:w.is_above(),sticky:w.is_on_all_workspaces()};})''')
        if self.name == 'sway':
            tree = json.loads(self.run(['swaymsg', '-r', '-t', 'get_tree'], check=True).stdout)
            def visit(node, floating=False):
                result = []
                if node.get('app_id'):
                    result.append(dict(id=str(node['id']), pid=node.get('pid'), title=node.get('name'),
                                       app=node['app_id'], native=node.get('shell') == 'xdg_shell',
                                       focused=node.get('focused'), sticky=node.get('sticky'),
                                       above=floating, **node['rect']))
                for child in node.get('nodes', []):
                    result.extend(visit(child, floating))
                for child in node.get('floating_nodes', []):
                    result.extend(visit(child, True))
                return result
            return visit(tree)
        if self.name == 'niri':
            raw = json.loads(self.run(['niri', 'msg', '--json', 'windows'], check=True).stdout)
            workspaces = json.loads(self.run(['niri', 'msg', '--json', 'workspaces'], check=True).stdout)
            outputs = json.loads(self.run(['niri', 'msg', '--json', 'outputs'], check=True).stdout)
            def normalize(w):
                layout = w.get('layout', {})
                workspace = next((s for s in workspaces if s['id'] == w['workspace_id']), {})
                output = outputs.get(workspace.get('output'), {}).get('logical') or {}
                tile = layout.get('tile_pos_in_workspace_view') or [0, 0]
                offset = layout.get('window_offset_in_tile') or [0, 0]
                return dict(id=str(w['id']), pid=w.get('pid'), title=w['title'], app=w['app_id'],
                            native=True, focused=w['is_focused'], above=w.get('is_floating'),
                            x=output.get('x', 0) + tile[0] + offset[0],
                            y=output.get('y', 0) + tile[1] + offset[1],
                            **dict(zip(('width', 'height'), layout.get('window_size', [0, 0]))))
            return [normalize(w) for w in raw]
        result = self.run(['python3', str(PROJECT / 'tests/compositor_kwin.py'), 'windows'], check=True)
        return json.loads(result.stdout)

    def focus(self, window):
        wid = window['id']
        if self.name == 'gnome':
            self.gnome(f"(()=>{{const w=global.display.list_all_windows().find(w=>String(w.get_id())==={json.dumps(wid)});w.activate(global.get_current_time());return true;}})()")
        elif self.name == 'sway':
            self.run(['swaymsg', f'[con_id={wid}] focus'], check=True)
        elif self.name == 'niri':
            self.run(['niri', 'msg', 'action', 'focus-window', '--id', wid], check=True)
        elif self.name in ('mangowc', 'wayfire'):
            self.extra_control().focus(self.env, wid)
        else:
            self.run(['python3', str(PROJECT / 'tests/compositor_kwin.py'), 'focus', wid], check=True)
        self.wait(lambda: any(w['id'] == wid and w.get('focused') for w in self.windows()), 'Focus fence failed')
        # Keyboard input follows a committed compositor focus transition.
        time.sleep(.1)

    def place(self, window, x, y):
        wid = window['id']
        if self.name == 'gnome':
            self.gnome(f"(()=>{{const w=global.display.list_all_windows().find(w=>String(w.get_id())==={json.dumps(wid)});w.move_frame(false,{x},{y});return true;}})()")
        elif self.name == 'sway':
            self.run(['swaymsg', f'[con_id={wid}] move position {x} {y}'], check=True)
        elif self.name == 'niri':
            dx, dy = x - window['x'], y - window['y']
            self.run(['niri', 'msg', 'action', 'move-floating-window', '--id', wid,
                      '--x', f'{dx:+}', '--y', f'{dy:+}'], check=True)
        elif self.name in ('mangowc', 'wayfire'):
            self.extra_control().place(self.env, window, x, y)
        else:
            self.run(['python3', str(PROJECT / 'tests/compositor_kwin.py'), 'eval',
                      f'(()=>{{const w=workspace.windowList().find(w=>String(w.internalId)==={json.dumps(wid)});'
                      f'const g=w.frameGeometry;w.frameGeometry={{x:{x},y:{y},width:g.width,height:g.height}};return true;}})()'], check=True)
        self.wait(lambda: any(w['id'] == wid and abs(w['x'] - x) <= 3 and abs(w['y'] - y) <= 3
                             for w in self.windows()), 'Test placement did not settle')

    def resize(self, window, width, height):
        wid = window['id']
        if self.name == 'gnome':
            self.gnome(f"(()=>{{const w=global.display.list_all_windows().find(w=>String(w.get_id())==={json.dumps(wid)});"
                       f"const r=w.get_frame_rect();w.move_resize_frame(false,r.x,r.y,{width},{height});return true;}})()")
        elif self.name == 'sway':
            self.run(['swaymsg', f'[con_id={wid}] resize set {width} {height}'], check=True)
        elif self.name == 'niri':
            for axis, size in [('width', width), ('height', height)]:
                self.run(['niri', 'msg', 'action', 'set-window-' + axis, '--id', wid, str(size)], check=True)
        elif self.name in ('mangowc', 'wayfire'):
            self.extra_control().resize(self.env, window, width, height)
        else:
            self.run(['python3', str(PROJECT / 'tests/compositor_kwin.py'), 'eval',
                      f'(()=>{{const w=workspace.windowList().find(w=>String(w.internalId)==={json.dumps(wid)});'
                      f'const g=w.frameGeometry;w.frameGeometry={{x:g.x,y:g.y,width:{width},height:{height}}};return true;}})()'], check=True)
        self.wait(lambda: any(w['id'] == wid and abs(w['width'] - width) <= 3 and abs(w['height'] - height) <= 3
                             for w in self.windows()), 'Native manual resize did not settle')

    def close_window(self, window):
        wid = window['id']
        if self.name == 'gnome':
            self.gnome(f"(()=>{{const w=global.display.list_all_windows().find(w=>String(w.get_id())==={json.dumps(wid)});w.delete(global.get_current_time());return true;}})()")
        elif self.name == 'sway':
            self.run(['swaymsg', f'[con_id={wid}] kill'], check=True)
        elif self.name == 'niri':
            self.run(['niri', 'msg', 'action', 'close-window', '--id', wid], check=True)
        elif self.name in ('mangowc', 'wayfire'):
            self.extra_control().close(self.env, wid)
        else:
            self.run(['python3', str(PROJECT / 'tests/compositor_kwin.py'), 'close', wid], check=True)

    def arrange_peer(self, window):
        """Place the independent test endpoint clear of Pantry; never a shelf rule."""
        wid = window['id']
        if self.name == 'sway':
            self.run(['swaymsg', f'[con_id={wid}] floating enable, resize set 440 180'], check=True)
        elif self.name == 'niri':
            self.run(['niri', 'msg', 'action', 'move-window-to-floating', '--id', wid], check=True)
        elif self.name == 'mangowc':
            self.extra_control().float_window(self.env, wid)
            self.resize(window, 440, 180)
        self.place(self.wait(lambda: next((w for w in self.windows() if w['id'] == wid), None),
                             'Independent peer missing'), 50, 650)

    def extra_control(self):
        if self.name == 'mangowc':
            import compositor_mango
            return compositor_mango
        if self.name == 'wayfire':
            import compositor_wayfire
            return compositor_wayfire
        raise ValueError('No additional compositor control for ' + str(self.name))

    def key(self, key, ctrl=False, shift=False, alt=False):
        if self.name == 'gnome':
            codes = {'Home': 65360, 'Right': 65363, 'Escape': 65307, 'Delete': 65535,
                     'Return': 65293, 'Tab': 65289, 'F4': 65473}
            code = codes.get(key, ord(key) if len(key) == 1 else None)
            assert code is not None, key
            modifiers = ([65507] if ctrl else []) + ([65505] if shift else []) + ([65513] if alt else [])
            self.gnome('''(async()=>{const {default:C}=await import('gi://Clutter');const t=GLib.get_monotonic_time();''' +
                       ''.join(f'global._pantryKeyboard.notify_keyval(t,{m},C.KeyState.PRESSED);' for m in modifiers) +
                       f'global._pantryKeyboard.notify_keyval(t+1000,{code},C.KeyState.PRESSED);'
                       f'global._pantryKeyboard.notify_keyval(t+2000,{code},C.KeyState.RELEASED);' +
                       ''.join(f'global._pantryKeyboard.notify_keyval(t+3000,{m},C.KeyState.RELEASED);' for m in reversed(modifiers)) +
                       'return true;})()')
        else:
            codes = {'Home': 102, 'Right': 106, 'Escape': 1, 'Delete': 111, 'Return': 28,
                     'Tab': 15, 'F4': 62, 'c': 46, 'v': 47, 'z': 44, 'a': 30,
                     'f': 33, 'space': 57}
            command = f'key {codes[key]} {(4 if ctrl else 0) | (1 if shift else 0) | (8 if alt else 0)}'
            self.inputs.stdin.write(command + '\n')
            self.inputs.stdin.flush()
            assert self.line(self.inputs.stdout) == 'ok', command
        time.sleep(.12)

    def point(self, action, x=None, y=None):
        if self.name == 'gnome':
            self.gnome('''(async()=>{const {default:C}=await import('gi://Clutter');const t=GLib.get_monotonic_time();''' +
                       (f'global._pantryPointer.notify_absolute_motion(t,{x},{y});' if x is not None else '') +
                       (f'global._pantryPointer.notify_button(t+1000,1,C.ButtonState.{"PRESSED" if action == "press" else "RELEASED"});' if action in ('press', 'release') else '') +
                       'return true;})()')
        else:
            command = f'move {int(x)} {int(y)} {WIDTH} {HEIGHT}' if action == 'move' else action
            self.inputs.stdin.write(command + '\n')
            self.inputs.stdin.flush()
            assert self.line(self.inputs.stdout) == 'ok', command
        time.sleep(.12)

    def screenshot(self, name):
        path = self.report / (name + '.png')
        if self.name == 'gnome':
            temporary = self.root / 'screenshot.png'
            temporary.unlink(missing_ok=True)
            self.run(['gjs', '-m', str(PROJECT / 'tests/compositor_control.js'), 'screenshot', str(temporary)], check=True)
            shutil.copyfile(temporary, path)
        else:
            self.run(['grim', '-s', '1', str(path)], env=self.parent_env, check=True)
        with Image.open(path) as image:
            return image.convert('RGB')

    def close(self, grace=1):
        for process in reversed(self.processes):
            with suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=grace)
            except subprocess.TimeoutExpired:
                pass
            # The leader can exit first; its group may still contain descendants.
            with suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=5)
            for stream in (process.stdin, process.stdout):
                if stream is not None:
                    stream.close()
        self.processes.clear()
        for log in self.logs:
            log.close()
        self.logs.clear()
