"""Owned software-backed virtual GPU for MangoWC's DMA-BUF renderer.

Uses an initramfs and virtual GPU, with available KVM CPU acceleration or TCG.
"""
import gzip
import json
import lzma
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import traceback

from compositor_session import PROJECT, Session


def trace_events(trace):
    # A writer may still be filling the last line. Never fence on partial output.
    for line in trace.splitlines(keepends=True):
        if not line.endswith('\n'):
            continue
        match = re.search(r'\b(wl_\w+|xdg_\w+)[#@](\d+)\.(\w+)\((.*)\)$', line.rstrip())
        if match:
            kind, number, method, arguments = match.groups()
            yield kind, int(number), method, arguments, '->' in line[:match.start()]


def object_id(arguments, kind):
    match = re.search(r'\b' + kind + r'[#@](\d+)\b', arguments)
    return int(match[1]) if match else None


def gui_key_target(trace, title, app):
    """Resolve the current GUI keyboard focus through live xdg title/app IDs."""
    keyboards, focus, xdg, tops = {}, {}, {}, {}
    transfer_seats, surfaces = set(), set()
    for kind, number, method, args, outgoing in trace_events(trace):
        if outgoing and kind == 'wl_seat' and method == 'get_keyboard':
            keyboards[object_id(args, 'wl_keyboard')] = number
        elif outgoing and kind == 'wl_data_device_manager' and method == 'get_data_device':
            transfer_seats.add(object_id(args, 'wl_seat'))
        elif outgoing and kind == 'wl_compositor' and method == 'create_surface':
            surface = object_id(args, 'wl_surface')
            surfaces.add(surface)
            for keyboard, focused in tuple(focus.items()):
                if focused == surface:
                    focus.pop(keyboard)
        elif outgoing and kind == 'xdg_wm_base' and method == 'get_xdg_surface':
            xdg[object_id(args, 'xdg_surface')] = object_id(args, 'wl_surface')
        elif outgoing and kind == 'xdg_surface' and method == 'get_toplevel':
            tops[object_id(args, 'xdg_toplevel')] = {'surface': xdg.get(number)}
        elif outgoing and kind == 'xdg_toplevel' and method in ('set_title', 'set_app_id'):
            if number in tops:
                tops[number][method] = json.loads(args)
        elif outgoing and method == 'destroy':
            if kind == 'xdg_toplevel':
                tops.pop(number, None)
            elif kind == 'xdg_surface':
                surface = xdg.pop(number, None)
                tops = {n: top for n, top in tops.items() if top['surface'] != surface}
            elif kind == 'wl_surface':
                surfaces.discard(number)
        elif not outgoing and kind == 'wl_keyboard':
            if method == 'enter':
                focus[number] = object_id(args, 'wl_surface')
            elif method == 'leave':
                focus.pop(number, None)
    matching = [top['surface'] for top in tops.values()
                if top.get('set_title') == title and top.get('set_app_id') == app
                and top['surface'] in surfaces]
    if len(matching) != 1:
        return None
    targets = [(keyboard, matching[0]) for keyboard, seat in keyboards.items()
               if seat not in transfer_seats and focus.get(keyboard) == matching[0]]
    return targets[0] if len(targets) == 1 else None


def key_frame_complete(trace, target, code, closing=False):
    """Require GUI delivery then a rendered buffer; close may destroy/unmap."""
    keyboard, surface = target
    pressed = released = False
    attached = None
    for kind, number, method, args, outgoing in trace_events(trace):
        if not outgoing and kind == 'wl_keyboard' and number == keyboard and method == 'key':
            fields = [part.strip() for part in args.split(',')]
            if len(fields) == 4 and fields[2] == str(code):
                if fields[3] == '1':
                    pressed = True
                    released, attached = False, None
                elif fields[3] == '0' and pressed:
                    released, attached = True, None
        elif (outgoing and kind == 'wl_surface' and number == surface
              and (pressed or (closing and code == 62))):
            if method == 'destroy':
                return closing
            if method == 'attach':
                attached = 'unmap' if args.startswith('nil,') else (
                    'buffer' if released and object_id(args, 'wl_buffer') is not None else None)
            elif method == 'commit':
                if attached == 'buffer' or (closing and attached == 'unmap'):
                    return True
                attached = None
    return False


