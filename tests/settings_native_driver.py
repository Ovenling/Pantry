"""Native AT-SPI actions and keyboard input for the private Settings fixtures."""
import ast
import json
import os
import re
from pathlib import Path
import shutil
import time
import tomllib


class Accessibility:
    def __init__(self, root, env, start, run, wait, backend):
        self.root, self.env = root, env
        self.run, self.wait, self.backend = run, wait, backend
        launcher = env.get("PANTRY_TEST_AT_SPI_LAUNCHER") or shutil.which("at-spi-bus-launcher")
        assert launcher and shutil.which("gdbus"), "AT-SPI launcher and gdbus are required"
        bus_path = root / "session-bus"
        env["DBUS_SESSION_BUS_ADDRESS"] = "unix:path=" + str(bus_path)
        start(["dbus-daemon", "--session", "--nofork", "--address=" + env["DBUS_SESSION_BUS_ADDRESS"]], "session-bus.log")
        wait(bus_path.exists, "private session bus ready")
        start([launcher, "--launch-immediately", "--a11y=1", "--screen-reader=1"], "accessibility-bus.log")
        address = []
        def ready():
            result = run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", "org.a11y.Bus.GetAddress"], check=False)
            if result.returncode:
                return False
            address[:] = [ast.literal_eval(result.stdout)[0]]
            return True
        wait(ready, "private accessibility bus ready")
        self.address = address[0]
        env["AT_SPI_BUS_ADDRESS"] = self.address
        registry = str(Path(launcher).parent / "at-spi2-registryd")
        start([registry], "accessibility-registry.log")
        if backend == "wayland":
            start(["wtype", "-s", "600000"], "keyboard.log")
        self.nodes = []

    def call(self, node, method, *args, check=True):
        destination, path = node
        result = self.run(["gdbus", "call", "--address", self.address, "--dest", destination,
                           "--object-path", path, "--method", method, *(["--"] if args else []), *map(str, args)], check=check)
        text = result.stdout.strip().replace("objectpath ", "").replace("uint32 ", "").replace("int32 ", "")
        if not check and result.returncode:
            return None
        text = re.sub(r"@a(?:\([^)]*\)|s)\s*", "", text)
        if text in ("(true,)", "(false,)"):
            return (text == "(true,)",)
        return ast.literal_eval(text)

    def name(self, node):
        destination, path = node
        result = self.run(["gdbus", "call", "--address", self.address, "--dest", destination,
                           "--object-path", path, "--method", "org.freedesktop.DBus.Properties.Get",
                           "org.a11y.atspi.Accessible", "Name"], check=False)
        if result.returncode:
            return ""
        text = result.stdout.strip()
        assert text.startswith("(<") and text.endswith(">,)"), text
        return ast.literal_eval(text[2:-3])

    def scan(self):
        root = ("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root")
        queue, seen, nodes = [root], set(), []
        while queue:
            node = tuple(queue.pop())
            if node in seen or len(seen) > 512:
                continue
            seen.add(node)
            children = self.call(node, "org.a11y.atspi.Accessible.GetChildren", check=False)
            if children:
                queue.extend(children[0])
            if node == root:
                continue
            name = self.name(node)
            role = self.call(node, "org.a11y.atspi.Accessible.GetRole", check=False)
            nodes.append(dict(node=node, name=name, role=role[0] if role else ""))
        self.nodes = nodes
        (self.root / "accessibility-tree.json").write_text(json.dumps(nodes, indent=2))
        return nodes

    def find(self, name, interface=None, prefix=False, role=None, *, enabled=False):
        found = []
        def lookup():
            for item in self.scan():
                if not (item["name"].startswith(name) if prefix else item["name"] == name):
                    continue
                if role and item["role"] != role:
                    continue
                if interface:
                    interfaces = self.call(item["node"], "org.a11y.atspi.Accessible.GetInterfaces", check=False)
                    if not interfaces or interface not in interfaces[0]:
                        continue
                # The sidebar menu can have the same label as a disabled toolbar action.
                if enabled and not self.enabled(item["node"]):
                    continue
                found[:] = [item["node"]]
                return True
            return False
        self.wait(lookup, f"accessible control {name!r}")
        return found[0]

    def click(self, name, prefix=False):
        node = self.find(name, "org.a11y.atspi.Action", prefix, enabled=True)
        result = self.call(node, "org.a11y.atspi.Action.DoAction", 0)
        assert result == (True,), (name, result)

    def enabled(self, node):
        state = self.call(node, "org.a11y.atspi.Accessible.GetState", check=False)
        return state and bool(state[0][0] & (1 << 8))  # AT_SPI_STATE_ENABLED

    def text(self, name):
        node = self.find(name, "org.a11y.atspi.Text", role=79)
        return self.call(node, "org.a11y.atspi.Text.GetText", 0, -1)[0]

    def key(self, name):
        command = (["wtype", "-M", "shift", "-k", "Tab", "-m", "shift", "-s", "120"] if name == "shift+Tab" else ["wtype", "-k", name, "-s", "120"]) if self.backend == "wayland" else ["xdotool", "key", "--clearmodifiers", name]
        self.run(command)

    def keyboard_check(self, capture, close_settings):
        if self.backend == "x11":
            self.run(["xdotool", "windowfocus", str(self.window_id)])
        original = float(self.text("Square size"))
        increase = self.find("Increase Square size", "org.a11y.atspi.Action")
        assert self.call(increase, "org.a11y.atspi.Component.GrabFocus") == (True,)
        self.wait(lambda: bool(self.call(increase, "org.a11y.atspi.Accessible.GetState")[0][0] & (1 << 12)), "stepper keyboard focus")
        capture(self.root / "settings-keyboard-focus.png")
        self.key("space")
        self.wait(lambda: float(self.text("Square size")) == original + 1, "Space edits an inherited value")
        close_settings()
        self.find("Apply changes before closing?")
        cancel = self.find("Keep editing", "org.a11y.atspi.Action")
        assert self.call(cancel, "org.a11y.atspi.Component.GrabFocus") == (True,)
        self.key("Return")
        self.wait(lambda: not any(item["name"] == "Apply changes before closing?" for item in self.scan()), "Return activates Keep editing")
        field = self.find("Square size", "org.a11y.atspi.Text", role=79)
        assert self.call(field, "org.a11y.atspi.Component.GrabFocus") == (True,)
        self.wait(lambda: bool(self.call(field, "org.a11y.atspi.Accessible.GetState")[0][0] & (1 << 12)), "numeric field focus")
        self.key("Tab")
        increase = self.find("Increase Square size", "org.a11y.atspi.Action")
        self.wait(lambda: bool(self.call(increase, "org.a11y.atspi.Accessible.GetState")[0][0] & (1 << 12)), "Tab reaches numeric stepper")
        apply = self.find("Apply", "org.a11y.atspi.Action")
        def above_footer():
            _, y, _, height = self.call(increase, "org.a11y.atspi.Component.GetExtents", 0)[0]
            _, footer_y, _, _ = self.call(apply, "org.a11y.atspi.Component.GetExtents", 0)[0]
            return 0 <= y and y + height <= footer_y
        self.wait(above_footer, "focused stepper scrolls above the fixed footer")
        capture(self.root / "settings-stepper-focus.png")
        self.key("shift+Tab")
        self.wait(lambda: bool(self.call(field, "org.a11y.atspi.Accessible.GetState")[0][0] & (1 << 12)), "Shift-Tab returns to numeric field")
        reset = self.find("Reset Square size to default", "org.a11y.atspi.Action")
        assert self.call(reset, "org.a11y.atspi.Component.GrabFocus") == (True,)
        self.key("space")
        self.wait(lambda: float(self.text("Square size")) == original, "Space restores inheritance")
        print("Native keyboard focus, Tab navigation and Space activation: passed", flush=True)

    def enter(self, name, value):
        if self.backend == "x11":
            self.run(["xdotool", "windowfocus", str(self.window_id)])
        else:
            self.run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] focus'])
        self.wait(lambda: not any(item["name"] == "Working…" for item in self.scan()), "focus refresh completed before native typing")
        node = self.find(name, "org.a11y.atspi.Text", role=79)
        self.wait(lambda: self.enabled(node), f"editable field {name!r}")
        assert self.call(node, "org.a11y.atspi.Component.GrabFocus") == (True,)
        self.wait(lambda: bool(self.call(node, "org.a11y.atspi.Accessible.GetState")[0][0] & (1 << 12)), f"focused field {name!r}")
        if self.backend == "wayland":
            self.run(["wtype", "-M", "ctrl", "-k", "a", "-m", "ctrl"])
        else:
            self.run(["xdotool", "key", "--clearmodifiers", "ctrl+a"])
        for index, char in enumerate(value):
            if self.backend == "wayland":
                self.run(["wtype", char, "-s", "150"])
            else:
                self.run(["xdotool", "type", "--clearmodifiers", char])
            with (self.root / "keyboard-trace.jsonl").open("a") as trace:
                trace.write(json.dumps(dict(field=name, expected=value[:index + 1], text=self.call(node, "org.a11y.atspi.Text.GetText", 0, -1), state=self.call(node, "org.a11y.atspi.Accessible.GetState"))) + "\n")
            self.wait(lambda: self.call(node, "org.a11y.atspi.Text.GetText", 0, -1)[0] == value[:index + 1], f"native key {char!r} in {name}")
        self.wait(lambda: self.text(name) == value, f"native keyboard edit {name}")


