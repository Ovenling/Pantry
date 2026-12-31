#!/usr/bin/env python3
"""X11 clipboard and keyboard integration tests using private, authenticated Xvfb.

Requires Xvfb, xclip, xdotool, and python-xlib (provided by devenv --profile native-tests).
Uses synthetic data and independent clients. No user clipboard is accessed.
"""
import argparse
import io
import json
import os
from pathlib import Path
import secrets
import select
import shutil
import socket
import struct
import subprocess
import tempfile
import threading
import time
import zlib
from Xlib import X, Xatom, Xutil, display, protocol
from PIL import Image
from urllib.parse import unquote, urlsplit

from compositor_session import PROJECT, isolated_environment


def wait_for(predicate, message, seconds=12):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(message)


def next_event(connection, predicate, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if connection.pending_events():
            event = connection.next_event()
            if predicate(event):
                return event
        else:
            select.select([connection.fileno()], [], [], min(0.1, max(0, deadline - time.monotonic())))
    raise AssertionError("X11 peer response timed out")


class Requestor:
    """Independent ICCCM client for metadata, MULTIPLE, and paused INCR requests."""
    def __init__(self):
        self.connection = display.Display()
        self.window = self.connection.screen().root.create_window(
            0, 0, 1, 1, 0, X.CopyFromParent, X.InputOnly,
            event_mask=X.PropertyChangeMask)
        self.clipboard = self.atom("CLIPBOARD")
        self.data = self.atom("_PANTRY_TEST_DATA")

    def atom(self, name):
        return self.connection.intern_atom(name)

    def begin(self, target):
        self.window.convert_selection(self.clipboard, target, self.data, X.CurrentTime)
        self.connection.flush()
        event = next_event(self.connection, lambda e: e.type == X.SelectionNotify and e.target == target)
        if event.property == X.NONE:
            return None
        return self.window.get_full_property(self.data, X.AnyPropertyType)

    def finish_incr(self, expected_type):
        self.window.delete_property(self.data)
        self.connection.flush()
        result = bytearray()
        while True:
            next_event(self.connection, lambda e: e.type == X.PropertyNotify
                       and e.atom == self.data and e.state == X.PropertyNewValue)
            value = self.window.get_full_property(self.data, X.AnyPropertyType)
            assert value.property_type == expected_type and value.format == 8
            chunk = bytes(value.value)
            self.window.delete_property(self.data)
            self.connection.flush()
            if not chunk:
                return bytes(result)
            result.extend(chunk)
            assert len(result) <= 8 * 1024 * 1024

    def close(self):
        self.window.destroy()
        self.connection.flush()
        self.connection.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    args = parser.parse_args()
    for tool in ("Xvfb", "xclip", "xdotool"):
        if not shutil.which(tool):
            parser.error(f"Missing {tool}")
    root = Path(tempfile.mkdtemp(prefix="pantry-x11-", dir=os.environ.get("TMPDIR", "/tmp")))
    print(f"Artifacts: {root}", flush=True)
    env = isolated_environment(os.environ, root)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"), XDG_CONFIG_HOME=str(root / "config"),
               XDG_SESSION_TYPE="x11", WINIT_UNIX_BACKEND="x11", WINIT_X11_SCALE_FACTOR="1",
               DBUS_SESSION_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={root}/unused-bus',
               LIBGL_ALWAYS_SOFTWARE="1")
    auth = root / "Xauthority"
    cookie = secrets.token_bytes(16)

    def write_auth(number):
        def field(value):
            return struct.pack(">H", len(value)) + value
        auth.write_bytes(struct.pack(">H", 256) + field(socket.gethostname().encode()) + field(number.encode())
                         + field(b"MIT-MAGIC-COOKIE-1") + field(cookie))
        auth.chmod(0o600)
    write_auth("0")
    env["XAUTHORITY"] = str(auth)
    processes, streams, report = [], [], []
    stop_staller = threading.Event()
    binary = str(args.binary.resolve())
    shelf = 'x11-test'
    manifest_path = root/'data/ing.ovenl.pantry'/shelf/'manifest.json'

    def start(command, log, **kwargs):
        stream = (root / log).open("wb")
        streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream, **kwargs)
        processes.append(process)
        return process

    def run(command, **kwargs):
        return subprocess.run(command, env=env, check=True, timeout=15,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs).stdout

    def log():
        return (root / "app.log").read_text()

    def items():
        return json.loads(manifest_path.read_text())['items'] if manifest_path.exists() else []

    def control(*arguments):
        return run([binary, '--shelf', shelf, *arguments])

    def read(mime):
        return run(["xclip", "-selection", "clipboard", "-out", "-target", mime])

    def publish(mime, payload):
        publisher = start(["xclip", "-selection", "clipboard", "-target", mime, "-quiet"],
                          f"publisher-{len(processes)}.log", stdin=subprocess.PIPE)
        publisher.stdin.write(payload)
        publisher.stdin.close()
        def available():
            try:
                return read(mime) == payload
            except subprocess.CalledProcessError:
                return False
        wait_for(available, "Clipboard fixture did not publish")

    def key(name):
        run(["xdotool", "key", "--clearmodifiers", name])
        time.sleep(0.12)

    try:
        reader, writer = os.pipe()
        try:
            start(["Xvfb", "-displayfd", str(writer), "-auth", str(auth),
                   "-screen", "0", "1280x900x24", "-nolisten", "tcp"],
                  "xvfb.log", pass_fds=[writer])
            os.close(writer)
            writer = None
            assert select.select([reader], [], [], 10)[0], "Xvfb did not start"
            number = os.read(reader, 32).decode().strip()
        finally:
            os.close(reader)
            if writer is not None:
                os.close(writer)
        # Xvfb reads the cookie at startup. Clients need a record for the assigned display.
        write_auth(number)
        env["DISPLAY"] = ":" + number
        os.environ.update(DISPLAY=env["DISPLAY"], XAUTHORITY=env["XAUTHORITY"])
        # Xvfb has no window manager to apply EWMH state. Observe the actual
        # topmost request on the root instead of expecting a WM-owned property.
        inspection = display.Display()
        inspection.screen().root.change_attributes(event_mask=X.SubstructureNotifyMask)
        inspection.sync()
        original = "X11 original\r\n  exact текст\t".encode()
        # Screenshot mode owns a controlled resident directly; ordinary CLI
        # show requests otherwise dispatch to the shared desktop daemon.
        app = start([binary, '--shelf', shelf, 'show',
                     '--screenshot', str(root/'shelf.png')], 'app.log')
        def initialized():
            assert app.poll() is None, f'App exited during startup: {log()}'
            return 'X11 native transfers ready' in log() and (root/'ing.ovenl.pantry'/f'{shelf}.sock').exists()
        wait_for(initialized, 'App did not initialize')
        control('add', 'text', '--', original.decode())
        wait_for(lambda: len(items()) == 1, 'Initial text import did not persist')
        found = []
        def mapped():
            try:
                found[:] = run(["xdotool", "search", "--onlyvisible", "--pid", str(app.pid)]).splitlines()
                return bool(found)
            except subprocess.CalledProcessError:
                return False
        wait_for(mapped, "App did not map a window")
        window_id = found[0].decode()
        native_window = inspection.create_resource_object('window', int(window_id))
        hints = native_window.get_wm_normal_hints()
        assert hints['flags'] & Xutil.PMinSize, hints
        assert hints['min_width'] == hints['min_height'] == 200, hints
        assert not hints['flags'] & Xutil.PMaxSize, hints
        geometry = native_window.get_geometry()
        assert (geometry.width, geometry.height) == (640, 400), geometry
        next_event(inspection, lambda event: event.type == X.ClientMessage
                   and event.window.id == int(window_id)
                   and event.client_type == inspection.intern_atom('_NET_WM_STATE')
                   and event.data[0] == 32 and event.data[1][0] == 1
                   and inspection.intern_atom('_NET_WM_STATE_ABOVE') in event.data[1][1:3])
        motif = native_window.get_full_property(inspection.intern_atom('_MOTIF_WM_HINTS'), X.AnyPropertyType)
        assert motif is not None and motif.value[2] == 0, motif
        inspection.close()
        report.append('X11 publishes the 200×200 minimum, resizable 640×400 geometry, no-decoration hints and always-on-top request')
        run(["xdotool", "windowmove", window_id, "20", "40"])
        run(["xdotool", "windowfocus", "--sync", window_id])
        time.sleep(0.3)
        key("ctrl+c")
        assert read("text/plain;charset=utf-8") == original
        report.append("Ctrl+C exports exact UTF-8 / CRLF text to xclip")

        probe = Requestor()
        targets = probe.begin(probe.atom("TARGETS"))
        assert targets.format == 32 and targets.property_type == Xatom.ATOM
        assert probe.atom("UTF8_STRING") in targets.value
        stamp = probe.begin(probe.atom("TIMESTAMP"))
        assert stamp.format == 32 and stamp.property_type == Xatom.INTEGER and stamp.value[0] != 0
        assert probe.begin(probe.atom("application/x-pantry-unsupported")) is None
        text_prop, time_prop, invalid_prop = [probe.atom(n) for n in ("_TEST_TEXT", "_TEST_TIME", "_TEST_INVALID")]
        probe.window.change_property(probe.data, probe.atom("ATOM_PAIR"), 32, [
            probe.atom("UTF8_STRING"), text_prop, probe.atom("TIMESTAMP"), time_prop,
            probe.atom("application/x-pantry-unsupported"), invalid_prop])
        multiple = probe.begin(probe.atom("MULTIPLE"))
        assert list(multiple.value)[-1] == X.NONE
        assert bytes(probe.window.get_full_property(text_prop, X.AnyPropertyType).value) == original
        assert probe.window.get_full_property(time_prop, X.AnyPropertyType).value[0] == stamp.value[0]
        probe.close()
        report.append("TARGETS, TIMESTAMP, MULTIPLE, and unsupported-target negotiation")

        control('add', 'text', '--', 'Second jar')
        wait_for(lambda: len(items()) == 2, 'Second sortable jar')
        initial_order = [item['id'] for item in items()]
        time.sleep(.5)
        def drag_first_to_second():
            run(['xdotool', 'mousemove', '--window', window_id, '116', '128'])
            run(['xdotool', 'mousedown', '1']); time.sleep(.06)
            run(['xdotool', 'mousemove', '--window', window_id, '151', '128']); time.sleep(.12)
            run(['xdotool', 'mousemove', '--window', window_id, '274', '128']); time.sleep(.12)

        drag_first_to_second()
        run(['xdotool', 'mouseup', '1']); time.sleep(.4)
        assert [item['id'] for item in items()] == initial_order
        key('Home'); key('ctrl+c')
        assert read('text/plain;charset=utf-8') == original
        report.append('ordinary X11 dragging leaves jar order unchanged')
        run(['xdotool', 'keydown', 'Shift_L']); time.sleep(.06)
        drag_first_to_second()
        run(['xdotool', 'keyup', 'Shift_L']); time.sleep(.1)
        run(['xdotool', 'mousemove', '--window', window_id, '200', '128']); time.sleep(.1)
        run(['xdotool', 'mousemove', '--window', window_id, '274', '128']); time.sleep(.1)
        run(['xdotool', 'mouseup', '1']); time.sleep(.4)
        assert [item['id'] for item in items()] == initial_order
        key('Home'); key('ctrl+c')
        assert read('text/plain;charset=utf-8') == original
        report.append('releasing Shift before the X11 drop cancels sorting')
        run(['xdotool', 'keydown', 'Shift_L']); time.sleep(.06)
        drag_first_to_second()
        run(['xdotool', 'mouseup', '1'])
        run(['xdotool', 'keyup', 'Shift_L'])
        wait_for(lambda: [item['id'] for item in items()] == initial_order[::-1], 'Local X11 drag sorting')
        key('Home'); key('ctrl+c')
        assert read('text/plain;charset=utf-8') == b'Second jar'
        key('End'); key('ctrl+c')
        assert read('text/plain;charset=utf-8') == original
        report.append('local X11 Shift-drag sorting stays local with native drag-out enabled')

        def paste(mime, payload, shortcut="ctrl+v", copied_mime=None, copied_payload=None):
            before = len(items())
            publish(mime, payload)
            key(shortcut)
            wait_for(lambda: len(items()) == before + 1, "Paste did not add exactly one item")
            key("ctrl+c")
            assert read(copied_mime or mime) == (copied_payload if copied_payload is not None else payload), "Roundtrip changed the clipboard bytes"

        large = (b"INCR payload \r\n" * 140000)
        paste("text/plain;charset=utf-8", large)
        report.append("large incoming and outgoing INCR clipboard roundtrip")
        probe = Requestor()
        header = probe.begin(probe.atom("text/plain;charset=utf-8"))
        assert header.property_type == probe.atom("INCR")
        replacement = b"Replacement selection"
        paste("text/plain;charset=utf-8", replacement)
        assert probe.finish_incr(probe.atom("text/plain;charset=utf-8")) == large
        probe.close()
        report.append("active INCR request retains its original bytes after clipboard replacement")

        path = root / "reference #100% текст.txt"
        path.write_bytes(b"Source unchanged\n")
        uri = (path.as_uri() + "\r\n").encode()
        def chunk(name, data):
            return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))
        png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 1, 8, 6, 0, 0, 0))
               + chunk(b"IDAT", zlib.compress(b"\x00\xff\x00\x00\xff\x00\xff\x00\xff")) + chunk(b"IEND", b""))
        jpeg_stream = io.BytesIO()
        Image.new('RGB', (3, 2), (180, 30, 60)).save(jpeg_stream, format='JPEG')
        webp_stream = io.BytesIO()
        Image.new('RGBA', (3, 2), (40, 160, 90, 80)).save(webp_stream, format='WEBP')
        jxl = (PROJECT / 'tests/fixtures/previews/jpeg-xl-alpha.jxl').read_bytes()
        paste('image/jxl', jxl)
        assert items()[-1]['content']['kind'] == 'jxl'
        staged = Path(unquote(urlsplit(read('text/uri-list').decode().strip()).path))
        assert staged.name == 'pantry-image.jxl' and staged.read_bytes() == jxl
        with Image.open(io.BytesIO(read('image/png'))) as fallback:
            assert fallback.size == (3, 2) and fallback.getpixel((0, 0)) == (40, 160, 90, 80)
        report.append('JPEG XL clipboard keeps original bytes and serves a PNG fallback')
        avif = (PROJECT / 'tests/fixtures/previews/avif-alpha-rotated.avif').read_bytes()
        paste('image/avif', avif)
        assert items()[-1]['content']['kind'] == 'avif'
        staged = Path(unquote(urlsplit(read('text/uri-list').decode().strip()).path))
        assert staged.name == 'pantry-image.avif' and staged.read_bytes() == avif
        with Image.open(io.BytesIO(read('image/png'))) as fallback:
            assert fallback.size == (4, 6)
            assert fallback.getpixel((0, 0)) == (255, 0, 0, 255)
            assert fallback.getpixel((0, 5)) == (0, 0, 255, 128)
        report.append('AVIF clipboard keeps original bytes and serves an oriented PNG fallback')
        for name, mime, data in [
            ("URL", "text/uri-list", b"https://example.org/x?q=1#fragment\r\n"),
            ("JPEG", "image/jpeg", jpeg_stream.getvalue()),
            ("WebP", "image/webp", webp_stream.getvalue()),
            ("file", "text/uri-list", uri), ("PNG", "image/png", png),
        ]:
            paste(mime, data, "shift+Insert" if name == "PNG" else "ctrl+v",
                  "text/plain;charset=utf-8" if name == "URL" else None,
                  data.removesuffix(b"\r\n") if name == "URL" else None)
            if name == "URL":
                link_targets = Requestor()
                targets = link_targets.begin(link_targets.atom("TARGETS"))
                assert link_targets.atom("text/uri-list") not in targets.value
                link_targets.close()
            report.append(f"{name} native keyboard paste and clipboard roundtrip")
            if name in ('JPEG', 'WebP'):
                file_uri = read('text/uri-list').decode().strip()
                staged = Path(unquote(urlsplit(file_uri).path))
                assert staged.suffix == ('.jpg' if name == 'JPEG' else '.webp')
                assert staged.read_bytes() == data
                fallback = read('image/png')
                with Image.open(io.BytesIO(fallback)) as pasted, Image.open(io.BytesIO(data)) as source:
                    assert pasted.convert('RGBA').tobytes() == source.convert('RGBA').tobytes()
                report.append(f'{name} clipboard supports PNG-only receivers without changing original bytes')
            if name == "file":
                assert path.read_bytes() == b"Source unchanged\n"
                # Remove only the synthetic fixture after publication to test revalidation.
                path.unlink()
                missing = Requestor()
                assert missing.begin(missing.atom("text/uri-list")) is None
                missing.close()
                path.write_bytes(b"Source unchanged\n")
                key("ctrl+c")
                assert read("text/uri-list") == uri
                report.append("missing reference fails at request time and works again after restoration")
        assert path.read_bytes() == b"Source unchanged\n"
        report.append("file reference transfers preserve the source")

        # Hide the application window without ending its clipboard-owning process.
        run(["xdotool", "windowunmap", window_id])
        assert read("image/png") == png
        run(["xdotool", "windowmap", window_id])
        run(["xdotool", "windowfocus", "--sync", window_id])
        report.append("clipboard owner serves bytes with its X11 window unmapped")

        editor_text = "More text Ж".encode()
        paste("UTF8_STRING", editor_text)
        report.append("Unicode paste works directly on the cupboard without a text editor")

        before = len(items())
        publish("text/plain;charset=utf-8", b"x" * (8 * 1024 * 1024 + 1))
        key("ctrl+v")
        wait_for(lambda: "exceeds its byte limit" in log(), "Oversized offer was not rejected")
        assert len(items()) == before
        report.append("oversized native clipboard offer rejected before shelf insertion")

        # An independent owner advertises INCR but never supplies the data.
        stall_ready = threading.Event()
        def stall():
            peer = Requestor()
            peer.window.set_selection_owner(peer.clipboard, X.CurrentTime)
            peer.connection.sync()
            stall_ready.set()
            try:
                while not stop_staller.is_set():
                    if not peer.connection.pending_events():
                        select.select([peer.connection.fileno()], [], [], 0.1)
                        continue
                    event = peer.connection.next_event()
                    if event.type != X.SelectionRequest:
                        continue
                    prop = event.property or event.target
                    if event.target == peer.atom("TARGETS"):
                        event.requestor.change_property(prop, Xatom.ATOM, 32, [peer.atom("UTF8_STRING")])
                    elif event.target == peer.atom("UTF8_STRING"):
                        event.requestor.change_property(prop, peer.atom("INCR"), 32, [1])
                    else:
                        prop = X.NONE
                    event.requestor.send_event(protocol.event.SelectionNotify(
                        time=event.time, requestor=event.requestor, selection=event.selection,
                        target=event.target, property=prop))
                    peer.connection.flush()
            finally:
                peer.close()
        staller = threading.Thread(target=stall, daemon=True)
        staller.start()
        assert stall_ready.wait(5)
        key("ctrl+v")
        time.sleep(0.3)
        # Wait for ownership before querying it. A request sent to the intentionally
        # stalled previous owner cannot be redirected when the GUI copies.
        copies = log().count("Clipboard offer published")
        key("ctrl+c")
        wait_for(lambda: log().count("Clipboard offer published") > copies,
                 "Copy was blocked by an unfinished paste", seconds=3)
        assert read("UTF8_STRING") == editor_text
        wait_for(lambda: "Clipboard read timed out" in log(), "Stalled owner did not time out", seconds=13)
        stop_staller.set()
        staller.join(timeout=3)
        paste("text/plain;charset=utf-8", b"Recovered after stalled owner")
        report.append("stalled INCR read times out while UI/copy remain usable, then paste recovers")

        closer = display.Display()
        target = closer.create_resource_object("window", int(window_id))
        target.send_event(protocol.event.ClientMessage(window=target,
            client_type=closer.intern_atom("WM_PROTOCOLS"),
            data=(32, [closer.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0])))
        closer.flush()
        time.sleep(.4)
        assert app.poll() is None, "Window close must keep the pantry resident"
        control('quit')
        assert app.wait(timeout=5) == 0
        closer.close()
        report.append("graceful application exit after clipboard transfers")
        (root / "results.json").write_text(json.dumps({"passed": report}, indent=2) + "\n")
        for check in report:
            print("PASS:", check, flush=True)
    finally:
        stop_staller.set()
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        for stream in streams:
            stream.close()


if __name__ == "__main__":
    main()
