"""Exercise one daemon owning several Wayland shelf windows and stores."""

import argparse
import json
import os
import struct
import zlib
from pathlib import Path
import subprocess
import tempfile
import time


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", required=True, type=Path)
binary = str(parser.parse_args().binary.resolve())
root = Path(tempfile.mkdtemp(prefix="pantry-shared-daemon-", dir="/tmp"))
env = dict(os.environ)
for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS", "HYPRLAND_INSTANCE_SIGNATURE"):
    env.pop(key, None)
env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"),
           XDG_CONFIG_HOME=str(root / "config"), XDG_CONFIG_DIRS=str(root / "system-config"),
           XDG_CURRENT_DESKTOP="sway",
           WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman",
           LIBGL_ALWAYS_SOFTWARE="1")
config = root / "sway.conf"
config.write_text("output HEADLESS-1 resolution 1600x1100\nxwayland disable\n")
processes = []
logs = []


def start(command, name):
    log = (root / name).open("w")
    logs.append(log)
    process = subprocess.Popen(command, env=env, stdout=log, stderr=log)
    processes.append(process)
    return process


def run(command, payload=None):
    return subprocess.run(command, input=payload, env=env, timeout=15, check=True,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout


def wait(predicate, label, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(label)


def windows():
    tree = json.loads(run(["swaymsg", "-r", "-t", "get_tree"]))
    def visit(node):
        found = [node] if node.get("app_id") == "ing.ovenl.pantry" else []
        for child in node.get("nodes", []) + node.get("floating_nodes", []):
            found.extend(visit(child))
        return found
    return visit(tree)


try:
    start(["sway", "--unsupported-gpu", "-c", str(config)], "sway.log")
    wait(lambda: list(root.glob("wayland-*")) and list(root.glob("sway-ipc.*.sock")), "Sway ready")
    env["WAYLAND_DISPLAY"] = next(p.name for p in root.glob("wayland-*") if not p.name.endswith(".lock"))
    env["SWAYSOCK"] = str(next(root.glob("sway-ipc.*.sock")))
    daemon = start([binary, "--daemon", "--managed-shelf", "First", "--managed-shelf", "Second"], "daemon.log")
    wait(lambda: (root / "ing.ovenl.pantry" / "First.sock").exists() and (root / "ing.ovenl.pantry" / "Second.sock").exists(), "managed shelves ready")
    assert not windows(), "managed shelves should start hidden"
    run([binary, "--shelf", "First", "show"])
    run([binary, "--shelf", "Second", "show"])
    wait(lambda: len(windows()) == 2, "two windows did not appear")
    assert {window["pid"] for window in windows()} == {daemon.pid}, "windows must share daemon PID"
    for _ in range(8):
        run([binary, "--shelf", "First", "toggle"])
        run([binary, "--shelf", "Second", "toggle"])
        wait(lambda: len(windows()) == 0, "rapid toggles did not hide both windows")
        run([binary, "--shelf", "First", "toggle"])
        run([binary, "--shelf", "Second", "toggle"])
        wait(lambda: len(windows()) == 2, "rapid toggles did not reopen both windows")
        assert daemon.poll() is None, "daemon stopped during rapid toggles"
    run([binary, "--shelf", "First", "add", "text", "--background", "First note"])
    run([binary, "--shelf", "Second", "add", "text", "--background", "Second note"])
    first_manifest = root / "data" / "ing.ovenl.pantry" / "First" / "manifest.json"
    second_manifest = root / "data" / "ing.ovenl.pantry" / "Second" / "manifest.json"
    wait(lambda: first_manifest.exists() and len(json.loads(first_manifest.read_text())["items"]) == 1,
         "first shelf did not save its item")
    wait(lambda: second_manifest.exists() and len(json.loads(second_manifest.read_text())["items"]) == 1,
         "second shelf did not save its item")
    assert first_manifest.read_text() != second_manifest.read_text(), "shelf data was mixed"

    def png_chunk(kind, data):
        return struct.pack("!I", len(data)) + kind + data + struct.pack("!I", zlib.crc32(kind + data))

    png = (b"\x89PNG\r\n\x1a\n"
           + png_chunk(b"IHDR", struct.pack("!2I5B", 1, 1, 8, 6, 0, 0, 0))
           + png_chunk(b"IDAT", zlib.compress(bytes([0, 220, 30, 40, 255])))
           + png_chunk(b"IEND", b""))
    expected_items = 1
    for visible in (False, True):
        run([binary, "--shelf", "First", "show" if visible else "hide"])
        expected_windows = 2 if visible else 1
        wait(lambda: len(windows()) == expected_windows, "initial import visibility")
        window_names = {window["name"] for window in windows()}
        for flags, payload in [
            (["add", "--background"], png),
            (["add", "--background"], b"Piped note without a visibility change"),
            (["add", "--background", "text", "--", "https://example.com/menu"], None),
        ]:
            run([binary, "--shelf", "First", *flags], payload)
            expected_items += 1
            wait(lambda: len(json.loads(first_manifest.read_text())["items"]) == expected_items,
                 "background import did not persist")
            assert {window["name"] for window in windows()} == window_names, (
                f"background import changed visibility: {visible=}, {flags=}")

    run([binary, "--shelf", "First", "hide"])
    wait(lambda: len(windows()) == 1, "first window did not hide")
    run([binary, "--shelf", "First", "show"])
    wait(lambda: len(windows()) == 2, "first window did not reopen")
    run([binary, "--shelf", "Third", "new"])
    wait(lambda: len(windows()) == 3, "on-demand third window did not appear")
    assert {window["pid"] for window in windows()} == {daemon.pid}, "third window must share daemon PID"
    run([binary, "--shelf", "Third", "quit"])
    wait(lambda: len(windows()) == 2, "third window did not quit")
    assert daemon.poll() is None, "daemon exited after a shelf quit"
    run([binary, "--stop-daemon"])
    wait(lambda: daemon.poll() is not None, "daemon did not stop")
    run([binary, "--shelf", "OnDemand", "show"])
    wait(lambda: len(windows()) == 1, "on-demand daemon did not show a window")
    on_demand_pid = windows()[0]["pid"]
    assert on_demand_pid != daemon.pid, "on-demand launch reused stopped daemon"
    run([binary, "--all", "show"])
    wait(lambda: len(windows()) == 4, "--all show did not open every saved shelf")
    assert {window["pid"] for window in windows()} == {on_demand_pid}
    run([binary, "--all", "hide"])
    wait(lambda: not windows(), "--all hide left a window mapped")
    run([binary, "--all", "quit"])
    wait(lambda: not list((root / "ing.ovenl.pantry").glob("[!.]*.sock")), "--all quit left a shelf resident")
    run([binary, "clear", "Third", "--accept-clear"])
    assert not (root / "data" / "ing.ovenl.pantry" / "Third").exists(), "clear did not remove a stopped shelf"
    run([binary, "--stop-daemon"])
    wait(lambda: not windows(), "on-demand daemon did not stop")
    print("PASS: shared PID, independent saves, background image/text visibility, hide/reopen/quit, on-demand launch, --all, clear, and stop")
finally:
    print("Artifacts:", root, flush=True)
    for process in reversed(processes):
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
    for log in logs:
        log.close()