def exercise_settings(a11y, root, binary, run, wait, windows, settings, close_settings):
    """Drive real controls and inspect persisted results, never implementation-only hooks."""
    print("Native interaction: drafts and inheritance", flush=True)
    for name in ("work", "personal"):
        run([binary, "--shelf", name, "new", "--background"])
    run([binary, "settings"])
    a11y.window_id = settings()[0]["id"]
    a11y.find("work", "org.a11y.atspi.Action")
    a11y.enter("Square size", "160")
    assert not (root / "config/ing.ovenl.pantry/config.toml").exists(), "draft changed active settings before Apply"
    a11y.click("work")
    assert a11y.text("Square size") == "160", "shelf did not resolve pending global draft"
    a11y.enter("Square size", "96")
    a11y.click("personal")
    assert a11y.text("Square size") == "160"
    a11y.click("work", prefix=True)
    run([binary, "settings"])
    assert a11y.text("Square size") == "96", "repeat launch or navigation lost a draft"
    a11y.click("Apply")
    global_file = root / "config/ing.ovenl.pantry/config.toml"
    shelf_file = root / "config/ing.ovenl.pantry/shelves/work.toml"
    wait(lambda: global_file.exists() and shelf_file.exists(), "all edited scopes saved")
    assert "160" in global_file.read_text()
    saved = tomllib.loads(shelf_file.read_text())
    assert saved["view"] == {"square_size": 96.0}, saved
    assert len(windows()) == 1, "Apply revealed a hidden shelf"
    a11y.click("Reset Square size to default")
    a11y.click("Apply")
    wait(lambda: "square_size" not in tomllib.loads(shelf_file.read_text())["view"], "individual reset saved")
    assert a11y.text("Square size") == "160"

    print("Native interaction: validation and close cancellation", flush=True)
    a11y.enter("Row width", "999")
    before = shelf_file.read_bytes()
    # AccessKit AT-SPI currently reports Enabled for disabled push buttons; exercise denial.
    a11y.call(a11y.find("Apply", "org.a11y.atspi.Action"), "org.a11y.atspi.Action.DoAction", 0)
    assert shelf_file.read_bytes() == before
    a11y.enter("Row width", "200")
    close_settings()
    a11y.find("Apply changes before closing?")
    cancel = a11y.find("Keep editing", "org.a11y.atspi.Action")
    assert a11y.call(cancel, "org.a11y.atspi.Component.GrabFocus") == (True,)
    a11y.key("Return")
    assert a11y.text("Row width") == "200", "Keep editing lost the draft"
    assert shelf_file.read_bytes() == before
    close_settings()
    a11y.find("Apply changes before closing?")
    a11y.click("Discard changes")
    wait(lambda: not settings(), "Discard close did not close Settings")
    assert shelf_file.read_bytes() == before
    run([binary, "settings"])
    wait(lambda: len(settings()) == 1, "Settings reopened after discarding")
    a11y.window_id = settings()[0]["id"]

    print("Native interaction: external conflict and explicit resolution", flush=True)
    a11y.click("Reset Square size to default")
    a11y.enter("Square size", "192")
    run([binary, "config", "set", "--global", "view.square_size", "128"])
    a11y.click("Apply")
    a11y.find("Setting changed elsewhere")
    a11y.click("Cancel")
    assert "128" in global_file.read_text(), "conflict cancellation overwrote external value"
    a11y.click("Review conflicts…")
    a11y.click("Keep my change")
    a11y.click("Apply")
    wait(lambda: "192" in global_file.read_text(), "resolved conflict saved")

    print("Native interaction: deleted draft and confirmed empty recovery", flush=True)
    a11y.click("work", prefix=True)
    a11y.enter("Row width", "224")
    run([binary, "clear", "work", "--accept-clear"])
    run([binary, "settings"])
    a11y.find("Shelf deleted. Its unapplied settings draft is retained.")
    a11y.click("Re-create…")
    a11y.find("Re-create empty shelf?")
    a11y.click("Cancel")
    assert not shelf_file.exists()
    a11y.click("Re-create…")
    a11y.click("Re-create empty shelf")
    wait(shelf_file.exists, "empty recovered shelf settings saved")
    assert tomllib.loads(shelf_file.read_text())["view"] == {"row_width": 224.0}
    assert not (root / "data/ing.ovenl.pantry/work/manifest.json").exists(), "re-creation falsely restored deleted contents"
    assert len(windows()) == 1
    a11y.scan()
    print("Native interaction: passed", flush=True)


