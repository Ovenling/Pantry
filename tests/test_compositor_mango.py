"""Private Mango test controls use only the owned socket and bounded requests."""
import json
import os
from pathlib import Path
import socket
import tempfile
import threading
import time
import unittest

import compositor_mango as mango


class MangoControl(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='pantry-native-comp-', dir='/tmp')
        self.root = Path(self.tmp.name)
        self.path = self.root / 'mango.sock'
        self.env = {'PANTRY_PRIVATE_COMPOSITOR_TEST': '1',
                    'XDG_RUNTIME_DIR': str(self.root),
                    'DBUS_SESSION_BUS_ADDRESS': 'unix:path=' + str(self.root / 'bus'),
                    'WAYLAND_DISPLAY': 'wayland-1', 'MANGO_INSTANCE_SIGNATURE': str(self.path)}
        self.listener = socket.socket(socket.AF_UNIX)
        self.listener.bind(str(self.path))
        self.listener.listen()
        self.listener.settimeout(2)
        self.threads = []
        self.errors = []

    def tearDown(self):
        for thread in self.threads:
            thread.join(3)
        self.listener.close()
        self.tmp.cleanup()
        if self.errors:
            raise self.errors[0]

    def serve(self, handler):
        def work():
            try:
                conn, _ = self.listener.accept()
                with conn:
                    data = b''
                    while not data.endswith(b'\n'):
                        data += conn.recv(4096)
                    handler(conn, data)
            except BaseException as error:
                self.errors.append(error)
        thread = threading.Thread(target=work)
        thread.start()
        self.threads.append(thread)

    def test_windows_queries_client_list_and_normalizes(self):
        client = dict(id=9, pid=24, appid='ing.ovenl.pantry', title='Shelf', is_xwayland=False,
                      is_visible=True, is_minimized=False, is_focused=True, is_overlay=True,
                      is_floating=True, is_global=True, x=-100, y=20, width=600, height=200)
        self.serve(lambda conn, data: (self.assertEqual(data, b'get all-clients\n'),
            conn.sendall(json.dumps({'clients': [client]}).encode() + b'\n')))
        self.assertEqual(mango.windows(self.env), [dict(id='9', pid=24, app='ing.ovenl.pantry',
            title='Shelf', native=True, focused=True, above=True, floating=True, sticky=True,
            x=-100, y=20, width=600, height=200)])

    def test_target_commands_use_id_and_signed_deltas(self):
        for call, expected in [(lambda: mango.focus(self.env, '9'), b'dispatch focusid client,9\n'),
                               (lambda: mango.close(self.env, '9'), b'dispatch killclient client,9\n'),
                               (lambda: mango.place(self.env, {'id':'9','x':20,'y':40}, -10, 50),
                                b'dispatch movewin,-30,+10 client,9\n'),
                               (lambda: mango.resize(self.env, {'id':'9'}, 500, 200),
                                b'dispatch resizewin,500,200 client,9\n')]:
            self.serve(lambda conn, data, expected=expected: (self.assertEqual(data, expected), conn.sendall(b'{"success":true}\n')))
            call()
        with self.assertRaises(ValueError):
            mango.close(self.env, '9,killclient')

    def test_float_only_when_needed(self):
        client = dict(id=9, pid=24, appid='test', title='peer', is_xwayland=False,
                      is_focused=False, is_overlay=False, is_floating=False,
                      is_global=False, x=0, y=0, width=100, height=100)
        def reply(conn, data):
            self.assertEqual(data, b'get all-clients\n')
            self.serve(lambda next_conn, next_data: (
                self.assertEqual(next_data, b'dispatch togglefloating client,9\n'),
                next_conn.sendall(b'{"success":true}\n')))
            conn.sendall(json.dumps({'clients': [client]}).encode() + b'\n')
        self.serve(reply)
        mango.float_window(self.env, '9')

    def test_rejects_untrusted_paths_and_host_bus(self):
        for changes in ({'PANTRY_PRIVATE_COMPOSITOR_TEST': ''},
                        {'DBUS_SESSION_BUS_ADDRESS': 'unix:path=/run/user/1000/bus'},
                        {'MANGO_INSTANCE_SIGNATURE': '/run/user/1000/mango.sock'},
                        {'MANGO_INSTANCE_SIGNATURE': 'mango.sock'},
                        {'XDG_RUNTIME_DIR': '/run/user/1000'}):
            with self.subTest(changes=changes), self.assertRaises(RuntimeError):
                mango.assert_private(self.env | changes)
        os.symlink('/run/user/1000', self.root / 'outside')
        with self.assertRaises(RuntimeError):
            mango.assert_private(self.env | {'MANGO_INSTANCE_SIGNATURE': str(self.root / 'outside/mango.sock')})

    def test_read_is_bounded_and_error_is_rejected(self):
        self.serve(lambda conn, data: (conn.sendall(b'{"error":"bad"}\n')))
        with self.assertRaises(RuntimeError): mango.request(self.env, 'get version')
        self.serve(lambda conn, data: conn.sendall(b'x' * (mango.MAX_RESPONSE + 1)))
        with self.assertRaises(RuntimeError): mango.request(self.env, 'get version')

    def test_total_deadline_does_not_restart_on_progress(self):
        def slow(conn, _):
            for _ in range(10):
                try: conn.sendall(b' ')
                except OSError: break
                time.sleep(.09)
        self.serve(slow)
        started = time.monotonic()
        with self.assertRaises((RuntimeError, TimeoutError)): mango.request(self.env, 'get version', timeout=.25)
        self.assertLess(time.monotonic() - started, .6)


if __name__ == '__main__': unittest.main()
