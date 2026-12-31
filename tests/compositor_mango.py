"""Bounded Mango controls exclusively for a private native compositor fixture."""
import json
from pathlib import Path
import socket
import time

MAX_RESPONSE = 1024 * 1024


def assert_private(env):
    try:
        root = Path(env['XDG_RUNTIME_DIR'])
        endpoint = Path(env['MANGO_INSTANCE_SIGNATURE'])
        bus = env['DBUS_SESSION_BUS_ADDRESS']
        if (env.get('PANTRY_PRIVATE_COMPOSITOR_TEST') != '1'
                or not env.get('WAYLAND_DISPLAY') or not root.is_absolute()
                or not str(root).startswith('/tmp/pantry-native-comp-')
                or root.resolve(strict=True) != root
                or not endpoint.is_absolute() or endpoint.resolve(strict=True) != endpoint
                or endpoint.parent != root
                or not endpoint.is_socket()
                or not bus.startswith('unix:path=' + str(root) + '/')
                or Path(bus.removeprefix('unix:path=').split(',')[0]).parent != root):
            raise ValueError
    except (KeyError, OSError, ValueError):
        raise RuntimeError('Mango controls require a private compositor fixture') from None


def request(env, command, timeout=1.0):
    assert_private(env)
    if '\n' in command or '\r' in command or timeout <= 0:
        raise ValueError('Invalid Mango request')
    deadline = time.monotonic() + timeout
    def remaining():
        seconds = deadline - time.monotonic()
        if seconds <= 0:
            raise TimeoutError('Mango request timed out')
        return seconds
    try:
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(remaining())
            conn.connect(env['MANGO_INSTANCE_SIGNATURE'])
            conn.settimeout(remaining())
            conn.sendall(command.encode('utf-8') + b'\n')
            data = bytearray()
            while True:
                conn.settimeout(remaining())
                chunk = conn.recv(min(4096, MAX_RESPONSE + 1 - len(data)))
                if not chunk:
                    raise RuntimeError('Incomplete Mango reply')
                data.extend(chunk)
                newline = data.find(b'\n')
                if newline >= 0:
                    if newline > MAX_RESPONSE:
                        raise RuntimeError('Mango reply exceeds limit')
                    value = json.loads(data[:newline])
                    if not isinstance(value, dict) or 'error' in value:
                        raise RuntimeError('Mango rejected the request')
                    return value
                if len(data) > MAX_RESPONSE:
                    raise RuntimeError('Mango reply exceeds limit')
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise RuntimeError('Mango IPC failed') from error


def windows(env):
    clients = request(env, 'get all-clients').get('clients')
    if not isinstance(clients, list):
        raise RuntimeError('Invalid Mango clients response')
    result = []
    for c in clients:
        try:
            result.append(dict(id=str(c['id']), pid=c['pid'], app=c['appid'], title=c['title'],
                native=not c['is_xwayland'], focused=c['is_focused'], above=c['is_overlay'],
                floating=c['is_floating'], sticky=c['is_global'], x=c['x'], y=c['y'],
                width=c['width'], height=c['height']))
        except (KeyError, TypeError) as error:
            raise RuntimeError('Invalid Mango client') from error
    return result


def _id(wid):
    if not isinstance(wid, str) or not wid.isascii() or not wid.isdigit() or not 0 < int(wid) <= 2147483647:
        raise ValueError('Invalid Mango client ID')
    return wid


def _action(env, command, wid):
    value = request(env, f'dispatch {command} client,{_id(wid)}')
    if value.get('success') is not True:
        raise RuntimeError('Mango did not acknowledge the action')


def focus(env, wid):
    _action(env, 'focusid', wid)


def close(env, wid):
    _action(env, 'killclient', wid)


def place(env, window, x, y):
    if any(type(v) is not int or abs(v) > 1000000 for v in (x, y, window['x'], window['y'])):
        raise ValueError('Invalid Mango position')
    dx, dy = x - window['x'], y - window['y']
    _action(env, f'movewin,{dx:+},{dy:+}', window['id'])


def resize(env, window, width, height):
    if any(type(v) is not int or not 1 <= v <= 65536 for v in (width, height)):
        raise ValueError('Invalid Mango size')
    _action(env, f'resizewin,{width},{height}', window['id'])


def float_window(env, wid):
    matches = [w for w in windows(env) if w['id'] == _id(wid)]
    if len(matches) != 1:
        raise RuntimeError('Mango window is unavailable')
    if not matches[0]['floating']:
        _action(env, 'togglefloating', wid)
