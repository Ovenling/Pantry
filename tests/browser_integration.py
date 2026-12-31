"""Exercise framed browser imports through a private Pantry session."""

import argparse
import base64
import fcntl
import json
import os
from pathlib import Path
import select
import signal
import socket
import struct
import subprocess
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import zlib


def png_chunk(kind, data):
    return (struct.pack("!I", len(data)) + kind + data
            + struct.pack("!I", zlib.crc32(kind + data)))


PNG = (b"\x89PNG\r\n\x1a\n"
       + png_chunk(b"IHDR", struct.pack("!2I5B", 1, 1, 8, 6, 0, 0, 0))
       + png_chunk(b"IDAT", zlib.compress(bytes([0, 50, 100, 150, 255])))
       + png_chunk(b"IEND", b""))
SAVED = {"version": 2, "status": "saved"}


class Images(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/photo?variant=1")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if self.path == "/held":
            self.server.entered.set()
            if not self.server.release.wait(10):
                return
        body = PNG if self.path in {"/photo?variant=1", "/held"} else b"not an image"
        # Daemon shutdown may disconnect a held download before release.
        with suppress(BrokenPipeError, ConnectionResetError):
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    def log_message(self, *_):
        pass


def wait_for(predicate, description):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.025)
    raise AssertionError(description)


def unconfirmed_daemon(daemon, send):
    # Admission alone is not a committed save. Do not replay the request.
    with daemon.with_suffix(".lock").open("a+b") as lock, socket.socket(socket.AF_UNIX) as listener:
        fcntl.flock(lock, fcntl.LOCK_EX)
        listener.bind(str(daemon))
        listener.listen(1)
        listener.settimeout(5)

        def receive():
            with listener.accept()[0] as stream:
                stream.settimeout(5)
                with stream.makefile("rb") as input_stream:
                    request = json.load(input_stream)
                assert request["operation"] == "SaveBrowserItem"
                stream.sendall(b"OK browser-import")

        try:
            with ThreadPoolExecutor(max_workers=1) as worker:
                exchange = worker.submit(receive)
                assert send()["code"] == "uncertain-result"
                exchange.result(timeout=5)
        finally:
            daemon.unlink()


