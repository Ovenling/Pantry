"""Private boundary and framed Wayfire control regressions."""
import json
from pathlib import Path
import socket
import struct
import tempfile
import threading
import time
import unittest

import compositor_wayfire as wf


class WayfireControlTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='pantry-native-comp-')
        self.root = Path(self.temp.name)
        self.path = self.root / 'ipc'
        self.env = {'PANTRY_PRIVATE_COMPOSITOR_TEST': '1',
                    'XDG_RUNTIME_DIR': str(self.root), 'WAYFIRE_SOCKET': str(self.path),
                    'DBUS_SESSION_BUS_ADDRESS': 'unix:path=' + str(self.root / 'bus')}

    def tearDown(self):
        self.temp.cleanup()

    def serve(self, responses, captured):
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(str(self.path))
        listener.listen()
        def run():
            with listener:
                for response in responses:
                    conn, _ = listener.accept()
                    with conn:
                        header = conn.recv(4, socket.MSG_WAITALL)
                        size = struct.unpack('=I', header)[0]
                        request = json.loads(conn.recv(size, socket.MSG_WAITALL))
                        captured.append(request)
                        if response is None:
                            time.sleep(.6)
                            continue
                        data = json.dumps(response).encode()
                        conn.sendall(struct.pack('=I', len(data)) + data)
        thread = threading.Thread(target=run)
        thread.start()
        return thread

    def test_refuses_missing_marker_and_socket_outside_runtime(self):
        for changes in [{'PANTRY_PRIVATE_COMPOSITOR_TEST': ''},
                        {'WAYFIRE_SOCKET': '/run/user/1000/host.sock'},
                        {'XDG_RUNTIME_DIR': str(self.root / '..' / 'other')},
                        {'DBUS_SESSION_BUS_ADDRESS': 'unix:path=/run/user/1000/bus'}]:
            with self.assertRaisesRegex(RuntimeError, 'private'):
                wf.rpc(self.env | changes, 'list-methods', {})

    def test_normalizes_applied_geometry_and_focus(self):
        requests = []
        view = {'id': 42, 'pid': 12, 'app-id': 'app', 'title': 'Hello',
                'mapped': True, 'role': 'toplevel', 'output-id': 3,
                'base-geometry': {'x': 200, 'y': 80, 'width': 100, 'height': 90},
                'geometry': {'x': 300, 'y': 80, 'width': 100, 'height': 90},
                'activated': True, 'tiled-edges': 0, 'sticky': True}
        output = {'id': 3, 'geometry': {'x': -1000, 'y': 20, 'width': 1000, 'height': 800}}
        thread = self.serve([[view], [output]], requests)
        windows = wf.windows(self.env)
        thread.join()
        self.assertEqual(windows[0], {'id': '42', 'app': 'app', 'title': 'Hello', 'pid': 12,
                         'native': True, 'focused': True, 'floating': True, 'sticky': True,
                         'above': None, 'x': -800, 'y': 100, 'width': 100, 'height': 90})

    def test_focus_and_placement_requests(self):
        captured = []
        output = {'id': 3, 'geometry': {'x': -1000, 'y': 20, 'width': 1000, 'height': 800}}
        thread = self.serve([{'result': 'ok'}, [output], {'result': 'ok'}], captured)
        wf.focus(self.env, '42')
        wf.place(self.env, {'id': '42', 'output_id': 3, 'width': 100, 'height': 90}, -700, 120)
        thread.join()
        self.assertEqual(captured[0], {'method': 'window-rules/focus-view', 'data': {'id': 42}})
        self.assertEqual(captured[2], {'method': 'window-rules/configure-view', 'data': {
            'id': 42, 'output_id': 3, 'geometry': {'x': 300, 'y': 100, 'width': 100, 'height': 90}}})

    def test_server_error_reports_method(self):
        captured = []
        thread = self.serve([{'error': 'missing plugin'}], captured)
        with self.assertRaisesRegex(RuntimeError, 'window-rules/focus-view.*missing plugin'):
            wf.focus(self.env, '42')
        thread.join()

    def test_oversized_reply_is_rejected(self):
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(str(self.path))
        listener.listen()
        def run():
            with listener:
                conn, _ = listener.accept()
                with conn:
                    header = conn.recv(4, socket.MSG_WAITALL)
                    conn.recv(struct.unpack('=I', header)[0], socket.MSG_WAITALL)
                    conn.sendall(struct.pack('=I', wf.MAX_MESSAGE + 1))
        thread = threading.Thread(target=run)
        thread.start()
        with self.assertRaisesRegex(RuntimeError, 'test-method.*size limit'):
            wf.rpc(self.env, 'test-method', {})
        thread.join()

    def test_symlink_escape_is_rejected(self):
        escape = self.root / 'escape'
        escape.symlink_to('/run/user/1000/host.sock')
        with self.assertRaisesRegex(RuntimeError, 'private'):
            wf.rpc(self.env | {'WAYFIRE_SOCKET': str(escape)}, 'list-methods', {})

    def test_close_and_resize_use_explicit_target(self):
        captured = []
        output = {'id': 3, 'geometry': {'x': -1000, 'y': 20, 'width': 1000, 'height': 800}}
        thread = self.serve([{'result': 'ok'}, [output], {'result': 'ok'}], captured)
        wf.close(self.env, '42')
        wf.resize(self.env, {'id':'42', 'output_id':3, 'x':-700, 'y':120,
                             'width':100, 'height':90}, 200, 140)
        thread.join()
        self.assertEqual(captured[0], {'method':'window-rules/close-view', 'data':{'id':42}})
        self.assertEqual(captured[2]['data']['geometry'], {'x':300, 'y':100, 'width':200, 'height':140})

    def test_deadline_is_bounded_and_names_method(self):
        captured = []
        thread = self.serve([None], captured)
        start = time.monotonic()
        with self.assertRaisesRegex(RuntimeError, 'window-rules/list-views'):
            wf.rpc(self.env, 'window-rules/list-views', {})
        self.assertLess(time.monotonic() - start, .55)
        thread.join()

if __name__ == '__main__':
    unittest.main()
