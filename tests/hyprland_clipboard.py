#!/usr/bin/env python3
"""Clipboard regression in a private nested Hyprland 0.56+ instance.

Requires a running Wayland desktop for the nested compositor's rendering, Hyprland
with Lua configuration, wl-clipboard, wtype, and the input_driver Cargo example.
The nested window is visible; its clipboard, config, sockets, and test data are
private. No desktop clipboard contents or user configuration are read or changed.
"""
import argparse
import json
import os
from pathlib import Path
import select
import shutil
import signal
import struct
import subprocess
import tempfile
import time
import zlib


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
    parser.add_argument("--hyprland", default="Hyprland")
    parser.add_argument("--before", type=Path, help="Optional old binary: assert both pastes fail before testing the fix")
    args = parser.parse_args()
    for tool in (args.hyprland, "hyprctl", "wl-copy", "wl-paste", "wtype"):
        if not shutil.which(tool):
            parser.error(f"Missing {tool}")
    if not os.environ.get("WAYLAND_DISPLAY"):
        parser.error("A parent Wayland display is required for nested rendering")
    # Hyprland appends its commit/instance ID; keep UNIX socket paths under 108 bytes.
    root = Path(tempfile.mkdtemp(prefix="pantry-hl-", dir="/tmp"))
    print(f"Artifacts: {root}", flush=True)
    env = dict(os.environ)
    parent_display = Path(env["XDG_RUNTIME_DIR"]) / env["WAYLAND_DISPLAY"]
    for key in ("DISPLAY", "WAYLAND_SOCKET", "HYPRLAND_INSTANCE_SIGNATURE", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(key, None)
    env.update(WAYLAND_DISPLAY=str(parent_display), XDG_RUNTIME_DIR=str(root),
               XDG_CONFIG_HOME=str(root / "config"), XDG_CACHE_HOME=str(root / "cache"),
               XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"), HYPRLAND_NO_SD_VARS="1",
               HYPRLAND_NO_SD_NOTIFY="1", AQ_DRM_DEVICES="/dev/null")
    config = root / "hyprland.lua"
    config.write_text('hl.monitor({output = "", mode = "preferred", position = "auto", scale = 1})\n'
                      'hl.config({animations = {enabled = false}, xwayland = {enabled = false}})\n')
    processes, streams, report = [], [], []

    def start(command, log, **kwargs):
        stream = (root / log).open("wb")
        streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream, cwd=root, **kwargs)
        processes.append(process)
        return process

    def run(command):
        result = subprocess.run(command, env=env, capture_output=True, timeout=12)
        assert result.returncode == 0, (command, result.stdout, result.stderr)
        return result.stdout

    def dispatch(expression):
        return run(["hyprctl", "dispatch", expression])

    def key(name):
        run(["wtype", "-M", "ctrl", "-k", name, "-m", "ctrl", "-s", "200"])

    def publish(mime, payload):
        process = start(["wl-copy", "--foreground", "--type", mime],
                        f"clipboard-{len(processes)}.log", stdin=subprocess.PIPE)
        process.stdin.write(payload)
        process.stdin.close()

        def published():
            assert process.poll() is None, "Clipboard fixture exited before publishing"
            result = subprocess.run(["wl-paste", "--no-newline", "--type", mime],
                                    env=env, capture_output=True, timeout=12)
            return result.returncode == 0 and result.stdout == payload

        wait_for(published, "Clipboard fixture did not publish")
        return process

    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 1, 8, 6, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(b"\x00\xff\x00\x00\xff\x00\xff\x00\xff")) + chunk(b"IEND", b""))
    text = "After the image\r\n  exact текст\t".encode()
    fixtures = [("image/png", png), ("text/plain;charset=utf-8", text)]
    try:
        compositor = start([args.hyprland, "--config", str(config)], "compositor.log")
        wait_for(lambda: list(root.glob("wayland-*.lock")) and list((root / "hypr").glob("*/.socket.sock")),
                 "Nested Hyprland did not start")
        env["WAYLAND_DISPLAY"] = next(p.name[:-5] for p in root.glob("wayland-*.lock"))
        env["HYPRLAND_INSTANCE_SIGNATURE"] = next((root / "hypr").glob("*/.socket.sock")).parent.name
        version = json.loads(run(["hyprctl", "-j", "version"]))
        (root / "version.json").write_text(json.dumps(version, indent=2) + "\n")
        assert not run(["hyprctl", "configerrors"]).strip(), "Nested configuration has errors"
        # Disable inherited input only in the private compositor before creating virtual input.
        inherited = json.loads(run(["hyprctl", "-j", "devices"]))
        for device in inherited["mice"] + inherited["keyboards"]:
            assert run(["hyprctl", "eval", "hl.device({name=" + json.dumps(device["name"]) + ",enabled=false})"]).strip() == b"ok"
        start(["wtype", "-s", "600000"], "keyboard.log")
        driver_log = (root / "input-driver.log").open("w")
        streams.append(driver_log)
        driver = subprocess.Popen([str(args.driver.resolve())], env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=driver_log, text=True)
        processes.append(driver)

        def reply():
            assert select.select([driver.stdout], [], [], 10)[0], "Input driver timed out"
            return driver.stdout.readline().strip()

        assert reply() == "ready", (root / "input-driver.log").read_text()

        def pointer(command):
            driver.stdin.write(command + "\n")
            driver.stdin.flush()
            assert reply() == "ok"
            time.sleep(0.08)

        def launch(binary, name):
            # Protocol tracing contains only synthetic fixture data in this instance.
            env["WAYLAND_DEBUG"] = "1"
            command = [str(binary.resolve()), "--screenshot", str(root / f"{name}.png")]
            if name != "before":
                command.append("show")
            app = start(command, name + ".log")
            env.pop("WAYLAND_DEBUG")
            log = lambda: (root / (name + ".log")).read_text()
            wait_for(lambda: "Wayland native transfers ready" in log(), "Adapter did not initialize")
            wait_for(lambda: any(c["pid"] == app.pid for c in json.loads(run(["hyprctl", "-j", "clients"]))),
                     "Pantry window did not map")
            dispatch('hl.dsp.focus({window="pid:' + str(app.pid) + '"})')
            time.sleep(0.2)
            return app, log

        def close(app):
            if args.before is not None and "Resident" not in (root / "before.log").read_text() and app.pid == old_pid:
                dispatch('hl.dsp.window.close({window="pid:' + str(app.pid) + '"})')
            else:
                run([str(args.binary.resolve()), "quit"])
            assert app.wait(timeout=5) == 0

        if args.before:
            app, log = launch(args.before, "before")
            for mime, payload in fixtures:
                publish(mime, payload)
                key("v")
            wait_for(lambda: log().count("The clipboard is empty or unavailable.") == 2,
                     "Old binary did not reproduce both reported failures")
            assert "Added " not in log()
            old_pid = app.pid
            close(app)
            report.append("old binary reproduces image and text clipboard failures")

        # Test the clipboard being populated before the app is launched as well.
        publish(*fixtures[0])
        app, log = launch(args.binary, "after")

        def count():
            return log().count("Added ")

        def copy(mime, expected):
            key("c")
            assert run(["wl-paste", "--no-newline", "--type", mime]) == expected

        wait_for(lambda: "Hyprland shelf is floating and always on top" in log(), "Shelf window integration failed")
        window = next(c for c in json.loads(run(["hyprctl", "-j", "clients"])) if c["pid"] == app.pid)
        assert window['floating'] and window['pinned'] and not window['xwayland'], window
        assert window['size'] == [640, 400], window
        (root / 'shelf-window.json').write_text(json.dumps(window, indent=2))
        report.append("shelf floats and is pinned above ordinary windows without a compositor rule or XWayland")
        monitor = next(m for m in json.loads(run(["hyprctl", "-j", "monitors"])) if m["id"] == window["monitor"])
        key("v")
        wait_for(lambda: count() == 1, "Paste shortcut did not import the existing image")
        copy(*fixtures[0])
        report.append("Paste shortcut imports an image copied before launch; exact PNG roundtrip")
        publish(*fixtures[1])
        time.sleep(0.3)
        assert count() == 1, "Clipboard changes must not capture shelf items"
        key("v")
        wait_for(lambda: count() == 2, "Text paste after image did not add one item")
        copy(*fixtures[1])
        report.append("Ctrl+V after the image imports exact UTF-8/CRLF text once")
        key("v")
        wait_for(lambda: count() == 3, "A second explicit paste did not work")
        report.append("repeated explicit paste works without background clipboard capture")

        for mime, payload, error in [
            ("application/x-pantry-unsupported", b"unsupported", "No supported clipboard format"),
            ("text/plain;charset=utf-8", b"x" * (8 * 1024 * 1024 + 1), "Transfer exceeds byte limit"),
        ]:
            before = count()
            publish(mime, payload)
            key("v")
            wait_for(lambda: error in log(), "Invalid offer was not rejected")
            assert count() == before
        report.append("unsupported and oversized core offers fail without insertion")
        run(["wl-copy", "clear"])
        key("v")
        wait_for(lambda: "The clipboard is empty." in log(), "Empty clipboard was not distinguished")
        assert count() == 3
        report.append("a truly empty clipboard gets the correct error")
        publish(*fixtures[0])
        key("v")
        wait_for(lambda: count() == 4, "Paste failed after rejected offers")
        copy(*fixtures[0])
        report.append("image paste recovers after empty and rejected offers")

        def click(x, y):
            pointer(f'move {window["at"][0] + x} {window["at"][1] + y} {monitor["width"]} {monitor["height"]}')
            pointer("press")
            pointer("release")

        # Recreate the native window while keeping this process's clipboard owner.
        for _ in range(2):
            run([str(args.binary.resolve()), "hide"])
            wait_for(lambda: not any(c["pid"] == app.pid for c in json.loads(run(["hyprctl", "-j", "clients"]))), "Resident hide did not unmap on Hyprland")
            assert app.poll() is None
            assert run(["wl-paste", "--no-newline", "--type", "image/png"]) == png
            run([str(args.binary.resolve()), "toggle"])
            wait_for(lambda: any(c["pid"] == app.pid for c in json.loads(run(["hyprctl", "-j", "clients"]))), "Resident toggle did not remap on Hyprland")
            dispatch('hl.dsp.focus({window="pid:' + str(app.pid) + '"})')
            time.sleep(.3)
            copy("image/png", png)
        report.append("two native Hyprland hide/show cycles retain PNG items and hidden clipboard ownership")

        trace = log()
        assert '"ext_data_control_manager_v1"' in trace
        requests = sum("ext_data_control_manager_v1#" in line and ".get_data_device(" in line
                       for line in trace.splitlines())
        releases = sum("ext_data_control_device_v1#" in line and ".destroy()" in line
                       for line in trace.splitlines())
        assert requests == releases == 1, (requests, releases)
        report.append("core offers serve populated clipboard; empty fallback query releases its device")
        close(app)
        report.append("clean application shutdown after clipboard transfers")
        dispatch("hl.dsp.exit()")
        assert compositor.wait(timeout=5) == 0
        (root / "results.json").write_text(json.dumps({"passed": report}, indent=2) + "\n")
        for result in report:
            print("PASS:", result, flush=True)
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        for stream in streams:
            stream.close()


if __name__ == "__main__":
    main()