def exercise_coexistence(a11y, root, binary, run, wait, windows):
    """Settings reloads preserve native selection, clipboard ownership, and content history."""
    print("Native coexistence: selection, clipboard, history and hidden reload", flush=True)
    for text in ("Alpha", "Beta"):
        run([binary, "--shelf", "work", "add", "--background", "text", text])
    manifest = root / "data/ing.ovenl.pantry/work/manifest.json"
    def ids():
        return [item["id"] for item in json.loads(manifest.read_bytes())["items"]]
    wait(lambda: manifest.exists() and len(ids()) == 2, "two synthetic notes committed")
    original = ids()

    def focus_shelf():
        shelf = next(window for window in windows() if window["app_id"] == "ing.ovenl.pantry")
        if a11y.backend == "wayland":
            run(["swaymsg", '[app_id="ing.ovenl.pantry"] focus'])
        else:
            run(["xdotool", "windowfocus", str(shelf["id"])])

    def key(name, ctrl=False, shift=False):
        if a11y.backend == "wayland":
            run(["wtype", *(["-M", "ctrl"] if ctrl else []), *(["-M", "shift"] if shift else []), "-k", name,
                 *(["-m", "shift"] if shift else []), *(["-m", "ctrl"] if ctrl else []), "-s", "120"])
        else:
            run(["xdotool", "key", "--clearmodifiers", ("ctrl+" if ctrl else "") + ("shift+" if shift else "") + name])

    def clipboard():
        command = ["wl-paste", "-n", "-t", "text/plain;charset=utf-8"] if a11y.backend == "wayland" else ["xclip", "-selection", "clipboard", "-out", "-target", "text/plain;charset=utf-8"]
        result = run(command, check=False)
        return result.stdout if result.returncode == 0 else None

    run([binary, "--shelf", "work", "show"])
    wait(lambda: len(windows()) == 2, "shelf and Settings coexist")
    focus_shelf()
    key("End")
    key("c", ctrl=True)
    wait(lambda: clipboard() == "Beta", "native clipboard selection")

    # Apply through real Settings controls while the shelf has an active selection/offer.
    a11y.click("Shelf Defaults", prefix=True)
    a11y.enter("Row width", "240")
    a11y.click("Apply")
    wait(lambda: "240" in (root / "config/ing.ovenl.pantry/config.toml").read_text(), "coexisting GUI save")
    focus_shelf()
    key("c", ctrl=True)
    wait(lambda: clipboard() == "Beta", "settings Apply preserved shelf selection")
    assert ids() == original, "settings mutated content or identities"
    key("z", ctrl=True)
    wait(lambda: ids() == original[:1], "settings did not consume content Undo")
    key("z", ctrl=True, shift=True)
    wait(lambda: ids() == original, "content Redo retained stable identities")
    key("End")
    key("c", ctrl=True)
    run([binary, "--shelf", "work", "hide"])
    wait(lambda: len(windows()) == 1, "shelf hidden beside Settings")
    run([binary, "config", "set", "--global", "theme", "nord"])
    assert len(windows()) == 1 and ids() == original
    wait(lambda: clipboard() == "Beta", "hidden reload preserved clipboard offer")
    run([binary, "--shelf", "work", "show"])
    wait(lambda: len(windows()) == 2, "reveal after settings reload")
    focus_shelf()
    key("c", ctrl=True)
    wait(lambda: clipboard() == "Beta", "hidden reload preserved selection on reveal")
    run([binary, "--shelf", "work", "hide"])
    wait(lambda: len(windows()) == 1, "coexistence fixture parked shelf")
    print("Native coexistence: passed", flush=True)