def run(binary, host, root):
    env = dict(os.environ)
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_SESSION_BUS_ADDRESS",
                "HYPRLAND_INSTANCE_SIGNATURE", "SWAYSOCK", "XAUTHORITY"):
        env.pop(key, None)
    (root / "runtime").mkdir(mode=0o700)
    env.update(HOME=str(root), XDG_RUNTIME_DIR=str(root / "runtime"),
               XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"), XDG_CONFIG_HOME=str(root / "config"),
               XDG_CURRENT_DESKTOP="X11", LIBGL_ALWAYS_SOFTWARE="1", NO_PROXY="127.0.0.1")
    command = [host] if host else [binary, "browser-request"]
    daemon = root / "runtime/ing.ovenl.pantry/.daemon.sock"

    def request(operation, version=2, **fields):
        data = json.dumps(dict(version=version, operation=operation, **fields)).encode()
        with subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, start_new_session=True) as process:
            try:
                stdout, stderr = process.communicate(struct.pack("=I", len(data)) + data, timeout=45)
            finally:
                # Firefox closes the native host's process group after the reply.
                try:
                    os.killpg(process.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            assert process.returncode == 0, stderr.decode(errors="replace")
        assert len(stdout) >= 4, stdout
        size, = struct.unpack("=I", stdout[:4])
        assert len(stdout) == size + 4, stdout
        return json.loads(stdout[4:])

    def add(item, shelf=None):
        return request("import", shelf=shelf, item=item)

    def pantry(*args):
        return subprocess.run([binary, *args], env=env, check=True, capture_output=True, timeout=12)

    def items(shelf):
        manifest = root / "data/ing.ovenl.pantry" / shelf / "manifest.json"
        return json.loads(manifest.read_text())["items"] if manifest.exists() else []

    assert request("list-shelves") == {"version": 2, "status": "ok", "shelves": []}
    note = {"kind": "text", "text": "https://example.org/selected"}
    assert add(note, "Missing") == {"version": 2, "status": "error", "code": "missing-shelf"}
    assert request("import", version=1, item=note)["code"] == "incompatible-version"
    assert add({"kind": "link", "url": "file:///tmp/test"})["code"] == "unsupported-url"
    assert not daemon.exists(), "discovery or validation started the daemon"
    unconfirmed_daemon(daemon, lambda: add(note))

    with ThreadingHTTPServer(("127.0.0.1", 0), Images) as server, subprocess.Popen(
        ["Xvfb", "-displayfd", "1", "-screen", "0", "1280x720x24", "-nolisten", "tcp"],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env,
    ) as display:
        server.entered = threading.Event()
        server.release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            assert select.select([display.stdout], [], [], 5)[0], "Xvfb did not become ready"
            env["DISPLAY"] = ":" + str(int(display.stdout.readline()))
            assert add(note) == SAVED
            wait_for(lambda: len(items("Main Shelf")) == 1, "default import did not persist")
            assert items("Main Shelf")[0]["content"]["kind"] == "text"
            assert daemon.exists(), "on-demand daemon did not outlive the browser request"
            pantry("--shelf", "Work", "new", "--background")
            pantry("--shelf", "Work", "config", "set", "imports.avoid_duplicates", "true")
            pantry("--stop-daemon")
            wait_for(lambda: not daemon.exists(), "daemon did not stop")
            assert request("list-shelves")["shelves"] == ["Main Shelf", "Work"]
            assert not daemon.exists(), "listing saved shelves restarted the daemon"

            source = f"http://127.0.0.1:{server.server_port}/redirect#original"
            link = {"kind": "link", "url": source}
            assert add(link, "Work") == SAVED
            assert [item["content"]["kind"] for item in items("Work")] == ["link"]
            assert add(link, "Work") == SAVED
            assert len(items("Work")) == 1, "confirmed duplicate was inserted again"
            assert add({"kind": "image-url", "url": source}, "Work") == SAVED
            wait_for(lambda: len(items("Work")) == 2, "link and image did not persist")
            assert [item["content"]["kind"] for item in items("Work")] == ["link", "linked_image"]
            objects = root / "data/ing.ovenl.pantry/Work/objects"
            assert {file.read_bytes() for file in objects.iterdir()} == {PNG, source.encode()}

            held = {"kind": "image-url", "url": f"http://127.0.0.1:{server.server_port}/held"}
            broken = {"kind": "image-url", "url": f"http://127.0.0.1:{server.server_port}/broken"}
            with ThreadPoolExecutor(max_workers=1) as worker:
                image = worker.submit(add, held, "Work")
                try:
                    assert server.entered.wait(5), "Pantry did not start the image request"
                    assert not image.done(), "Pantry confirmed the image before receiving it"
                    assert add(link, "Work") == SAVED, "image blocked other saves"
                    assert add(broken, "Work")["code"] == "busy"
                finally:
                    server.release.set()
                assert image.result(timeout=5) == SAVED
            assert [item["content"]["kind"] for item in items("Work")] == [
                "link", "linked_image", "linked_image"]
            assert add(broken, "Work") == {
                "version": 2, "status": "error", "code": "image-failed"}
            assert len(items("Work")) == 3, "broken image left an item behind"

            manifest = objects.parent / "manifest.json"
            backup = manifest.with_suffix(".backup")
            manifest.rename(backup)
            manifest.mkdir()
            try:
                assert add(note, "Work") == {
                    "version": 2, "status": "error", "code": "save-failed"}
            finally:
                manifest.rmdir()
                backup.rename(manifest)
            assert len(items("Work")) == 3, "failed save changed the manifest"

            server.entered.clear()
            server.release.clear()
            with ThreadPoolExecutor(max_workers=1) as worker:
                image = worker.submit(add, held, "Work")
                try:
                    assert server.entered.wait(5), "Pantry did not start the image request"
                    pantry("--stop-daemon")
                    assert image.result(timeout=5) == {
                        "version": 2, "status": "error", "code": "cancelled"}
                finally:
                    server.release.set()
            wait_for(lambda: not daemon.exists(), "daemon did not stop before shelf deletion")
            assert len(items("Work")) == 3, "shutdown admitted an unfinished download"
            if host:
                # Preserve the original even when the source cannot be downloaded.
                original = PNG[:-12] + png_chunk(b"tEXt", b"Comment\0" + b"x" * 400000) + PNG[-12:]
                url = "https://example.invalid/private.png"
                header = {"operation": "import", "version": 2, "shelf": "Work",
                          "item": {"kind": "image-bytes", "size": len(original), "url": url}}

                def frame(value):
                    data = json.dumps(value).encode()
                    return struct.pack("=I", len(data)) + data

                chunks = [original[i:i+393216] for i in range(0, len(original), 393216)]
                wire = frame(header) + b"".join(frame(base64.b64encode(c).decode()) for c in chunks)
                data = subprocess.run(command, env=env, input=wire, capture_output=True,
                                      timeout=45, check=True).stdout
                for expected in ({"offset": 0}, {"offset": 393216}, SAVED):
                    size, = struct.unpack("=I", data[:4])
                    assert json.loads(data[4:4+size]) == expected
                    data = data[4+size:]
                assert not data
                assert len(items("Work")) == 4
                assert {original, url.encode()} <= {file.read_bytes() for file in objects.iterdir()}
                pantry("--stop-daemon")
                wait_for(lambda: not daemon.exists(), "daemon did not stop after byte import")
            pantry("clear", "--accept-clear", "Work")
            assert add(note, "Work")["code"] == "missing-shelf"
            assert not (root / "data/ing.ovenl.pantry/Work").exists()
            assert len(items("Main Shelf")) == 1, "missing destination fell back to Main Shelf"
        finally:
            try:
                if daemon.exists():
                    pantry("--stop-daemon")
                    wait_for(lambda: not daemon.exists(), "daemon did not stop at cleanup")
            finally:
                server.shutdown()
                display.terminate()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--host", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pantry-browser-") as directory:
        run(args.binary.resolve(), args.host.resolve() if args.host else None, Path(directory))
    print("Browser import persistence, failures, shutdown, and unconfirmed replies passed")
