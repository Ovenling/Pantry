#!/usr/bin/env python3
"""Drag recovery against an independent XWayland target in private Hyprland.

The target deliberately omits XdndFinished, like a destination that loses a drop.
Only synthetic data and the nested compositor's clipboard/input are used.
Run inside a Wayland session with Hyprland 0.56+ and the devenv native-tests profile.
The private compositor disables inherited input devices before creating
fixture-only virtual input devices. The small receiver is placed clear of Pantry.
"""
import argparse
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time


def wait_for(predicate, message, seconds=12):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(message)


def target(root):
    from Xlib import X, display, error, protocol
    assert str(root).startswith("/tmp/pantry-hl-")
    assert os.environ["XDG_RUNTIME_DIR"] == str(root)
    (root / "target.pid").write_text(str(os.getpid()))
    connection = display.Display()
    atom = connection.intern_atom
    window = connection.screen().root.create_window(
        0, 0, 320, 320, 0, connection.screen().root_depth, X.InputOutput,
        X.CopyFromParent, background_pixel=0x355C45,
        event_mask=X.StructureNotifyMask | X.PropertyChangeMask)
    window.set_wm_name("Pantry drag recovery fixture")
    window.set_wm_class("pantry-drag-target", "pantry-drag-target")
    window.change_property(atom("_NET_WM_PID"), atom("CARDINAL"), 32, [os.getpid()])
    window.change_property(atom("XdndAware"), atom("ATOM"), 32, [5])
    window.map()
    connection.flush()
    print("ready", flush=True)
    source = None
    drops = 0
    while True:
        try:
            event = connection.next_event()
        except error.ConnectionClosedError:
            return # The private compositor is shutting down.
        if event.type == X.ClientMessage:
            data = event.data[1]
            if event.client_type == atom("XdndEnter"):
                source = connection.create_resource_object("window", data[0])
            elif event.client_type == atom("XdndPosition") and source is not None:
                accepts = not (root / 'reject-drops').exists()
                source.send_event(protocol.event.ClientMessage(
                    window=source.id, client_type=atom("XdndStatus"),
                    data=(32, [window.id, int(accepts), 0, 0, atom("XdndActionCopy") if accepts else 0])))
                connection.flush()
            elif event.client_type == atom("XdndDrop"):
                if (root / 'reject-drops').exists():
                    print('rejected drop', flush=True)
                    continue
                drops += 1
                # Read bytes, but deliberately never send XdndFinished.
                window.convert_selection(atom("XdndSelection"), atom("text/plain;charset=utf-8"),
                                         atom("PANTRY_DROP"), data[2] or X.CurrentTime)
                connection.flush()
                print(f"drop {drops}", flush=True)
        elif event.type == X.SelectionNotify:
            if event.property:
                value = window.get_full_property(event.property, X.AnyPropertyType)
                assert value.format == 8, "Fixture expects a small, non-INCR text transfer"
                (root / f"drop-{drops}.bin").write_bytes(bytes(value.value))
                print(f"read {drops}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--driver", type=Path)
    parser.add_argument("--hyprland", default="Hyprland")
    parser.add_argument("--expect-stuck", action="store_true", help="Verify the old binary reproduces the bug")
    parser.add_argument("--target", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.target:
        target(args.target)
        return
    if not args.binary or not args.driver:
        parser.error("--binary and --driver are required")
    if not os.environ.get("WAYLAND_DISPLAY"):
        parser.error("Run from a Wayland session for the nested compositor")
    for tool in (args.hyprland, "hyprctl", "wtype", "wl-paste"):
        if not shutil.which(tool):
            parser.error(f"Missing {tool}")
    root = Path(tempfile.mkdtemp(prefix="pantry-hl-", dir="/tmp"))
    print(f"Artifacts: {root}", flush=True)
    env = dict(os.environ)
    parent_display = Path(env["XDG_RUNTIME_DIR"]) / env["WAYLAND_DISPLAY"]
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "HYPRLAND_INSTANCE_SIGNATURE", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(key, None)
    env.update(WAYLAND_DISPLAY=str(parent_display), XDG_RUNTIME_DIR=str(root),
               XDG_CONFIG_HOME=str(root / "config"), XDG_CACHE_HOME=str(root / "cache"),
               XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"), HYPRLAND_NO_SD_VARS="1",
               HYPRLAND_NO_SD_NOTIFY="1", AQ_DRM_DEVICES="/dev/null")
    config = root / "hyprland.lua"
    config.write_text('hl.monitor({output="", mode="preferred", position="auto", scale=1})\n'
                      'hl.config({animations={enabled=false}})\n'
                      'hl.window_rule({match={class="ing.ovenl.pantry"}, float=true, move="20 60"})\n'
                      'hl.window_rule({match={class="pantry-drag-target"}, float=true, size="120 120", move="20 20"})\n')
    processes, streams, report = [], [], []

    def start(command, log, **kwargs):
        stream = (root / log).open("w")
        streams.append(stream)
        process = subprocess.Popen(command, env=env, stdout=stream, stderr=stream, cwd=root, **kwargs)
        processes.append(process)
        return process

    def run(command):
        return subprocess.run(command, env=env, capture_output=True, check=True, timeout=12).stdout

    def dispatch(expression):
        result = run(["hyprctl", "dispatch", expression])
        assert result.strip() == b"ok", result

    def clients():
        return json.loads(run(["hyprctl", "-j", "clients"]))

    def log():
        return (root / "source.log").read_text()

    try:
        compositor = start([args.hyprland, "--config", str(config)], "compositor.log")
        wait_for(lambda: list(root.glob("wayland-*.lock")) and list((root / "hypr").glob("*/.socket.sock")),
                 "Nested Hyprland did not start")
        env["WAYLAND_DISPLAY"] = next(p.name[:-5] for p in root.glob("wayland-*.lock"))
        env["HYPRLAND_INSTANCE_SIGNATURE"] = next((root / "hypr").glob("*/.socket.sock")).parent.name
        (root / "version.json").write_bytes(run(["hyprctl", "-j", "version"]))
        assert not run(["hyprctl", "configerrors"]).strip()
        # Only change this private compositor, never the parent desktop. Disable
        # inherited input before introducing our independent virtual devices.
        inherited = json.loads(run(["hyprctl", "-j", "devices"]))
        (root / "inherited-devices.json").write_text(json.dumps(inherited, indent=2))
        for device in inherited["mice"] + inherited["keyboards"]:
            result = run(["hyprctl", "eval", "hl.device({name=" + json.dumps(device["name"]) + ",enabled=false})"])
            assert result.strip() == b"ok", result
        start(["wtype", "-s", "600000"], "keyboard.log")
        driver = subprocess.Popen([str(args.driver.resolve())], env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        processes.append(driver)

        def reply():
            assert select.select([driver.stdout], [], [], 10)[0], "Input driver timed out"
            return driver.stdout.readline().strip()

        assert reply() == "ready"

        def pointer(command):
            driver.stdin.write(command + "\n")
            driver.stdin.flush()
            assert reply() == "ok"
            time.sleep(0.1)

        # Hyprland supplies its own XWayland DISPLAY to this child. The parent
        # desktop's DISPLAY is never used. Every argument is shell-quoted.
        command = shlex.join([sys.executable, str(Path(__file__).resolve()), "--target", str(root)])
        command += " > " + shlex.quote(str(root / "target.log")) + " 2>&1"
        dispatch("hl.dsp.exec_cmd(" + json.dumps(command) + ")")
        wait_for(lambda: any(c["class"] == "pantry-drag-target" for c in clients()),
                 "XWayland target did not map")
        original = "Drag recovery\r\n  exact текст\t".encode()
        env["WAYLAND_DEBUG"] = "1"
        app = start([str(args.binary.resolve()), "--text", original.decode()], "source.log")
        env.pop("WAYLAND_DEBUG")
        wait_for(lambda: "Wayland native transfers ready" in log(), "Adapter did not initialize")
        wait_for(lambda: any(c["pid"] == app.pid for c in clients()), "Pantry did not map")
        window = next(c for c in clients() if c["pid"] == app.pid)
        destination = next(c for c in clients() if c["class"] == "pantry-drag-target")
        assert destination["xwayland"]
        monitor = next(m for m in json.loads(run(["hyprctl", "-j", "monitors"])) if m["id"] == window["monitor"])
        if monitor["width"] - (window["at"][0] + window["size"][0]) >= 140:
            target_at = [monitor["width"] - 140, 60]
        else:
            target_at = [20, monitor["height"] - 140]
            assert target_at[1] >= window["at"][1] + window["size"][1], "Nested desktop has no room beside or below Pantry"
        dispatch('hl.dsp.window.move({window="class:pantry-drag-target",x=' + str(target_at[0]) + ',y=' + str(target_at[1]) + ',relative=false})')
        destination = next(c for c in clients() if c["class"] == "pantry-drag-target")
        assert destination["size"] == [120, 120]
        (root / "windows.json").write_text(json.dumps([window, destination, monitor], indent=2))

        def move(x, y):
            monitor.update(next(m for m in json.loads(run(["hyprctl", "-j", "monitors"])) if m["id"] == window["monitor"]))
            pointer(f'move {int(x)} {int(y)} {monitor["width"]} {monitor["height"]}')

        def focus():
            dispatch('hl.dsp.focus({window="pid:' + str(app.pid) + '"})')
            time.sleep(0.2)

        def drag(drop=None):
            focus()
            x, y = (140, 280) if args.expect_stuck else (82, 122)
            move(window["at"][0] + x, window["at"][1] + y)
            pointer("press")
            move(window["at"][0] + x + 35, window["at"][1] + y)
            time.sleep(0.2)
            move(*(drop or (destination["at"][0] + 60, destination["at"][1] + 60)))
            pointer("release")

        drag()
        wait_for(lambda: (root / "drop-1.bin").is_file(), "First drag did not reach the target")
        assert (root / "drop-1.bin").read_bytes() == original
        report.append("initial XWayland drop preserves exact text bytes")
        assert "Native copy transfer finished." not in log(), "Fixture must omit completion"
        assert ".dnd_drop_performed()" not in log(), "Fixture must exercise a missing physical-drop notification"
        if args.expect_stuck:
            # The old UI can also retain a mouse-down state. Clear that with a
            # normal click so the next native request isolates the adapter bug.
            focus()
            move(window["at"][0] + 400, window["at"][1] + 650)
            pointer("press")
            pointer("release")
        drag()
        if args.expect_stuck:
            wait_for(lambda: "A drag is already active." in log(), "Old binary did not reproduce the stuck drag")
            assert not (root / "drop-2.bin").exists()
            report.append("old binary reproduces a stuck drag after missing XdndFinished")
        else:
            wait_for(lambda: (root / "drop-2.bin").is_file(), "New drag was blocked by the unfinished previous drop")
            assert (root / "drop-2.bin").read_bytes() == original
            assert "A drag is already active." not in log()
            report.append("a fresh drag succeeds when the prior receiver never finishes")
            drag()
            wait_for(lambda: (root / "drop-3.bin").is_file(), "Repeated drag recovery failed")
            assert (root / "drop-3.bin").read_bytes() == original
            report.append("repeated missing-completion drops preserve exact bytes")
            cancelled = log().count("Drag cancelled. The item remains in Pantry.")
            drag((monitor["width"] - 15, monitor["height"] - 15))
            wait_for(lambda: log().count("Drag cancelled. The item remains in Pantry.") == cancelled + 1,
                     "Empty desktop drop did not cancel")
            focus()
            run(["wtype", "-M", "ctrl", "-k", "c", "-m", "ctrl", "-s", "200"])
            assert run(["wl-paste", "--no-newline", "--type", "text/plain;charset=utf-8"]) == original
            report.append("cancellation keeps the shelf item and clipboard usable")
            wait_for(lambda: "A drop target did not finish within 10 seconds." in log(),
                     "Unfinished offers did not expire", seconds=13)
            def drag_sources_destroyed():
                trace = log().splitlines()
                starts = sum(".start_drag(" in line for line in trace)
                destroys = sum("wl_data_source#" in line and ".destroy()" in line for line in trace)
                return starts == destroys == 4
            wait_for(drag_sources_destroyed, "Old drag source objects were not released")
            assert "A drag is already active." not in log()
            report.append("all unfinished drag offers are released within the retention limit")
            drag()
            wait_for(lambda: (root / "drop-4.bin").is_file(), "Drag failed after expired-offer cleanup")
            assert (root / "drop-4.bin").read_bytes() == original
            report.append("a new drag succeeds after expired-offer cleanup")
            added = log().count("Added ")
            drag((window["at"][0] + 360, window["at"][1] + 128))
            time.sleep(0.4)
            assert log().count("Added ") == added, "A self-drop duplicated the shelf item"
            drag()
            wait_for(lambda: (root / "drop-5.bin").is_file(), "A self-drop blocked the next drag")
            assert (root / "drop-5.bin").read_bytes() == original
            report.append("self-drop leaves the shelf unchanged and the next external drag usable")
            (root / 'reject-drops').write_text('Reject XDND status explicitly.\n')
            before = log().count('Native drag started')
            drag()
            wait_for(lambda: log().count('Native drag started') == before + 1, 'Rejected drag did not start')
            wait_for(lambda: 'rejected drop' in (root / 'target.log').read_text(), 'Target did not reject the drop')
            # Hyprland may omit source completion for rejected XDND drops.
            # Resumed ordinary pointer input proves that the drag grab ended.
            move(window['at'][0] + 360, window['at'][1] + 20)
            time.sleep(.6)
            width, height = window["size"]
            geometry = f'{window["at"][0]},{window["at"][1]} {width}x{height}'
            run(['grim', '-g', geometry, str(root / 'rejected-idle.png')])
            time.sleep(.25)
            run(['grim', '-g', geometry, str(root / 'rejected-idle-again.png')])
            assert (root / 'rejected-idle.png').read_bytes() == (root / 'rejected-idle-again.png').read_bytes(), 'Rejected destination left the jar shaking'
            assert 'rejected drop' in (root / 'target.log').read_text()
            assert not (root / 'drop-6.bin').exists(), 'Rejecting target must not read content'
            report.append('resumed pointer input settles feedback after an explicitly rejected XDND drop without completion')
        if args.expect_stuck:
            dispatch('hl.dsp.window.close({window="pid:' + str(app.pid) + '"})')
        else:
            run([str(args.binary.resolve()), "quit"])
        assert app.wait(timeout=5) == 0
        dispatch("hl.dsp.exit()")
        assert compositor.wait(timeout=5) == 0
        report.append("clean shutdown with an unfinished drop")
        (root / "results.json").write_text(json.dumps({"passed": report}, indent=2) + "\n")
        for result in report:
            print("PASS:", result, flush=True)
    finally:
        pid_file = root / "target.pid"
        if pid_file.exists():
            try:
                os.kill(int(pid_file.read_text()), signal.SIGTERM)
            except ProcessLookupError:
                pass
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