class GuestSession(Session):
    KEY_FENCE_TIMEOUT = 20
    # Cold virtual-GPU/keymap initialization runs under software CPU emulation.
    HELPER_REPLY_TIMEOUT = 30

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        for key in ('WLR_RENDERER_FORCE_SOFTWARE', 'LIBGL_ALWAYS_SOFTWARE', 'GALLIUM_DRIVER'):
            self.env.pop(key, None)
        self.env.update(WLR_RENDER_DRM_DEVICE='/dev/dri/renderD128',
            GBM_BACKENDS_PATH=self.env['PANTRY_TEST_MESA'] + '/lib/gbm')

    def launch(self, command, tag, **kwargs):
        if tag in ('sway', 'mangowc'):
            env = kwargs.get('env', self.env).copy()
            for key in ('WLR_RENDERER_FORCE_SOFTWARE', 'LIBGL_ALWAYS_SOFTWARE', 'GALLIUM_DRIVER'):
                env.pop(key, None)
            env.update(WLR_RENDER_DRM_DEVICE='/dev/dri/renderD128',
                WLR_RENDERER_ALLOW_SOFTWARE='1', WLR_RENDERER='gles2',
                GBM_BACKENDS_PATH=env['PANTRY_TEST_MESA'] + '/lib/gbm')
            kwargs['env'] = env
            command = command + ['-d']
        process = super().launch(command, tag, **kwargs)
        if tag in ('daemon', 'restarted'):
            self.traced_process = process
            self.traced_log = self.report / (tag + '.log')
        return process

    def key(self, key, ctrl=False, shift=False, alt=False):
        # TCG can take longer than the normal fixture's inter-key delay to draw.
        # Separate GUI frames keep intentional test steps out of the same egui
        # input batch. The independent transfer seat is not a rendering fence.
        focused = next((w for w in self.windows() if w.get('focused')), None)
        process = getattr(self, 'traced_process', None)
        target = None
        if (focused and process and focused['pid'] == process.pid
                and focused['app'] in ('ing.ovenl.pantry', 'ing.ovenl.pantry.settings')):
            def ready():
                trace = self.traced_log.read_text(errors='replace')
                found = gui_key_target(trace, focused['title'], focused['app'])
                return (found, len(trace)) if found else None
            target, offset = self.wait(ready, 'VM GUI keyboard focus did not reach the target surface',
                                       timeout=self.KEY_FENCE_TIMEOUT)
        super().key(key, ctrl=ctrl, shift=shift, alt=alt)
        if target:
            codes = {'Home': 102, 'Right': 106, 'Escape': 1, 'Delete': 111, 'Return': 28,
                     'Tab': 15, 'F4': 62, 'c': 46, 'v': 47, 'z': 44, 'a': 30}
            self.wait(lambda: key_frame_complete(
                self.traced_log.read_text(errors='replace')[offset:], target, codes[key],
                closing=key == 'Escape' or (key == 'F4' and alt)),
                f'VM GUI did not render a frame after {key}', timeout=self.KEY_FENCE_TIMEOUT)


def qualify_guest(report, binary, driver, renderer, window_management=True):
    """Keep growing traces off 9p; export evidence after its writers close."""
    from compositors import qualify
    with tempfile.TemporaryDirectory(prefix='pantry-vm-report-', dir='/tmp') as temporary:
        local = Path(temporary) / 'native'
        try:
            return qualify('mangowc', local, binary, driver, renderer,
                           window_management, session_class=GuestSession)
        finally:
            if local.exists():
                shutil.copytree(local, report)


GUEST = r'''
from pathlib import Path
import json, os, signal, sys, traceback
os.environ.clear()
os.environ.update(json.loads(Path('/work/env.json').read_text()))
os.environ.update(HOME='/tmp', XDG_RUNTIME_DIR='/tmp', PYTHONUNBUFFERED='1')
print('GUEST_DRI', os.listdir('/dev/dri'), flush=True)
Path('/dev/shm').mkdir(mode=0o1777, exist_ok=True)
Path('/dev/shm').chmod(0o1777)
for device in Path('/dev/dri').iterdir(): device.chmod(0o666)
owner = os.stat('/work')
os.setgroups([])
os.setgid(owner.st_gid)
os.setuid(owner.st_uid)
sys.path.insert(0, '/work/project/tests')
from compositor_vm import qualify_guest

result = {'compositor':'mangowc', 'status':'failed', 'checks':[]}
try:
    parameters = json.loads(Path('/work/parameters.json').read_text())
    result = qualify_guest(Path('/work/native'), Path('/work/bin/pantry'),
        Path('/work/bin/input_driver'), parameters['renderer'],
        parameters['window_management'])
except BaseException as error:
    result['error'] = str(error)
    traceback.print_exc()
finally:
    result['runtime'] = 'virtual-gpu-vm'
    Path('/work/result.json').write_text(json.dumps(result, indent=2) + '\n')
    print('GUEST_RESULT', json.dumps(result), flush=True)
    os.sync()
    Path('/work/finished').write_text('yes\n')
    os.sync()
    while True: signal.pause()
'''


