#!/usr/bin/env python3
"""Native protocol smoke tests in a private headless Sway instance.

Requires sway, wtype, wl-copy, wl-paste and the input_driver Cargo example.
Uses only synthetic data. Does not connect to the user's compositor or clipboard.
Artifacts stay in the printed /tmp/pantry-native-* directory for inspection.
"""
import argparse
import json
import os
import select
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import tempfile
import time
import zlib

from compositor_session import isolated_environment


def wait_for(predicate, message, seconds=12):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--driver", required=True, type=Path)
    args = parser.parse_args()
    for program in ("sway", "swaymsg", "wtype", "wl-copy", "wl-paste"):
        if not shutil.which(program):
            parser.error(f"Missing test dependency: {program}")
    root = Path(tempfile.mkdtemp(prefix="pantry-native-", dir="/tmp"))
    print(f"Artifacts: {root}", flush=True)
    env = isolated_environment(os.environ, root)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root / "state"), XDG_CONFIG_HOME=str(root / "config"), WLR_BACKENDS="headless",
               WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman",
               LIBGL_ALWAYS_SOFTWARE="1", DBUS_SESSION_BUS_ADDRESS=f"unix:path={root}/unused-bus",
               DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={root}/unused-bus")
    config = root / "sway.conf"
    config.write_text("output HEADLESS-1 resolution 1920x1000\n"
                      "seat seat0 fallback true\nxwayland disable\n"
                      "default_border pixel 0\nfocus_follows_mouse no\n")
    processes = []
    files = []
    report = []

    def start(command, log, **kwargs):
        stream = (root / log).open("w")
        files.append(stream)
        process = subprocess.Popen(command, env=env, stderr=stream,
                                   stdout=stream, **kwargs)
        processes.append(process)
        return process

    def run(command, **kwargs):
        return subprocess.run(command, env=env, check=True, timeout=12,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs).stdout

    def sway(command):
        return json.loads(run(["swaymsg", "-r", command]))

    try:
        start(["sway", "--unsupported-gpu", "-c", str(config)], "sway.log")
        wait_for(lambda: list(root.glob("wayland-*")) and list(root.glob("sway-ipc.*.sock")),
                 "Compositor did not start")
        env["WAYLAND_DISPLAY"] = next(p.name for p in root.glob("wayland-*") if not p.name.endswith(".lock"))
        env["SWAYSOCK"] = str(next(root.glob("sway-ipc.*.sock")))
        start(["wtype", "-s", "600000"], "keyboard.log")
        driver = subprocess.Popen([str(args.driver.resolve())], env=env,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True)
        processes.append(driver)
        def driver_reply():
            assert select.select([driver.stdout], [], [], 10)[0], "Input driver timed out"
            return driver.stdout.readline().strip()
        assert driver_reply() == "ready", "Input driver failed to connect"

        def pointer(command):
            driver.stdin.write(command + "\n")
            driver.stdin.flush()
            assert driver_reply() == "ok", "Input driver failed"
            time.sleep(0.08)

        def click(x, y):
            pointer(f"move {x} {y}")
            pointer("press")
            pointer("release")

        def shortcut(key):
            run(["wtype", "-M", "ctrl", "-k", key, "-m", "ctrl", "-s", "200"])

        original = "First line\r\n  second line\tтекст\n".encode()
        env["WAYLAND_DEBUG"] = "1" # Only synthetic fixture data reaches this connection.
        a = start([str(args.binary.resolve()), "--shelf", "source", "show",
                   "--screenshot", str(root / "shelf.png")], "source.log")
        env.pop("WAYLAND_DEBUG")
        # Keep this independent-process protocol fixture in the controlled
        # resident path; ordinary CLI show now routes to the shared daemon.
        b = start([str(args.binary.resolve()), "--shelf", "target", "show",
                   "--screenshot", str(root / "target.png")], "target.log")
        run([str(args.binary.resolve()), "--shelf", "source", "add", "text", original.decode()])

        def ready(log):
            return "Wayland native transfers ready" in (root / log).read_text()

        wait_for(lambda: ready("source.log") and ready("target.log"), "Native adapter did not initialize")
        def mapped_pids():
            tree = json.loads(run(["swaymsg", "-r", "-t", "get_tree"]))
            def visit(node):
                return ([node.get("pid")] + [pid for child in node.get("nodes", []) + node.get("floating_nodes", []) for pid in visit(child)])
            return visit(tree)
        def window_rect(process):
            tree = json.loads(run(["swaymsg", "-r", "-t", "get_tree"]))
            def visit(node):
                if node.get("pid") == process.pid:
                    return node["rect"]
                return next((found for child in node.get("nodes", []) + node.get("floating_nodes", [])
                             if (found := visit(child)) is not None), None)
            rect = visit(tree)
            assert rect is not None, "Shelf window disappeared"
            return rect
        wait_for(lambda: a.pid in mapped_pids() and b.pid in mapped_pids(), "Windows did not map")
        for process, x in ((a, 20), (b, 980)):
            for command in ("floating enable", "resize set 640 400", f"move position {x} 50"):
                assert sway(f"[pid={process.pid}] {command}")[0]["success"]
        time.sleep(0.4)

        def focus(process):
            assert sway(f"[pid={process.pid}] focus")[0]["success"]
            time.sleep(0.15)

        def copy_and_read(process, mime):
            focus(process)
            shortcut("c")
            time.sleep(0.3)
            return run(["wl-paste", "--no-newline", "--type", mime])

        source_index = 0
        def item_center(index):
            rect = window_rect(a)
            columns = max(1, int((rect["width"] - 2 * 18 + 16) // (128 + 16)))
            return (rect["x"] + 18 + 64 + index % columns * 144,
                    rect["y"] + 40 + 18 + 64 + index // columns * 144)
        def begin_drag():
            focus(a)
            time.sleep(0.6)  # Let a newly imported card reach its grid slot.
            x, y = item_center(source_index)
            pointer(f"move {x} {y}")
            pointer("press")
            pointer(f"move {x + 35} {y}")
            # Keep the physical grab active while the egui drag threshold is crossed.
            time.sleep(0.2)

        def drop_selected():
            before = (root / "target.log").read_text().count("Added ")
            begin_drag()
            pointer("move 1075 135")
            time.sleep(0.2)
            pointer("release")
            wait_for(lambda: (root / "target.log").read_text().count("Added ") == before + 1,
                     "Native drag did not import exactly one item")

        assert copy_and_read(a, "text/plain;charset=utf-8") == original
        report.append("exact UTF-8 / CRLF clipboard export")
        drop_selected()
        assert copy_and_read(b, "text/plain;charset=utf-8") == original
        report.append("text native drag between independent Pantry processes")

        # Pause an accepting receiver before release. A physical drop must stop
        # blocking new gestures. Sway cancels the unfinished old source when a
        # new drag starts; that old cancellation must not reset the new gesture.
        source_log = lambda: (root / "source.log").read_text()
        target_count = lambda: (root / "target.log").read_text().count("Added ")
        dropped = source_log().count(".dnd_drop_performed()")
        started = source_log().count("Native drag started (copy only).")
        added = target_count()
        begin_drag()
        pointer("move 1075 135")
        time.sleep(0.2)
        os.kill(b.pid, signal.SIGSTOP)
        try:
            pointer("release")
            wait_for(lambda: source_log().count(".dnd_drop_performed()") == dropped + 1,
                     "Compositor did not report the physical drop")
            begin_drag()
            pointer("move 950 850") # Keep this new drag held over empty desktop.
            wait_for(lambda: source_log().count("Native drag started (copy only).") == started + 2,
                     "A slow receiver blocked a fresh drag")
        finally:
            os.kill(b.pid, signal.SIGCONT)
        wait_for(lambda: "Import failed:" in (root / "target.log").read_text(),
                 "Cancelled old offer was not rejected by the delayed receiver")
        assert target_count() == added, "Cancelled data must not become a partial item"
        report.append("a pending drop cannot block a fresh drag; cancelled data is not inserted")
        pointer("release")
        wait_for(lambda: "Drag cancelled. The item remains in Pantry." in source_log(),
                 "Empty desktop drop did not cancel the new gesture")
        assert copy_and_read(b, "text/plain;charset=utf-8") == original
        drop_selected()
        assert copy_and_read(b, "text/plain;charset=utf-8") == original
        assert "A drag is already active." not in source_log()
        report.append("old-source cancellation and desktop drops leave subsequent drags usable")

        path = root / "source #100% текст.txt"
        path.write_bytes(b"Original file must remain unchanged.\n")

        def chunk(name, data):
            return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))
        png = (b"\x89PNG\r\n\x1a\n"
               + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 1, 8, 6, 0, 0, 0))
               + chunk(b"IDAT", zlib.compress(b"\x00\xff\x00\x00\xff\x00\xff\x00\xff"))
               + chunk(b"IEND", b""))
        fixtures = [
            ("text", "text/plain;charset=utf-8", b"Clipboard\r\n  exact whitespace\t"),
            ("URL", "text/uri-list", b"https://example.org/a?q=1#fragment\r\n"),
            ("file", "text/uri-list", (path.as_uri() + "\r\n").encode()),
            ("PNG", "image/png", png),
        ]
        for name, mime, payload in fixtures:
            before = (root / "source.log").read_text().count("Added ")
            publisher = start(["wl-copy", "--foreground", "--type", mime],
                              f"clipboard-{name}.log", stdin=subprocess.PIPE)
            publisher.stdin.write(payload)
            publisher.stdin.close()
            def published():
                try:
                    return run(["wl-paste", "--no-newline", "--type", mime]) == payload
                except subprocess.CalledProcessError:
                    return False
            wait_for(published, f"{name} fixture did not publish")
            focus(a)
            shortcut("v")
            wait_for(lambda: (root / "source.log").read_text().count("Added ") == before + 1,
                     f"{name} clipboard import failed")
            source_index += 1
            copied_mime = "text/plain;charset=utf-8" if name == "URL" else mime
            copied_payload = payload.removesuffix(b"\r\n") if name == "URL" else payload
            assert copy_and_read(a, copied_mime) == copied_payload, f"{name} clipboard bytes changed"
            if name == "URL":
                assert b"text/uri-list" not in run(["wl-paste", "--list-types"]).splitlines()
            drop_selected()
            assert copy_and_read(b, copied_mime) == copied_payload, f"{name} drag bytes changed"
            report.append(f"{name} Ctrl+V clipboard import/export and native drag roundtrip")
        assert path.read_bytes() == b"Original file must remain unchanged.\n"
        report.append("source file preserved after all copy transfers")

        # A Pantry target must prefer the private multi-text format over staged
        # text-file URIs, while external file consumers keep those URI offers.
        focus(a)
        rect = window_rect(a)
        pointer(f"move {rect['x'] + 295} {rect['y'] + 195}")
        pointer("press")
        pointer(f"move {rect['x'] + 25} {rect['y'] + 75}")
        pointer("release")
        time.sleep(.3)
        target_manifest = root / "data/ing.ovenl.pantry/target/manifest.json"
        before_group = len(json.loads(target_manifest.read_text())["items"])
        first_x, first_y = item_center(0)
        pointer(f"move {first_x} {first_y}")
        pointer("press")
        pointer(f"move {first_x + 35} {first_y}")
        pointer("move 1075 135")
        pointer("release")
        wait_for(lambda: len(json.loads(target_manifest.read_text())["items"]) == before_group + 2,
                 "Grouped text drag did not import two separate items")
        kinds = [item["content"]["kind"] for item in json.loads(target_manifest.read_text())["items"][-2:]]
        assert kinds == ["text", "text"], kinds
        report.append("multi-text drag between Pantry processes preserves two text items")

        # A hidden owner must still answer another client's request.
        focus(a)
        click(*item_center(4))  # Restore the PNG selection after the grouped text drag.
        shortcut("c")
        sway(f"[pid={a.pid}] move scratchpad")
        assert run(["wl-paste", "--no-newline", "--type", "image/png"]) == png
        report.append("clipboard served while owner is in the compositor scratchpad")
        sway(f"[pid={a.pid}] scratchpad show")

        # Close through the compositor, exercising on_exit and borrowed-display teardown.
        for name, process in (("source", a), ("target", b)):
            run([str(args.binary.resolve()), "--shelf", name, "quit"])
            assert process.wait(timeout=5) == 0
        report.append("clean application exit after native transfers")
        (root / "results.json").write_text(json.dumps({"passed": report}, indent=2) + "\n")
        for check in report:
            print(f"PASS: {check}", flush=True)
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        for stream in files:
            stream.close()


if __name__ == "__main__":
    main()
