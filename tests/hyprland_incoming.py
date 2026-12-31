#!/usr/bin/env python3
"""Real Firefox and Nautilus incoming drags in private native-only compositors.

Requires Hyprland 0.56+ (Lua), Firefox, Nautilus, dbus-run-session, grim,
wl-clipboard, wtype and the input_driver example. Only synthetic files and a
fresh browser profile are used. The parent desktop only renders the nested
window; application data, D-Bus, clipboard and compositor sockets are private.
"""
import argparse
import io
import json
import os
from pathlib import Path
import re
import select
import shutil
import socket
import struct
import subprocess
import tempfile
import time
import zlib
from PIL import Image

def wait_for(predicate, message, seconds=12):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(message)


def navigate_browser(port, url):
    """Navigate a private Zen fixture independently of its collapsed sidebar."""
    with socket.create_connection(('127.0.0.1', port), timeout=15) as connection:
        def receive():
            length = bytearray()
            while (byte := connection.recv(1)) != b':':
                assert byte and byte.isdigit() and len(length) < 9, 'Malformed browser response'
                length.extend(byte)
            remaining = int(length)
            assert remaining <= 8 * 1024 * 1024
            payload = bytearray()
            while remaining:
                chunk = connection.recv(remaining)
                assert chunk, 'Browser control connection closed'
                payload.extend(chunk)
                remaining -= len(chunk)
            return json.loads(payload)

        assert receive()['marionetteProtocol'] == 3
        for number, command, parameters in [
            (1, 'WebDriver:NewSession', {'capabilities': {}}),
            (2, 'WebDriver:Navigate', {'url': url}),
        ]:
            message = json.dumps([0, number, command, parameters]).encode()
            connection.sendall(str(len(message)).encode() + b':' + message)
            response = receive()
            assert response[:3] == [1, number, None], response


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--driver", required=True, type=Path)
    parser.add_argument("--hyprland", default="Hyprland")
    parser.add_argument("--browser", default="firefox", help="Firefox-compatible browser executable, including Zen")
    parser.add_argument("--transfers-only", action="store_true", help="Skip the separate compositor stacking checks")
    parser.add_argument("--sway", action="store_true", help="Use headless Sway instead of nested Hyprland")
    parser.add_argument("--expect-copy-rejection", action="store_true",
                        help="Record Hyprland's known Copy/Move negotiation failure instead of requiring successful imports")
    parser.add_argument("--before", type=Path, help="Assert the old receiver loses Firefox's text drop")
    parser.add_argument("--source-probe", type=Path,
                        help="Independent dnd_source example; verify action masks and source preservation")
    args = parser.parse_args()
    zen = 'zen' in Path(args.browser).name.lower()
    for program in (("sway" if args.sway else args.hyprland), ("swaymsg" if args.sway else "hyprctl"), args.browser, "nautilus", "dbus-run-session",
                    "grim", "wtype", "wl-paste", "wl-copy"):
        if not shutil.which(program):
            parser.error(f"Missing {program}")
    if not args.sway and not os.environ.get("WAYLAND_DISPLAY"):
        parser.error("A parent Wayland display is required for nested rendering")
    root = Path(tempfile.mkdtemp(prefix="pantry-hl-", dir="/tmp"))
    print(f"Artifacts: {root}", flush=True)
    env = dict(os.environ)
    parent = Path(env.get("XDG_RUNTIME_DIR", "/tmp")) / env.get("WAYLAND_DISPLAY", "unused")
    for key in ("DISPLAY", "WAYLAND_SOCKET", "HYPRLAND_INSTANCE_SIGNATURE", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(key, None)
    env.update(WAYLAND_DISPLAY=str(parent), XDG_RUNTIME_DIR=str(root),
               XDG_CONFIG_HOME=str(root / "config"), XDG_CACHE_HOME=str(root / "cache"),
               XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"),
               HYPRLAND_NO_SD_VARS="1", HYPRLAND_NO_SD_NOTIFY="1", AQ_DRM_DEVICES="/dev/null",
               MOZ_ENABLE_WAYLAND="1", GDK_BACKEND="wayland", GTK_USE_PORTAL="0",
               GSETTINGS_BACKEND="memory", XDG_CURRENT_DESKTOP="Hyprland")
    for key in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"):
        Path(env[key]).mkdir()
    config = root / "hyprland.lua"
    config.write_text('hl.monitor({output="", mode="preferred", position="auto", scale=1})\n'
                      'hl.config({animations={enabled=false}, xwayland={enabled=false}})\n'
                      'hl.window_rule({match={class="ing.ovenl.pantry"}, float=true, move="20 monitor_h-330"})\n'
                      'hl.window_rule({match={class="firefox|zen.*"}, float=true, size="450 480", move="monitor_w-470 20"})\n'
                      'hl.window_rule({match={class="org.gnome.Nautilus"}, float=true, size="450 480", move="monitor_w-470 20"})\n')
    with config.open('a') as f:
        f.write('hl.window_rule({match={class="pantry-dnd-source"},float=true,move="20 20"})\n')
    if args.sway:
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("SWAYSOCK", None)
        env.update(WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman",
                   LIBGL_ALWAYS_SOFTWARE="1", XDG_CURRENT_DESKTOP="sway")
        config = root / "sway.conf"
        config.write_text('output HEADLESS-1 resolution 1920x1000\nseat seat0 fallback true\n'
                          'xwayland disable\ndefault_border pixel 0\nfocus_follows_mouse no\n'
                          'for_window [app_id="ing.ovenl.pantry"] floating enable, move position 20 20\n'
                          'for_window [app_id="firefox|zen.*"] floating enable, resize set 900 480, move position 980 20\n'
                          'for_window [app_id="org.gnome.Nautilus"] floating enable, resize set 450 480, move position 980 20\n')
        with config.open('a') as f:
            f.write('for_window [app_id="pantry-dnd-source"] floating enable, move position 20 550\n')
    processes, streams, report, blocked = [], [], [], []

    def start(command, name, **kwargs):
        stream = (root / (name + ".log")).open("wb")
        streams.append(stream)
        process = subprocess.Popen(command, env=kwargs.pop('env', env), cwd=root, stdout=stream, stderr=stream, **kwargs)
        processes.append(process)
        return process

    def run(command, **kwargs):
        result = subprocess.run(command, env=kwargs.pop('env', env), capture_output=True, timeout=15, **kwargs)
        assert result.returncode == 0, (command, result.stdout, result.stderr)
        return result.stdout

    def dispatch(expression):
        return run(["hyprctl", "dispatch", expression])

    def clients():
        if args.sway:
            def visit(node):
                result = []
                if node.get("pid"):
                    rect = node["rect"]
                    result.append(dict(pid=node["pid"], **{"class": node.get("app_id"),
                        "title": node.get("name"), "at": [rect["x"], rect["y"]],
                        "size": [rect["width"], rect["height"]], "xwayland": bool(node.get("window"))}))
                return result + [w for child in node.get("nodes", []) + node.get("floating_nodes", []) for w in visit(child)]
            return visit(json.loads(run(["swaymsg", "-r", "-t", "get_tree"])))
        return json.loads(run(["hyprctl", "-j", "clients"]))

    def monitors():
        if args.sway:
            return [dict(name=o["name"], width=o["rect"]["width"], height=o["rect"]["height"])
                    for o in json.loads(run(["swaymsg", "-r", "-t", "get_outputs"])) if o["active"]]
        return json.loads(run(["hyprctl", "-j", "monitors"]))

    def window(pid):
        return next(c for c in clients() if c["pid"] == pid)

    def focus(pid):
        if args.sway:
            run(["swaymsg", f"[pid={pid}] focus"])
        else:
            dispatch('hl.dsp.focus({window="pid:' + str(pid) + '"})')
        time.sleep(0.15)

    def key(name):
        run(["wtype", "-M", "ctrl", "-k", name, "-m", "ctrl", "-s", "200"])

    pantry_names, pantry_environments = {}, {}
    def close(pid):
        if pid in pantry_names:
            run([str(args.binary.resolve()), "--stop-daemon"], env=pantry_environments[pid])
        elif args.sway:
            run(["swaymsg", f"[pid={pid}] kill"])
        else:
            dispatch('hl.dsp.window.close({window="pid:' + str(pid) + '"})')
        wait_for(lambda: not any(c["pid"] == pid for c in clients()), "Window did not close")

    def passed(message):
        report.append(message)
        (root / "results.json").write_text(json.dumps({"passed": report, "blocked": blocked}, indent=2) + "\n")
        print("PASS:", message, flush=True)

    fixtures = root / "fixtures"
    fixtures.mkdir()
    file = fixtures / "source #100% текст.txt"
    original = b"A file-manager copy must not change or remove this file.\n"
    file.write_bytes(original)
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))
    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 1, 8, 6, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(b"\x00\xff\x00\x00\xff\x00\xff\x00\x80")) + chunk(b"IEND", b""))
    image = root / "fixture.png"
    image.write_bytes(png)
    text = "Firefox native drag\r\n  exact текст\t"
    url = "https://example.org/pantry?q=1#fragment"
    page = root / "fixture.html"
    page.write_text('''<!doctype html><meta charset="utf-8"><title>Pantry incoming fixture</title>
<style>body{margin:0;background:#eee;font:16px sans-serif}h1{font-size:18px;margin:10px}
.tile{position:absolute;left:20px;width:190px;height:70px;background:#bfd9ff;display:grid;place-items:center;cursor:grab}
</style><h1>Synthetic Firefox native drag sources</h1>
<div id="text" class="tile" style="top:60px" draggable="true">Exact Unicode text</div>
<a id="link" class="tile" style="top:150px" href="''' + url + '''">Native link</a>
<img class="tile" style="top:240px;width:150px" src="fixture.png" draggable="true">
<div id="unsupported" class="tile" style="left:230px;top:60px" draggable="true">Unsupported MIME</div>
<div id="malformed" class="tile" style="left:230px;top:150px" draggable="true">Malformed file URI</div>
<div id="oversized" class="tile" style="left:230px;top:240px" draggable="true">Oversized text</div>
<script>
document.addEventListener('mousedown', e => document.title = 'Pantry incoming fixture down ' + e.target.id);
document.addEventListener('dragstart', e => document.title = 'Pantry incoming fixture drag ' + e.target.id);
function fixture(id,type,value,effect='copy') {
 document.getElementById(id).addEventListener('dragstart', e => {
  e.dataTransfer.clearData(); e.dataTransfer.setData(type,value); e.dataTransfer.effectAllowed=effect;
 });
}
fixture('text','text/plain', ''' + json.dumps(text) + ''');
fixture('unsupported','application/x-pantry-test','unsupported');
fixture('malformed','text/uri-list','file://remote.invalid/unavailable\\r\\n');
fixture('oversized','text/plain','x'.repeat(8*1024*1024+1));
</script>''')
    profile = root / "firefox-profile"
    profile.mkdir()
    if zen:
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            browser_port = reservation.getsockname()[1]
    (profile / "user.js").write_text('''user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("toolkit.telemetry.enabled", false);
user_pref("browser.tabs.warnOnClose", false);
user_pref("browser.newtabpage.enabled", false);
user_pref("network.prefetch-next", false);
user_pref("browser.urlbar.speculativeConnect.enabled", false);
user_pref("extensions.enabledScopes", 1);
user_pref("toolkit.legacyUserProfileCustomizations.stylesheets", true);
user_pref("browser.tabs.inTitlebar", 1);
''')
    if zen:
        with (profile / 'user.js').open('a') as preferences:
            preferences.write(f'user_pref("marionette.port", {browser_port});\n'
                              'user_pref("zen.welcome-screen.seen", true);\n')
    (profile / "chrome").mkdir()
    (profile / "chrome" / "userChrome.css").write_text('#navigator-toolbox {visibility:collapse !important;}\n')
    try:
        if args.sway:
            compositor = start(["sway", "--unsupported-gpu", "-c", str(config)], "compositor")
            wait_for(lambda: list(root.glob("wayland-*.lock")) and list(root.glob("sway-ipc.*.sock")), "Sway did not start")
            env["SWAYSOCK"] = str(next(root.glob("sway-ipc.*.sock")))
            (root / "version.txt").write_bytes(run(["sway", "--version"]))
        else:
            compositor = start([args.hyprland, "--config", str(config)], "compositor")
            wait_for(lambda: list(root.glob("wayland-*.lock")) and list((root / "hypr").glob("*/.socket.sock")),
                     "Nested Hyprland did not start")
            env["HYPRLAND_INSTANCE_SIGNATURE"] = next((root / "hypr").glob("*/.socket.sock")).parent.name
            assert not run(["hyprctl", "configerrors"]).strip()
            (root / "version.json").write_bytes(run(["hyprctl", "-j", "version"]))
        env["WAYLAND_DISPLAY"] = next(p.name[:-5] for p in root.glob("wayland-*.lock"))
        (root / "applications.json").write_text(json.dumps({
            name: str(Path(shutil.which(name)).resolve()) for name in (args.browser, "nautilus")
        }, indent=2) + "\n")
        (root / "firefox-version.txt").write_bytes(run([args.browser, "--version"]))
        if not args.sway:
            # Disable inherited input only in the private compositor before creating virtual input.
            inherited = json.loads(run(["hyprctl", "-j", "devices"]))
            for device in inherited["mice"] + inherited["keyboards"]:
                assert run(["hyprctl", "eval", "hl.device({name=" + json.dumps(device["name"]) + ",enabled=false})"]).strip() == b"ok"
        start(["wtype", "-s", "600000"], "keyboard")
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
        monitor = monitors()[0]
        assert monitor["width"] >= 1250 and monitor["height"] >= 640, monitor
        def move(x, y):
            monitor.update(monitors()[0])
            pointer(f'move {x} {y} {monitor["width"]} {monitor["height"]}')
        def screenshot(name):
            run(["grim", "-o", monitor["name"], str(root / (name + ".png"))])
        env["WAYLAND_DEBUG"] = "1"
        start(["dbus-run-session", "--", args.browser, *(['--marionette'] if zen else []), "--no-remote", "--profile", str(profile),
               "--new-window", page.as_uri()], "firefox")
        env.pop("WAYLAND_DEBUG")
        def is_browser(client):
            return client['class'] and any(name in client['class'].lower() for name in ('firefox', 'zen'))
        wait_for(lambda: any(is_browser(c) for c in clients()), "Browser did not map", 30)
        browser = next(c for c in clients() if is_browser(c))
        browser_pid = browser["pid"]
        assert not browser["xwayland"]
        if args.sway:
            run(["swaymsg", f"[pid={browser_pid}] fullscreen disable, resize set 900 480, move position 980 20"])
        # Managed Zen packages can open first-install extension tabs in a fresh
        # profile. Let those settle before navigating the synthetic source page.
        time.sleep(20 if zen else 3)
        focus(browser_pid)
        if zen:
            navigate_browser(browser_port, page.as_uri())
        else:
            key("l")
            run(["wtype", page.as_uri()])
            run(["wtype", "-k", "Return", "-s", "600"])
        wait_for(lambda: "Pantry incoming fixture" in window(browser_pid)["title"],
                 "Firefox did not display the synthetic fixture")
        if args.sway:
            run(["swaymsg", f"[pid={browser_pid}] fullscreen disable, resize set 900 480, move position 980 20"])
        screenshot("fixture-ready")

        def launch(binary, name, *extra):
            env["WAYLAND_DEBUG"] = "1"
            current = binary.resolve() == args.binary.resolve()
            flags = ["--daemon", "--managed-shelf", name] if current else []
            launch_env = env.copy()
            if current:
                # Keep the Hyprland IPC path below AF_UNIX's 108-byte limit.
                runtime = Path(tempfile.mkdtemp(prefix='p-', dir='/tmp'))
                if not args.sway:
                    (runtime / 'hypr').symlink_to(root / 'hypr', target_is_directory=True)
                launch_env.update(XDG_RUNTIME_DIR=str(runtime), WAYLAND_DISPLAY=str(root / env['WAYLAND_DISPLAY']))
            app = start([str(binary.resolve()), *flags, *extra], name, env=launch_env)
            if current:
                pantry_names[app.pid] = name
                pantry_environments[app.pid] = launch_env
                wait_for(lambda: (runtime / 'ing.ovenl.pantry' / (name + '.sock')).exists(), "Pantry daemon did not start")
                run([str(binary.resolve()), "--shelf", name, "show"], env=launch_env)
            env.pop("WAYLAND_DEBUG")
            log = lambda: (root / (name + ".log")).read_text()
            wait_for(lambda: "Wayland native transfers ready" in log(), "Native receiver did not initialize")
            wait_for(lambda: any(c["pid"] == app.pid for c in clients()), "Pantry did not map")
            assert not window(app.pid)["xwayland"]
            time.sleep(0.4)
            return app, log

        def drag(source_pid, x, y, target_pid, cancel=False, reenter=False):
            focus(source_pid)
            source = window(source_pid)
            (root / "last-windows.json").write_text(json.dumps(clients(), indent=2) + "\n")
            move(source["at"][0] + x, source["at"][1] + y)
            pointer("press")
            time.sleep(0.3)
            for delta in (10, 20, 35, 50):
                move(source["at"][0] + x + delta, source["at"][1] + y)
            time.sleep(0.3)
            target = window(target_pid)
            move(target["at"][0] + 360, target["at"][1] + 128)
            time.sleep(0.4)
            if cancel or reenter:
                move(monitor["width"] - 15, monitor["height"] - 15)
            if reenter:
                time.sleep(.2)
                move(target["at"][0] + 360, target["at"][1] + 128)
                time.sleep(.2)
            pointer("release")
            time.sleep(0.4)
            (root / "last-windows.json").write_text(json.dumps(clients(), indent=2) + "\n")

        if args.before:
            old, old_log = launch(args.before, "before")
            drag(browser_pid, 130, 95, old.pid)
            time.sleep(1)
            assert "Added " not in old_log(), "Old binary unexpectedly imported the text drop"
            assert re.search(r"wl_data_device#\d+\.enter\(", old_log()), "The old host never received a drag"
            close(old.pid)
            assert old.wait(timeout=5) == 0
            passed("old receiver loses a real Firefox text drag")
        app, log = launch(args.binary, "after")
        if not args.sway and not args.transfers_only:
            wait_for(lambda: "Hyprland shelf is floating and always on top" in log(), "Stacking setup")
            pantry_at = window(app.pid)['at'][:]
            browser_at = window(browser_pid)['at'][:]
            dispatch('hl.dsp.window.move({window="pid:' + str(app.pid) + '",x=20,y=20,relative=false})')
            width, height = window(app.pid)['size']
            region = f'20,20 {width}x{height}'
            focus(app.pid)
            time.sleep(.3)
            run(['grim', '-g', region, str(root / 'topmost-focused.png')])
            focus(browser_pid)
            time.sleep(.3)
            assert window(browser_pid)['focusHistoryID'] == 0
            run(['grim', '-g', region, str(root / 'topmost-unfocused.png')])
            assert (root / 'topmost-focused.png').read_bytes() == (root / 'topmost-unfocused.png').read_bytes(), 'Focused Firefox covered part of the shelf'
            passed('native shelf remains visibly above overlapping focused Firefox without stealing its focus')
            dispatch('hl.dsp.window.fullscreen({window="pid:' + str(browser_pid) + '",action="set",mode="fullscreen"})')
            time.sleep(.4)
            run(['grim', '-g', region, str(root / 'topmost-fullscreen.png')])
            assert (root / 'topmost-focused.png').read_bytes() == (root / 'topmost-fullscreen.png').read_bytes(), 'Fullscreen Firefox covered the shelf'
            passed('native shelf stays visibly above fullscreen Firefox')
            dispatch('hl.dsp.window.fullscreen({window="pid:' + str(browser_pid) + '",action="unset",mode="fullscreen"})')
            dispatch('hl.dsp.window.move({window="pid:' + str(app.pid) + '",x=' + str(pantry_at[0]) + ',y=' + str(pantry_at[1]) + ',relative=false})')
            dispatch('hl.dsp.window.move({window="pid:' + str(browser_pid) + '",x=' + str(browser_at[0]) + ',y=' + str(browser_at[1]) + ',relative=false})')
            time.sleep(.3)
        screenshot("browser-ready")
        (root / "windows.json").write_text(json.dumps(clients(), indent=2) + "\n")
        def count():
            return log().count("Added ")
        def copy(mime):
            focus(app.pid)
            key("c")
            return run(["wl-paste", "--no-newline", "--type", mime])
        def outcome(before, trace_start, name):
            if args.expect_copy_rejection and count() == before:
                trace = log()[trace_start:]
                assert re.search(r"wl_data_offer#\d+\.action\(2\)", trace), name + ": expected Move selection"
                assert ".set_actions(1, 1)" in trace and re.search(r"\.accept\(\d+, nil\)", trace), name + ": expected copy-only rejection"
                blocked.append(name + ": compositor chose Move despite Copy-only receiver")
                print("BLOCKED:", blocked[-1], flush=True)
                return False
            wait_for(lambda: count() == before + 1, name + " did not import once")
            return True
        def source_copied(name, offset):
            wait_for(lambda: '.dnd_finished()' in (root / (name + '.log')).read_text()[offset:],
                     name + ': source did not finish')
            trace = (root / (name + '.log')).read_text()[offset:]
            actions = re.findall(r'wl_data_source[#@]\d+\.action\((\d+)\)', trace)
            assert actions and actions[-1] == '1', (name, actions)
            assert '.dnd_finished()' in trace, name + ': source did not finish'
        for name, x, y, mime, expected in [
            ("text", 130, 95, "text/plain;charset=utf-8", text.encode()),
            ("link", 130, 185, "text/plain;charset=utf-8", url.encode()),
            ("local image", 95, 275, "image/png", None),
        ]:
            before = count()
            trace_start = len(log())
            source_start = len((root / 'firefox.log').read_text())
            drag(browser_pid, x, y, app.pid)
            if not outcome(before, trace_start, f"Firefox {name} drop"):
                continue
            if expected is None:
                trace = log()[trace_start:]
                assert re.search(r'wl_data_offer#\d+\.receive\("image/png",', trace), (
                    "The native Firefox drop must request PNG to preserve transparency")
                with Image.open(io.BytesIO(copy(mime))) as decoded, Image.open(io.BytesIO(png)) as source:
                    assert decoded.format == 'PNG' and decoded.size == source.size
                    assert decoded.convert('RGBA').tobytes() == source.convert('RGBA').tobytes()
            else:
                actual = copy(mime)
                assert actual == expected, (name, actual, expected)
            source_copied('firefox', source_start)
            passed(f"native browser {name} drop imports once" +
                   (" as a PNG with exact RGBA pixels" if expected is None else " with exact clipboard roundtrip"))
        for name, x, y, error in [
            ("unsupported", 330, 95, None),
            # Firefox exposes script-supplied URI data as its private custom
            # format, not text/uri-list. The native parser never receives it.
            ("custom URI format", 330, 185, None),
            ("oversized", 330, 275, "Transfer exceeds byte limit"),
        ]:
            before = count()
            drag(browser_pid, x, y, app.pid)
            if error and not args.expect_copy_rejection:
                wait_for(lambda: error in log(), f"Firefox {name} did not report rejection")
            assert count() == before, f"Firefox {name} was inserted"
            passed(f"Firefox {name} drag does not insert an item")
        before = count()
        drag(browser_pid, 130, 95, app.pid, cancel=True)
        assert count() == before
        passed("Firefox drag cancelled on empty desktop does not insert an item")
        for repeat in range(3):
            before = count()
            trace_start = len(log())
            drag(browser_pid, 130, 95, app.pid, reenter=(repeat == 0))
            if outcome(before, trace_start, "Repeated Firefox drop"):
                assert copy("text/plain;charset=utf-8") == text.encode()
        passed("held-drag reentry and repeated Firefox drags remain responsive after cancellation and rejections")
        screenshot("browser-complete")
        close(browser_pid)

        # This private D-Bus session and XDG state prevent activation of an
        # existing desktop file manager or access to its saved session.
        env['WAYLAND_DEBUG'] = '1'
        start(["dbus-run-session", "--", "nautilus", "--new-window", str(fixtures)], "nautilus")
        env.pop('WAYLAND_DEBUG')
        wait_for(lambda: any(c["class"] == "org.gnome.Nautilus" for c in clients()), "Nautilus did not map", 30)
        manager = next(c for c in clients() if c["class"] == "org.gnome.Nautilus")
        assert not manager["xwayland"]
        focus(manager["pid"])
        time.sleep(2)
        key("a")
        screenshot("file-manager-ready")
        before = count()
        trace_start = len(log())
        source_start = len((root / 'nautilus.log').read_text())
        drag(manager["pid"], 120, 125, app.pid)
        if outcome(before, trace_start, "Nautilus file drop"):
            assert copy("text/uri-list") == (file.as_uri() + "\r\n").encode()
            source_copied('nautilus', source_start)
            passed("native Nautilus file drag imports an escaped path")
        else:
            focus(manager["pid"])
            key("a")
            key("c")
            focus(app.pid)
            key("v")
            wait_for(lambda: count() == before + 1, "Nautilus Copy/Paste workaround failed")
            assert copy("text/uri-list") == (file.as_uri() + "\r\n").encode()
            passed("real Nautilus Copy/Paste works around the rejected drag with an exact file reference")
        assert file.read_bytes() == original and image.read_bytes() == png
        passed("source files remain unchanged after native file and image drags")
        close(manager["pid"])
        if args.source_probe:
            previous = window(app.pid)['at'][:]
            if not args.sway:
                dispatch('hl.dsp.window.move({window="pid:' + str(app.pid) + '",x=' +
                         str(monitor['width'] - 740) + ',y=20,relative=false})')
            for mask in [3, 2, 4, 5, 7, 1]:
                canary = root / ('canary-' + str(mask) + '.txt')
                payload = ('Independent action mask ' + str(mask) + '\r\n  exact текст\t').encode()
                canary.write_bytes(payload)
                name = 'probe-' + str(mask)
                probe = start([str(args.source_probe.resolve()), str(mask), str(canary)], name)
                wait_for(lambda: any(c['pid'] == probe.pid for c in clients()), 'Probe did not map')
                probe_log = lambda: (root / (name + '.log')).read_text()
                before, trace_start = count(), len(log())
                drag(probe.pid, 100, 70, app.pid)
                if mask & 1:
                    wait_for(lambda: count() == before + 1, 'Copy-capable probe did not import')
                    wait_for(lambda: 'finished 1' in probe_log(), 'Source did not finish Copy')
                    assert copy('text/plain;charset=utf-8') == payload
                    assert re.search(r'wl_data_offer#\d+\.action\(1\)', log()[trace_start:])
                    assert 'deleted canary' not in probe_log()
                    passed(f'action mask {mask}: both peers select Copy; exact bytes and source preserved')
                else:
                    wait_for(lambda: 'cancelled' in probe_log(), 'Incompatible source was not cancelled')
                    assert count() == before and 'sent ' not in probe_log() and 'finished ' not in probe_log(), probe_log()
                    passed(f'action mask {mask}: incompatible source rejected without reading or completing Move')
                assert canary.read_bytes() == payload
                close(probe.pid)
                assert probe.wait(timeout=5) == 0
            if not args.sway:
                dispatch('hl.dsp.window.move({window="pid:' + str(app.pid) + '",x=' + str(previous[0]) + ',y=' + str(previous[1]) + ',relative=false})')
        if not args.sway:
            source, source_log = launch(args.binary, "copy-source")
            run([str(args.binary.resolve()), "--shelf", "copy-source", "add", "text", "Copy-only native source"],
                env=pantry_environments[source.pid])
            wait_for(lambda: "Added " in source_log(), "Copy source did not import its fixture")
            
            dispatch('hl.dsp.window.move({window="pid:' + str(source.pid) + '",x=' + str(20) + ',y=20,relative=false})')
            for name, mime, payload in [
                ("text", "text/plain;charset=utf-8", text.encode()),
                ("link", "text/uri-list", (url + "\r\n").encode()),
                ("file", "text/uri-list", (file.as_uri() + "\r\n").encode()),
                ("PNG", "image/png", png),
            ]:
                publisher = start(["wl-copy", "--foreground", "--type", mime], "copy-fixture-" + name, stdin=subprocess.PIPE)
                publisher.stdin.write(payload)
                publisher.stdin.close()
                time.sleep(0.3)
                focus(source.pid)
                before_source = source_log().count("Added ")
                key("v")
                wait_for(lambda: source_log().count("Added ") == before_source + 1, "Copy source paste failed")
                time.sleep(.6) # The jar arrives only after its shelf finishes.
                screenshot('native-source-ready-' + name)
                before = count()
                trace_start = len(log())
                source_trace_start = len(source_log())
                index = before_source
                width = window(source.pid)['size'][0]
                columns = max(1, int((width - 2 * 18 + 16) // (128 + 16)))
                x = 18 + 64 + index % columns * 144
                y = 40 + 18 + 64 + index // columns * 144
                drag(source.pid, int(x), int(y), app.pid)
                wait_for(lambda: count() == before + 1, "Copy-only native " + name + " did not import")
                copied_mime = "text/plain;charset=utf-8" if name == "link" else mime
                copied_payload = payload.removesuffix(b"\r\n") if name == "link" else payload
                assert copy(copied_mime) == copied_payload
                if name == "link":
                    assert b"text/uri-list" not in run(["wl-paste", "--list-types"]).splitlines()
                trace = log()[trace_start:]
                action = re.search(r"wl_data_offer#\d+\.action\(1\)", trace)
                enter = re.search(r"wl_data_device#\d+\.enter\(", trace)
                assert action and enter, "Expected Copy action and native enter"
                if args.expect_copy_rejection:
                    assert action.start() < enter.start(), "Expected legacy Hyprland early Copy action"
                else:
                    source_copied('copy-source', source_trace_start)
                passed("Hyprland negotiates Copy and imports exact " + name + " from an independent Pantry source")
            close(source.pid)
            assert source.wait(timeout=5) == 0
        close(app.pid)
        assert app.wait(timeout=5) == 0
        passed("clean shutdown after real application transfers with XWayland disabled")
        if args.sway:
            # Sway can close IPC before acknowledging exit. Its process status
            # below is the shutdown assertion, not the racing IPC response.
            subprocess.run(["swaymsg", "exit"], env=env, capture_output=True, timeout=12)
        else:
            dispatch("hl.dsp.exit()")
        assert compositor.wait(timeout=5) == 0
    except Exception as error:
        (root / "results.json").write_text(json.dumps({
            "passed": report, "blocked": blocked, "failure": str(error)
        }, indent=2) + "\n")
        raise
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