def initramfs(report):
    """Make a small boot archive from pinned tools and queried kernel modules."""
    env = os.environ
    kernel = Path(env['PANTRY_TEST_VM_KERNEL'])
    module_root = Path(env['PANTRY_TEST_VM_MODULES'])
    files, directories = {}, {'dev', 'proc', 'sys', 'tmp', 'work', 'nix', 'nix/store', 'bin', 'modules', 'etc'}

    def add(path, destination=None):
        path = Path(path)
        name = (destination or str(path)).lstrip('/')
        files[name] = (path.read_bytes(), stat.S_IFREG | (path.stat().st_mode & 0o777))
        directories.update(str(p) for p in Path(name).parents if str(p) != '.')

    for name in ('MOUNT', 'INSMOD'):
        tool = env['PANTRY_TEST_VM_' + name]
        add(tool, '/bin/' + name.lower())
        dependencies = subprocess.run(['ldd', tool], check=True, capture_output=True, text=True).stdout
        for dependency in set(re.findall(r'/[^\s()]+', dependencies)):
            add(dependency)
    add(env['PANTRY_TEST_VM_SHELL'], '/bin/sh')
    modules = []
    for module in ('virtio_pci', 'virtio_gpu', '9pnet_virtio', '9p'):
        query = subprocess.run([env['PANTRY_TEST_VM_MODPROBE'], '--show-depends',
            '-d', str(module_root), '-S', env['PANTRY_TEST_VM_KERNEL_VERSION'], module],
            capture_output=True, text=True)
        if query.returncode:
            raise RuntimeError(f'Cannot query VM module {module}: {query.stderr}')
        for line in query.stdout.splitlines():
            if line.startswith('insmod ') and line.split()[1] not in modules:
                modules.append(line.split()[1])
    for index, source in enumerate(modules):
        data = Path(source).read_bytes()
        if source.endswith('.xz'): data = lzma.decompress(data)
        elif source.endswith('.gz'): data = gzip.decompress(data)
        elif source.endswith('.zst'):
            from compression import zstd
            data = zstd.decompress(data)
        files[f'modules/{index}.ko'] = (data, stat.S_IFREG | 0o644)
    commands = ['#!/bin/sh', 'export PATH=/bin', '/bin/mount -t proc proc /proc',
                '/bin/mount -t sysfs sysfs /sys', '/bin/mount -t devtmpfs devtmpfs /dev']
    commands += [f'/bin/insmod /modules/{i}.ko' for i in range(len(modules))]
    commands += ['/bin/mount -t 9p -o trans=virtio,version=9p2000.L,msize=1048576,ro store /nix/store',
                 '/bin/mount -t 9p -o trans=virtio,version=9p2000.L,msize=1048576 work /work',
                 'exec ' + sys.executable + ' -u /work/guest.py']
    files['init'] = (('\n'.join(commands) + '\n').encode(), stat.S_IFREG | 0o755)
    files['etc/passwd'] = ((f'root:x:0:0:root:/tmp:/bin/sh\ntest:x:{os.getuid()}:{os.getgid()}:test:/tmp:/bin/sh\n').encode(), stat.S_IFREG | 0o644)
    files['etc/group'] = ((f'root:x:0:\nusers:x:{os.getgid()}:test\n').encode(), stat.S_IFREG | 0o644)
    files['etc/machine-id'] = (b'1234567890abcdef1234567890abcdef\n', stat.S_IFREG | 0o644)
    archive = bytearray()

    def entry(name, data, mode, index):
        encoded = name.encode() + b'\0'
        fields = [index, mode, 0, 0, 2 if stat.S_ISDIR(mode) else 1, 0, len(data), 0, 0, 0, 0, len(encoded), 0]
        archive.extend(b'070701' + b''.join(f'{n:08x}'.encode() for n in fields))
        archive.extend(encoded)
        archive.extend(b'\0' * (-len(archive) % 4))
        archive.extend(data)
        archive.extend(b'\0' * (-len(archive) % 4))
    for index, directory in enumerate(sorted(directories, key=lambda p: (p.count('/'), p)), 1):
        entry(directory, b'', stat.S_IFDIR | (0o1777 if directory == 'tmp' else 0o755), index)
    for index, (name, (data, mode)) in enumerate(files.items(), len(directories) + 1):
        entry(name, data, mode, index)
    entry('TRAILER!!!', b'', 0, len(directories) + len(files) + 1)
    path = report / 'initrd'
    path.write_bytes(archive)
    (report / 'vm-inputs.json').write_text(json.dumps({
        'kernel': str(kernel), 'version': env['PANTRY_TEST_VM_KERNEL_VERSION'],
        'qemu': env['PANTRY_TEST_VM_QEMU'], 'module_root': str(module_root), 'modules': modules,
    }, indent=2) + '\n')
    return path


