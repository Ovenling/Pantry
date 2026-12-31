"""Bounded Wayfire IPC controls, restricted to our private native fixture."""
import json
from pathlib import Path
import socket
import struct
import time

MAX_MESSAGE = 1024 * 1024
TIMEOUT = .350


def assert_private(env):
    root = Path(env.get('XDG_RUNTIME_DIR', ''))
    path = Path(env.get('WAYFIRE_SOCKET', ''))
    bus = env.get('DBUS_SESSION_BUS_ADDRESS', '')
    if (env.get('PANTRY_PRIVATE_COMPOSITOR_TEST') != '1'
            or not root.is_absolute() or root.parent != Path('/tmp')
            or not root.name.startswith('pantry-native-comp-') or root.resolve() != root
            or not bus.startswith('unix:path=' + str(root) + '/')
            or not path.is_absolute() or path.resolve().parent != root.resolve()):
        raise RuntimeError('Wayfire controls require a private compositor fixture and socket')
    return str(path)


def rpc(env, method, data):
    path = assert_private(env)
    deadline = time.monotonic() + TIMEOUT
    def remaining():
        value = deadline - time.monotonic()
        if value <= 0:
            raise TimeoutError('deadline exceeded')
        return value
    def read_exact(conn, length):
        chunks = bytearray()
        while len(chunks) < length:
            conn.settimeout(remaining())
            part = conn.recv(length - len(chunks))
            if not part:
                raise EOFError('closed before reply')
            chunks.extend(part)
        return bytes(chunks)
    try:
        payload = json.dumps({'method': method, 'data': data}).encode()
        if len(payload) > MAX_MESSAGE - 4:
            raise ValueError('request exceeds size limit')
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(remaining())
            conn.connect(path)
            conn.settimeout(remaining())
            conn.sendall(struct.pack('=I', len(payload)) + payload)
            length = struct.unpack('=I', read_exact(conn, 4))[0]
            if length > MAX_MESSAGE:
                raise ValueError('reply exceeds size limit')
            reply = json.loads(read_exact(conn, length))
        if isinstance(reply, dict) and 'error' in reply:
            raise ValueError(str(reply['error']))
        return reply
    except (OSError, EOFError, ValueError, TypeError) as error:
        raise RuntimeError(f'Wayfire {method}: {error}') from error


def windows(env):
    views = rpc(env, 'window-rules/list-views', {})
    outputs = rpc(env, 'window-rules/list-outputs', {})
    offsets = {o['id']: o['geometry'] for o in outputs}
    result = []
    for view in views:
        if not view.get('mapped') or view.get('role') != 'toplevel':
            continue
        geo = view.get('base-geometry')
        output = offsets.get(view.get('output-id'))
        if not geo or not output:
            continue
        result.append({'id': str(view['id']), 'app': view.get('app-id', ''),
                       'title': view.get('title', ''), 'pid': view.get('pid', -1),
                       'native': True, 'focused': bool(view.get('activated')),
                       'floating': view.get('tiled-edges', 0) == 0,
                       'sticky': bool(view.get('sticky')), 'above': None,
                       'x': output['x'] + geo['x'], 'y': output['y'] + geo['y'],
                       'width': geo['width'], 'height': geo['height']})
    return result


def action(env, method, data):
    reply = rpc(env, method, data)
    if not isinstance(reply, dict) or reply.get('result') != 'ok':
        raise RuntimeError(f'Wayfire {method}: invalid acknowledgement {reply!r}')


def focus(env, wid):
    action(env, 'window-rules/focus-view', {'id': int(wid)})


def close(env, wid):
    action(env, 'window-rules/close-view', {'id': int(wid)})


def configure(env, window, x, y, width, height):
    output_id = window.get('output_id')
    if output_id is None:
        views = rpc(env, 'window-rules/list-views', {})
        view = next((v for v in views if str(v.get('id')) == str(window['id']) and v.get('mapped')), None)
        if view is None:
            raise RuntimeError('Wayfire window-rules/configure-view: window disappeared')
        output_id = view['output-id']
    outputs = rpc(env, 'window-rules/list-outputs', {})
    output = next((o for o in outputs if o['id'] == output_id), None)
    if output is None:
        raise RuntimeError('Wayfire window-rules/configure-view: output disappeared')
    geometry = output['geometry']
    action(env, 'window-rules/configure-view', {'id': int(window['id']), 'output_id': output_id,
        'geometry': {'x': x - geometry['x'], 'y': y - geometry['y'], 'width': width, 'height': height}})


def place(env, window, x, y):
    configure(env, window, x, y, window['width'], window['height'])


def resize(env, window, width, height):
    configure(env, window, window['x'], window['y'], width, height)
