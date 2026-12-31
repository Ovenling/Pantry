#!/usr/bin/env python3
"""Settings lifecycle in a private Wayland compositor or authenticated Xvfb.

Uses synthetic configuration/data and never touches the desktop session or clipboard.
Artifacts are retained at the printed path for inspection.
"""
import argparse
import ctypes
import json
import os
from pathlib import Path
import secrets
import signal
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--backend", choices=("wayland", "x11"), default="wayland")
    parser.add_argument("--prestart-daemon", action="store_true", help="Also exercise an already-running daemon and retain its diagnostics")
    parser.add_argument("--renderer-restart-check", action="store_true", help="Verify saved GPU preference does not replace the daemon's CPU renderer before restart")
    parser.add_argument("--interactive", action="store_true", help="Exercise the real accessibility bridge and native keyboard input")
    parser.add_argument("--appearance", action="store_true", help="Exercise desktop light/dark changes using a private fake portal")
    parser.add_argument("--recovery-only", action="store_true", help="Run the raw-file/error-recovery portion with a synthetic baseline")
    parser.add_argument("--termination", action="store_true", help="Qualify memory-only drafts and non-daemon resident reload notices")
    parser.add_argument("--keyboard", action="store_true", help="Also qualify Tab navigation and keyboard activation")
    parser.add_argument("--broken-start", action="store_true", help="Start with malformed globals and an unsupported managed shelf, then repair through Retry")
    parser.add_argument("--desktop-entry", type=Path, help="Cold-launch the packaged entry through gio instead of invoking the command directly")
    parser.add_argument("--scale", type=float, default=1, help="Native display scale")
    parser.add_argument("--toast", action="store_true", help="Check toast progress and dismissal without input")
    parser.add_argument("--controls-review", action="store_true", help="Verify inherited inputs, reset buttons and compact footer")
    parser.add_argument("--layout-only", action="store_true", help="Verify native layout after resizing without forcing a refresh")
    parser.add_argument("--shelf-management", action="store_true", help="Exercise shelf actions and hidden headers through native Settings controls")
    parser.add_argument("--design-review", action="store_true", help="Capture the selected Settings design with synthetic shelves, light/dark and minimum-size states")
    parser.add_argument("--add-shelf-design", action="store_true", help="Qualify the selected Add shelf sidebar and dialog")
    parser.add_argument("--rolling-pin-design", action="store_true", help="Qualify Rolling Pin settings, pinning, and the selected shelf-action designs")
    parser.add_argument("--rolling-pin-binary", type=Path, help="Forward native pin requests to this real Rolling Pin binary in the private compositor")
    parser.add_argument("--rolling-pin-logind-fixture", type=Path, help="Rolling Pin's test-logind example, required with --rolling-pin-binary")
    parser.add_argument("--unsaved-design", action="store_true", help="Qualify the selected unsaved-settings dialog and its three outcomes")
    args = parser.parse_args()
    if bool(args.rolling_pin_binary) != bool(args.rolling_pin_logind_fixture) or (args.rolling_pin_binary and not args.rolling_pin_design):
        parser.error("--rolling-pin-binary and --rolling-pin-logind-fixture require each other and --rolling-pin-design")
    if args.unsaved_design and (args.backend != "wayland" or not args.interactive or not args.appearance or args.scale != 1):
        parser.error("--unsaved-design requires private Wayland, --interactive --appearance and scale 1")
    if args.add_shelf_design and (args.backend != "wayland" or not args.interactive or not args.appearance or args.scale != 1):
        parser.error("--add-shelf-design requires private Wayland, --interactive --appearance and scale 1")
    if args.design_review and (args.backend != "wayland" or not args.interactive or not args.appearance or args.scale != 1):
        parser.error("--design-review requires --backend wayland --interactive --appearance --scale 1 for density-matched captures")
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix=f"pantry-native-settings-{args.backend}-" if args.shelf_management or args.controls_review or args.rolling_pin_design else f"pantry-settings-{args.backend}-", dir="/tmp"))
    print(f"Artifacts: {root}", flush=True)
    env = dict(os.environ)
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS", "HYPRLAND_INSTANCE_SIGNATURE"):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"), XDG_CONFIG_HOME=str(root / "config"),
               XDG_CONFIG_DIRS=str(root / "system-config"), LIBGL_ALWAYS_SOFTWARE="1")
    env["PATH"] = str(Path(binary).parent) + os.pathsep + env["PATH"]
    if args.rolling_pin_design:
        assert args.backend == "wayland" and args.interactive and args.appearance and args.scale == 1
        from settings_rolling_pin import prepare
        prepare(root, env, args.rolling_pin_binary)
    if args.renderer_restart_check:
        assert args.backend == "wayland" and args.prestart_daemon
        env.pop("PANTRY_RENDERER", None)
        env["PANTRY_FRAME_PROFILE"] = "1"
    if args.broken_start:
        assert args.interactive and args.prestart_daemon
        config_directory = root / "config/ing.ovenl.pantry"
        config_directory.mkdir(parents=True)
        (config_directory / "config.toml").write_text("[")
        broken = root / "data/ing.ovenl.pantry/broken"
        broken.mkdir(parents=True, mode=0o700)
        broken.parent.chmod(0o700)
        (broken / "store.lock").touch(mode=0o600)
        shelves = config_directory / "shelves"
        shelves.mkdir(mode=0o700)
        (shelves / "broken.toml").write_text('version = 99')
        (shelves / "broken.toml").chmod(0o600)
    processes, logs = [], []

    def start(command, name, **kwargs):
        log = (root / name).open("w")
        logs.append(log)
        process = subprocess.Popen(command, env=env, stdout=kwargs.pop("stdout", log), stderr=log, **kwargs)
        processes.append(process)
        return process

    def run(command, check=True):
        result = subprocess.run(command, env=env, timeout=15, check=False, capture_output=True, text=True)
        if check and result.returncode:
            raise AssertionError(f"{command}: {result.stdout}\n{result.stderr}")
        return result

    def wait(predicate, label):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            if predicate():
                return
            time.sleep(0.05)
        raise AssertionError(label)

    def windows():
        if args.backend == "wayland":
            tree = json.loads(run(["swaymsg", "-r", "-t", "get_tree"]).stdout)
            def visit(node):
                found = [node] if node.get("app_id") in ("ing.ovenl.pantry", "ing.ovenl.pantry.settings") else []
                for child in node.get("nodes", []) + node.get("floating_nodes", []):
                    found.extend(visit(child))
                return found
            return visit(tree)
        ids = run(["xdotool", "search", "--onlyvisible", "--class", "ing.ovenl.pantry"], check=False).stdout.split()
        found = []
        for identity in ids:
            # Windows may disappear between enumeration and property reads during hide/close.
            title_result = run(["xdotool", "getwindowname", identity], check=False)
            pid_result = run(["xdotool", "getwindowpid", identity], check=False)
            if title_result.returncode or pid_result.returncode:
                continue
            title, pid = title_result.stdout.strip(), int(pid_result.stdout)
            found.append(dict(id=identity, name=title, pid=pid, app_id="ing.ovenl.pantry.settings" if title == "Pantry Settings" else "ing.ovenl.pantry"))
        return found

    def settings():
        return [window for window in windows() if window["app_id"] == "ing.ovenl.pantry.settings"]

    def close_settings():
        if args.backend == "wayland":
            run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] kill'])
        else:
            # Xvfb has no WM to forward _NET_CLOSE_WINDOW. Send ICCCM WM_DELETE_WINDOW directly.
            class Data(ctypes.Union):
                _fields_ = [("l", ctypes.c_long * 5), ("b", ctypes.c_char * 20)]
            class ClientMessage(ctypes.Structure):
                _fields_ = [("type", ctypes.c_int), ("serial", ctypes.c_ulong), ("send_event", ctypes.c_int),
                            ("display", ctypes.c_void_p), ("window", ctypes.c_ulong), ("message_type", ctypes.c_ulong),
                            ("format", ctypes.c_int), ("data", Data)]
            class Event(ctypes.Union):
                _fields_ = [("client", ClientMessage), ("pad", ctypes.c_long * 24)]
            lib = ctypes.CDLL("libX11.so.6")
            lib.XOpenDisplay.argtypes, lib.XOpenDisplay.restype = [ctypes.c_char_p], ctypes.c_void_p
            lib.XInternAtom.argtypes, lib.XInternAtom.restype = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int], ctypes.c_ulong
            lib.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.POINTER(Event)]
            lib.XFlush.argtypes = [ctypes.c_void_p]
            lib.XCloseDisplay.argtypes = [ctypes.c_void_p]
            os.environ["XAUTHORITY"] = env["XAUTHORITY"]
            connection = lib.XOpenDisplay(env["DISPLAY"].encode())
            assert connection, "private X11 connection failed"
            identity = int(settings()[0]["id"])
            event = Event()
            event.client.type, event.client.send_event = 33, 1
            event.client.display, event.client.window = connection, identity
            event.client.message_type = lib.XInternAtom(connection, b"WM_PROTOCOLS", 0)
            event.client.format = 32
            event.client.data.l[0] = lib.XInternAtom(connection, b"WM_DELETE_WINDOW", 0)
            lib.XSendEvent(connection, identity, 0, 0, ctypes.byref(event))
            lib.XFlush(connection)
            lib.XCloseDisplay(connection)

    def capture(path):
        if args.backend == "wayland":
            run(["grim", str(path)])
        else:
            run([sys.executable, "-c", "from PIL import ImageGrab; import os,sys; ImageGrab.grab(xdisplay=os.environ['DISPLAY']).save(sys.argv[1])", str(path)])

    def capture_content():
        path = root / "settings.png"
        capture(path)
        png = path.read_bytes()
        compressed = bytearray()
        offset = 8
        while offset < len(png):
            length = struct.unpack(">I", png[offset:offset + 4])[0]
            if png[offset + 4:offset + 8] == b"IDAT":
                compressed.extend(png[offset + 8:offset + 8 + length])
            offset += length + 12
        return len(set(zlib.decompress(compressed))) > 16

    try:
        if args.backend == "wayland":
            env.update(WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman", XDG_SESSION_TYPE="wayland")
            config = root / "sway.conf"
            config.write_text(f"output HEADLESS-1 resolution 1280x960 scale {args.scale}\nxwayland disable\n")
            start(["sway", "--unsupported-gpu", "-c", str(config)], "sway.log")
            wait(lambda: list(root.glob("wayland-*")) and list(root.glob("sway-ipc.*.sock")), "private Sway ready")
            env["WAYLAND_DISPLAY"] = next(path.name for path in root.glob("wayland-*") if not path.name.endswith(".lock"))
            env["SWAYSOCK"] = str(next(root.glob("sway-ipc.*.sock")))
        else:
            env["XDG_SESSION_TYPE"] = "x11"
            env["WINIT_X11_SCALE_FACTOR"] = str(args.scale)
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
            reader, writer = os.pipe()
            try:
                resolution = f"{int(1280 * args.scale)}x{int(960 * args.scale)}x24"
                start(["Xvfb", "-displayfd", str(writer), "-auth", str(auth), "-screen", "0", resolution, "-nolisten", "tcp"], "xvfb.log", pass_fds=[writer])
                os.close(writer)
                writer = None
                assert select.select([reader], [], [], 10)[0], "private Xvfb did not start"
                number = os.read(reader, 32).decode().strip()
            finally:
                os.close(reader)
                if writer is not None:
                    os.close(writer)
            write_auth(number)
            env["DISPLAY"] = ":" + number
            wait(lambda: run(["xdotool", "getdisplaygeometry"], check=False).returncode == 0, "authenticated private X11 ready")

        if args.rolling_pin_binary:
            bus = start(["dbus-daemon", "--session", "--nofork", "--print-address=1",
                         "--address=unix:path=" + str(root / "test-system-bus")],
                        "test-system-bus.log", stdout=subprocess.PIPE, text=True)
            address = bus.stdout.readline().strip()
            assert address.startswith("unix:path=" + str(root)), "private system bus failed"
            env["DBUS_SYSTEM_BUS_ADDRESS"] = address
            env["ROLLING_PIN_TEST_BUS"] = address
            logind = start([str(args.rolling_pin_logind_fixture.resolve())], "test-logind.log",
                           stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            assert logind.stdout.readline().strip() == "ready", "private logind failed"
        accessibility = None
        if args.interactive:
            from settings_native_driver import Accessibility
            accessibility = Accessibility(root, env, start, run, wait, args.backend)
        if args.appearance:
            assert args.interactive, "appearance fixture requires a private session bus"
            start([sys.executable, str(Path(__file__).with_name("settings_portal.py")), str(root)], "portal.log")
            wait(lambda: (root / "portal-ready").exists(), "private appearance portal ready")
        if args.prestart_daemon:
            start([binary, "--daemon", *(["--managed-shelf", "broken"] if args.broken_start else [])], "daemon.log")
            wait(lambda: (root / "ing.ovenl.pantry" / ".daemon.sock").exists(), "private daemon ready")
        if args.desktop_entry:
            run(["gio", "launch", str(args.desktop_entry.resolve())])
        else:
            run([binary, "settings"])
        wait(lambda: len(settings()) == 1, "Settings window did not open")
        assert not [window for window in windows() if window["app_id"] == "ing.ovenl.pantry"], "Settings cold launch revealed a shelf"
        expected = {"broken"} if args.broken_start else set()
        if args.broken_start and args.prestart_daemon:
            expected.add(".settings.lock")
        assert {path.name for path in (root / "data/ing.ovenl.pantry").glob("*")} == expected, "Settings created shelf data"
        if args.toast:
            from PIL import Image, ImageChops

            assert accessibility and args.backend == "wayland" and args.scale == 1
            accessibility.window_id = settings()[0]["id"]
            accessibility.click("About")
            accessibility.find("Copy system information")
            rect = settings()[0]["rect"]
            right, bottom = rect["x"] + rect["width"], rect["y"] + rect["height"]

            def toast_frame(name, delay):
                time.sleep(delay)
                path = root / f"toast-{name}.png"
                capture(path)
                with Image.open(path) as image:
                    return image.convert("RGB").crop((right - 340, bottom - 115, right, bottom - 50))

            idle = toast_frame("idle", 0.4)
            accessibility.click("Copy system information")
            # CPU painting can take more than one compositor frame to show the toast.
            wait(lambda: ImageChops.difference(idle, toast_frame("start", 0)).getbbox(),
                 "copy notification never appeared")
            early = toast_frame("early", 0.65)
            late = toast_frame("late", 1.2)
            delta = ImageChops.difference(early, late).getbbox()
            assert delta and delta[2] - delta[0] > 30 and delta[3] - delta[1] <= 4, delta
            wait(lambda: not ImageChops.difference(idle, toast_frame("expired", 0.2)).getbbox(),
                 "toast did not disappear")
            print(f"Toast advanced {delta[2] - delta[0]} pixels and expired without input", flush=True)
            return
        if args.unsaved_design:
            from settings_unsaved import exercise
            accessibility.window_id = settings()[0]["id"]
            exercise(accessibility, root, binary, run, wait, settings, capture, close_settings)
            print(json.dumps(dict(backend=args.backend, unsaved_design="passed", artifacts=str(root))), flush=True)
            return
        if args.rolling_pin_design:
            from settings_rolling_pin import exercise
            accessibility.window_id = settings()[0]["id"]
            exercise(accessibility, root, binary, run, wait, settings, windows, capture)
            print(json.dumps(dict(backend=args.backend, rolling_pin_design="passed", artifacts=str(root))), flush=True)
            return
        if args.add_shelf_design:
            from settings_add_shelf import exercise
            accessibility.window_id = settings()[0]["id"]
            exercise(accessibility, root, binary, run, wait, settings, windows, capture)
            print(json.dumps(dict(backend=args.backend, add_shelf_design="passed", artifacts=str(root))), flush=True)
            return
        if args.controls_review:
            assert accessibility and args.backend == "wayland", "--controls-review requires --interactive --backend wayland"
            from settings_controls import exercise
            accessibility.window_id = settings()[0]["id"]
            exercise(accessibility, root, binary, run, wait, settings, capture)
            print(json.dumps(dict(backend=args.backend, controls="passed", artifacts=str(root))), flush=True)
            return
        if args.layout_only:
            assert accessibility, "--layout-only requires --interactive"
            from settings_shelf_management import exercise_layout
            accessibility.window_id = settings()[0]["id"]
            exercise_layout(accessibility, root, run, wait, settings, capture, args.backend)
            print(json.dumps(dict(backend=args.backend, layout="passed", artifacts=str(root))), flush=True)
            return
        if args.shelf_management:
            assert accessibility, "--shelf-management requires --interactive"
            from settings_shelf_management import exercise
            accessibility.window_id = settings()[0]["id"]
            exercise(accessibility, root, binary, run, wait, windows, settings, capture, args.backend)
            print(json.dumps(dict(backend=args.backend, shelf_management="passed", artifacts=str(root))), flush=True)
            return
        if args.design_review:
            from PIL import Image
            for name in ("Downloads", "Inbox", "Work"):
                run([binary, "--shelf", name, "new", "--background"])
            managed = root / "config/ing.ovenl.pantry/config.nix.toml"
            managed.parent.mkdir(parents=True, exist_ok=True)
            # The daemon has already selected CPU. This source supplies the
            # mockup's inherited GPU value without replacing that renderer.
            managed.write_text('renderer = "gpu"\ntheme = "plain"\n[view]\nrow_width = 240\n')
            run([binary, "settings"])
            accessibility.window_id = settings()[0]["id"]
            accessibility.click("Increase Square size")
            accessibility.click("Work")
            accessibility.enter("Row width", "224")
            accessibility.click("Shelf Defaults", prefix=True)
            accessibility.find("Shelf Defaults", "org.a11y.atspi.Action", prefix=True)
            run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] floating enable, resize set width 1024 px height 748 px'])

            def capture_window(name):
                time.sleep(0.25)
                path = root / name
                capture(path)
                rect = settings()[0]["rect"]
                Image.open(path).crop((rect["x"], rect["y"], rect["x"] + rect["width"], rect["y"] + rect["height"])).save(path)
                if name == "design-dark.png":
                    bounds = []
                    for item in accessibility.scan():
                        if "Applies after Pantry restarts" in item["name"] or item["name"] == "Apply":
                            extent = accessibility.call(item["node"], "org.a11y.atspi.Component.GetExtents", 0, check=False)
                            bounds.append(dict(name=item["name"], role=item["role"], bounds=extent))
                    (root / "design-layout.json").write_text(json.dumps(dict(window=rect, controls=bounds), indent=2))

            (root / "portal-scheme").write_text("1")
            time.sleep(0.4)
            capture_window("design-dark.png")
            accessibility.click("Work", prefix=True)
            accessibility.find('Settings for shelf "Work"')
            capture_window("design-shelf.png")
            accessibility.click("Shelf Defaults", prefix=True)
            accessibility.find("Shelf Defaults", "org.a11y.atspi.Action", prefix=True)
            (root / "portal-scheme").write_text("2")
            time.sleep(0.4)
            capture_window("design-light.png")
            (root / "portal-scheme").write_text("1")
            run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] resize set width 560 px height 400 px'])
            time.sleep(0.4)
            capture_window("design-minimum.png")
            accessibility.keyboard_check(capture, close_settings)
            print(json.dumps(dict(backend=args.backend, design_review="captured", minimum_keyboard="passed", artifacts=str(root))), flush=True)
            return
        if args.broken_start:
            assert (root / "config/ing.ovenl.pantry/config.toml").read_text() == "["
            assert (root / "config/ing.ovenl.pantry/shelves/broken.toml").read_text() == 'version = 99'
            accessibility.find("Repair this file externally. Pantry will not overwrite it automatically.")
            (root / "config/ing.ovenl.pantry/config.toml").write_text("")
            accessibility.click("Retry")
            accessibility.find("Reset Square size to default", "org.a11y.atspi.Action")
            accessibility.click("broken", prefix=True)
            accessibility.find("Repair this file externally. Pantry will not overwrite it automatically.")
            (root / "config/ing.ovenl.pantry/shelves/broken.toml").write_text('version = 1\n[view]\n')
            accessibility.click("Retry")
            accessibility.find("Reset Square size to default", "org.a11y.atspi.Action")
            accessibility.click("Shelf Defaults")
            print("Native damaged cold-start diagnostics, managed-shelf isolation and Retry: passed", flush=True)
        daemon_pid = settings()[0]["pid"]
        if args.backend == "x11":
            identity = settings()[0]["id"]
            result = run([sys.executable, "-c", "from Xlib import display; import json,sys; d=display.Display(); w=d.create_resource_object('window',int(sys.argv[1])); print(json.dumps(w.get_wm_class())); d.close()", str(identity)])
            classes = json.loads(result.stdout)
            assert "ing.ovenl.pantry.settings" in classes, classes
            (root / "settings-window-class.json").write_text(json.dumps(classes))
        if args.backend == "x11" and args.scale > 1:
            run(["xdotool", "windowsize", str(settings()[0]["id"]), str(int(560 * args.scale)), str(int(400 * args.scale))])
        for _ in range(3):
            run([binary, "settings"])
        assert len(settings()) == 1 and settings()[0]["pid"] == daemon_pid, "relaunch duplicated Settings or the daemon"
        if args.backend == "wayland":
            wait(capture_content, "Settings did not present visible UI pixels")
        if accessibility:
            accessibility.window_id = settings()[0]["id"]
            accessibility.find("Reset Square size to default", "org.a11y.atspi.Action")
            accessibility.find("Square size", "org.a11y.atspi.Text")
            if args.keyboard:
                accessibility.keyboard_check(capture, close_settings)
        if args.appearance:
            from PIL import Image
            def matches(scheme, name):
                path = root / name
                capture(path)
                image = Image.open(path).convert("RGB")
                if args.backend == "x11":
                    geometry = dict(line.split("=") for line in run(["xdotool", "getwindowgeometry", "--shell", str(settings()[0]["id"])]).stdout.splitlines())
                    x, y, w, h = (int(geometry[key]) for key in ("X", "Y", "WIDTH", "HEIGHT"))
                    image = image.crop((x, y, x + w, y + h))
                colors = image.getcolors(image.width * image.height)
                background = max(colors)[1]
                return (sum(background) < 384) == (scheme == 1)
            for scheme, name in [(2, "settings-light.png"), (1, "settings-dark.png"), (0, "settings-fallback.png")]:
                (root / "portal-scheme").write_text(str(scheme))
                wait(lambda: matches(scheme, name), f"desktop appearance {scheme} was not rendered")
            print("Native desktop light/dark and absent-preference fallback: passed", flush=True)
        if args.renderer_restart_check:
            run([binary, "config", "set", "--global", "renderer", "gpu"])
        close_settings()
        wait(lambda: not settings(), "clean Settings close failed")
        frames_before_reopen = (root / "daemon.log").read_text().count("FRAME ") if args.renderer_restart_check else 0
        run([binary, "settings"])
        wait(lambda: len(settings()) == 1, "Settings did not reopen after close")
        assert settings()[0]["pid"] == daemon_pid, "closing Settings stopped the daemon"
        if args.renderer_restart_check:
            wait(lambda: (root / "daemon.log").read_text().count("FRAME ") > frames_before_reopen,
                 "renderer changed before a daemon restart")
            run([binary, "config", "set", "--global", "renderer", "cpu"])
        if accessibility:
            from settings_native_driver import exercise_settings, exercise_coexistence, exercise_failure_recovery
            if args.recovery_only:
                for name in ("work", "personal"):
                    run([binary, "--shelf", name, "new", "--background"])
                for key, value in [("view.square_size", "192"), ("view.row_width", "240"), ("theme", "nord")]:
                    run([binary, "config", "set", "--global", key, value])
                run([binary, "settings"])
                accessibility.window_id = settings()[0]["id"]
            else:
                exercise_settings(accessibility, root, binary, run, wait, windows, settings, close_settings)
                exercise_coexistence(accessibility, root, binary, run, wait, windows)
            exercise_failure_recovery(accessibility, root, binary, run, wait, windows, settings, close_settings)
        run([binary, "--shelf", "work", "new", "--background"])
        run([binary, "config", "set", "--global", "theme", "nord"])
        assert len(windows()) == 1, "global setting update revealed a hidden shelf"
        run([binary, "--shelf", "work", "show"])
        wait(lambda: len(windows()) == 2, "shelf did not coexist with Settings")
        close_settings()
        wait(lambda: len(windows()) == 1, "Settings close affected shelf window")
        run([binary, "--shelf", "work", "hide"])
        wait(lambda: not windows(), "shelf hide failed after Settings close")
        if args.termination:
            assert accessibility and args.prestart_daemon
            run([binary, "settings"])
            wait(lambda: len(settings()) == 1, "Settings before private daemon termination")
            accessibility.window_id = settings()[0]["id"]
            committed = (root / "config/ing.ovenl.pantry/config.toml").read_bytes()
            accessibility.enter("Square size", "144")
            assert (root / "config/ing.ovenl.pantry/config.toml").read_bytes() == committed
            os.kill(int(settings()[0]["pid"]), signal.SIGKILL)
            wait(lambda: not settings(), "private daemon terminated")
            run([binary, "settings"])
            wait(lambda: len(settings()) == 1, "Settings after daemon replacement")
            assert int(settings()[0]["pid"]) != int(daemon_pid)
            accessibility.window_id = settings()[0]["id"]
            assert accessibility.text("Square size") == "160", "unapplied draft survived or committed value was lost"
            assert (root / "config/ing.ovenl.pantry/config.toml").read_bytes() == committed
            close_settings()
            wait(lambda: not settings(), "new Settings window closes cleanly without lost drafts")
            start([binary, "--shelf", "outside", "--exit-after", "60", "new", "--background"], "standalone.log")
            wait(lambda: (root / "ing.ovenl.pantry/outside.sock").exists(), "private standalone resident ready")
            result = run([binary, "config", "set", "--global", "theme", "dracula"])
            assert "outside" in result.stdout and "next starts" in result.stdout, result.stdout
            run([binary, "--stop-daemon"])
            result = run([binary, "config", "set", "--global", "theme", "nord"])
            assert "outside" in result.stdout and "next starts" in result.stdout, result.stdout
            print("Native termination, memory-only drafts and non-owned resident notices: passed", flush=True)
        print(json.dumps(dict(backend=args.backend, daemon_pid=daemon_pid, lifecycle="passed", artifacts=str(root))), flush=True)
    finally:
        run([binary, "--stop-daemon"], check=False)
        if args.rolling_pin_binary and (root / "ing.ovenl.rolling_pin/control.sock").exists():
            run([str(args.rolling_pin_binary.resolve()), "quit"], check=False)
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        for log in logs:
            log.close()


if __name__ == "__main__":
    main()