def exercise_failure_recovery(a11y, root, binary, run, wait, windows, settings, close_settings):
    print("Native recovery: raw files, damaged scope, partial close Apply and retry", flush=True)
    global_file = root / "config/ing.ovenl.pantry/config.toml"
    a11y.click("Shelf Defaults", prefix=True)
    global_file.write_text('theme = "dracula"\n[view]\nsquare_size = 176\nrow_width = 240\n')
    run([binary, "settings"])
    wait(lambda: a11y.text("Square size") == "176", "raw file refreshed on repeated focus")
    a11y.enter("Row width", "224")
    global_file.write_text('theme = "nord"\n[view]\nsquare_size = 176\nrow_width = 240\n')
    a11y.click("Apply")
    wait(lambda: tomllib.loads(global_file.read_text())["view"]["row_width"] == 224, "unrelated external field merged")
    assert tomllib.loads(global_file.read_text())["theme"] == "nord"

    a11y.enter("Square size", "160")
    a11y.click("personal", prefix=True)
    a11y.enter("Row width", "200")
    shelf_file = root / "config/ing.ovenl.pantry/shelves/personal.toml"
    shelf_file.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    shelf_file.write_text('version = 99')
    shelf_file.chmod(0o600)
    result = run([binary, "config", "set", "--global", "theme", "gruvbox"])
    assert "next starts" in result.stdout, "CLI omitted a failed running-shelf reload notice"
    close_settings()
    a11y.find("Apply changes before closing?")
    a11y.click("Apply changes")
    wait(lambda: tomllib.loads(global_file.read_text())["view"]["square_size"] == 160, "independent global scope saved")
    a11y.find("Repair this file externally. Pantry will not overwrite it automatically.")
    assert settings(), "partial close Apply lost the failed draft or closed Settings"
    assert shelf_file.read_text() == 'version = 99', "unsupported settings were overwritten"
    global_inode = global_file.stat().st_ino
    shelf_file.write_text('version = 1\n[view]\n')
    a11y.click("Retry")
    wait(lambda: a11y.text("Row width") == "200", "repair retained the draft")
    a11y.click("Apply")
    wait(lambda: tomllib.loads(shelf_file.read_text())["view"].get("row_width") == 200, "failed scope retry saved")
    assert global_file.stat().st_ino == global_inode, "retry rewrote the successful global scope"
    wait(lambda: not settings(), "close Apply did not finish closing after all drafts saved")
    run([binary, "settings"])
    wait(lambda: len(settings()) == 1, "reopen after completing the pending close")
    a11y.window_id = settings()[0]["id"]
    assert len(windows()) == 1
    print("Native recovery: passed", flush=True)