def qualify_mangowc_vm(report, binary, driver, renderer, window_management=True):
    result = {'compositor': 'mangowc', 'renderer': renderer, 'runtime': 'virtual-gpu-vm', 'status': 'failed', 'checks': []}
    report.mkdir(parents=True, exist_ok=False)
    try:
        if platform.machine() != 'x86_64' or os.getuid() == 0:
            raise RuntimeError('The MangoWC virtual-GPU fixture requires an unprivileged x86_64 host')
        if ',' in str(report): raise ValueError('The VM report path cannot contain a comma')
        accelerator = 'kvm' if os.access('/dev/kvm', os.R_OK | os.W_OK) else 'tcg'
        work = report / 'work'
        work.mkdir()
        project = work / 'project'
        shutil.copytree(PROJECT / 'tests', project / 'tests', ignore=shutil.ignore_patterns('__pycache__'))
        (work / 'bin').mkdir()
        shutil.copy2(binary, work / 'bin/pantry')
        shutil.copy2(driver, work / 'bin/input_driver')
        (work / 'parameters.json').write_text(json.dumps(dict(renderer=renderer, window_management=window_management)))
        keep = ('PATH', 'LD_LIBRARY_PATH', 'GI_TYPELIB_PATH',
                'PANTRY_TEST_GTK_TYPELIB_PATH', 'LOCALE_ARCHIVE', 'LANG')
        env = {name: os.environ[name] for name in keep if name in os.environ}
        env['PANTRY_TEST_MESA'] = os.environ['PANTRY_TEST_VM_MESA']
        env['FONTCONFIG_FILE'] = os.environ['PANTRY_TEST_VM_FONTCONFIG']
        (work / 'env.json').write_text(json.dumps(env))
        (work / 'guest.py').write_text(GUEST)
        archive = initramfs(report)
        with tempfile.TemporaryDirectory(prefix='pantry-native-comp-', dir='/tmp') as temporary:
            session = Session(Path(temporary), report, driver)
            # Host rendering uses the pinned native environment; the guest
            # keeps its separately pinned desktop Mesa and virtual DRM driver.
            mesa = os.environ['PANTRY_TEST_MESA']
            session.env.update(__EGL_VENDOR_LIBRARY_FILENAMES=mesa+'/share/glvnd/egl_vendor.d/50_mesa.json',
                               LIBGL_DRIVERS_PATH=mesa+'/lib/dri', GBM_BACKENDS_PATH=mesa+'/lib/gbm')
            try:
                session.start('sway')
                command = [os.environ['PANTRY_TEST_VM_QEMU'], '-machine', f'q35,accel={accelerator}',
                    '-cpu', 'host' if accelerator == 'kvm' else 'max', '-smp', '2', '-m', '2048', '-nodefaults', '-no-reboot', '-nic', 'none',
                    '-vga', 'none', '-device', 'virtio-gpu-gl-pci', '-display', 'gtk,gl=on,show-menubar=off',
                    '-monitor', 'none', '-serial', 'file:' + str(report / 'serial.log'),
                    '-kernel', str(Path(os.environ['PANTRY_TEST_VM_KERNEL']) / 'bzImage'),
                    '-initrd', str(archive), '-append', 'console=ttyS0 panic=-1 loglevel=5',
                    '-virtfs', 'local,path=/nix/store,mount_tag=store,security_model=none,readonly=on',
                    '-virtfs', 'local,path=' + str(work) + ',mount_tag=work,security_model=none']
                (report / 'qemu-command.json').write_text(json.dumps(command, indent=2) + '\n')
                host_driver = 'llvmpipe'
                (report / 'host-renderer.json').write_text(json.dumps(dict(
                    mesa=mesa, gallium_driver=host_driver, cpu_accelerator=accelerator), indent=2) + '\n')
                process = session.launch(command, 'qemu', env=session.env | {
                    'GDK_BACKEND': 'wayland', 'GALLIUM_DRIVER': host_driver})
                session.critical.append(process)
                session.wait(lambda: (work / 'finished').exists(), 'MangoWC guest did not finish', timeout=900)
                result = json.loads((work / 'result.json').read_text())
                result['cpu_accelerator'] = accelerator
                result['host_gallium_driver'] = host_driver
                session.screenshot('virtual-gpu')
            finally:
                session.close()
    except Exception as error:
        result.update(status='failed', error=str(error))
        (report / 'failure.txt').write_text(traceback.format_exc())
    (report / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result
