#!/usr/bin/env python3
"""Exercise software-rendered shelves and native drag in a private Wayland session."""
import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time


def wait(predicate, label, seconds=15):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError(label)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--driver", type=Path, required=True)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    root = Path(tempfile.mkdtemp(prefix="pantry-native-software-", dir="/tmp"))
    print("Artifacts:", root, flush=True)
    env = dict(os.environ)
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK",
                "DBUS_SESSION_BUS_ADDRESS", "HYPRLAND_INSTANCE_SIGNATURE"):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"),
               XDG_CONFIG_HOME=str(root / "config"), XDG_CACHE_HOME=str(root / "cache"),
               XDG_CURRENT_DESKTOP="sway",
               WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman")
    config = root / "sway.conf"
    config.write_text("output HEADLESS-1 resolution 1600x900\n"
                      "output * bg #264557 solid_color\n"
                      "default_border pixel 0\nxwayland disable\n"
                      "for_window [app_id=\"ing.ovenl.pantry\"] floating enable\n")
    processes, logs = [], []

    def start(command, name, **kwargs):
        log = (root / name).open("w")
        logs.append(log)
        process = subprocess.Popen(command, env=env, stdout=log, stderr=log, **kwargs)
        processes.append(process)
        return process

    def run(command):
        return subprocess.run(command, env=env, check=True, capture_output=True, timeout=15).stdout

    def windows():
        tree = json.loads(run(["swaymsg", "-r", "-t", "get_tree"]))

        def visit(node):
            found = [node] if node.get("app_id") == "ing.ovenl.pantry" else []
            for child in node.get("nodes", []) + node.get("floating_nodes", []):
                found.extend(visit(child))
            return found

        return {window["name"].split(" · ", 1)[-1]: window for window in visit(tree)}

    try:
        start(["sway", "--unsupported-gpu", "-c", str(config)], "sway.log")
        wait(lambda: list(root.glob("wayland-*.lock")) and list(root.glob("sway-ipc.*.sock")), "Sway")
        env["WAYLAND_DISPLAY"] = next(p.name[:-5] for p in root.glob("wayland-*.lock"))
        env["SWAYSOCK"] = str(next(root.glob("sway-ipc.*.sock")))
        daemon = start([binary, "--daemon", "--managed-shelf", "Source",
                        "--managed-shelf", "Target"], "pantry.log")
        wait(lambda: (root / "ing.ovenl.pantry" / "Source.sock").exists(), "daemon")
        run([binary, "--shelf", "Source", "show"])
        run([binary, "--shelf", "Target", "show"])
        wait(lambda: set(windows()) == {"Source", "Target"}, "two shelf windows")
        for name, x in (("Source", 20), ("Target", 800)):
            wid = windows()[name]["id"]
            run(["swaymsg", f"[con_id={wid}] floating enable, resize set 640 400, move position {x} 20"])
        run([binary, "--shelf", "Source", "add", "text", "Native software drag"])
        source_manifest = root / "data" / "ing.ovenl.pantry" / "Source" / "manifest.json"
        wait(lambda: source_manifest.exists() and len(json.loads(source_manifest.read_text())["items"]) == 1,
             "source item")
        driver = subprocess.Popen([str(args.driver.resolve())], env=env,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True)
        processes.append(driver)
        wait(lambda: select.select([driver.stdout], [], [], 0.1)[0], "input driver")
        assert driver.stdout.readline().strip() == "ready"

        def pointer(command):
            driver.stdin.write(command + "\n")
            driver.stdin.flush()
            wait(lambda: select.select([driver.stdout], [], [], 0.1)[0], "pointer event")
            assert driver.stdout.readline().strip() == "ok"
            time.sleep(0.1)

        source = windows()["Source"]["rect"]
        time.sleep(0.6)
        run(["grim", str(root / "before-drag.png")])
        sx, sy = source["x"] + 80, source["y"] + 120
        tx, ty = 720, 600  # Empty compositor background cancels the transfer.
        pointer(f"move {sx} {sy} 1600 900")
        pointer("press")
        pointer(f"move {sx + 40} {sy} 1600 900")
        pointer(f"move {tx} {ty} 1600 900")
        time.sleep(0.35)
        run(["grim", str(root / "during-drag.png")])
        pointer("release")
        run(["grim", str(root / "after-drag.png")])
        wait(lambda: "Native drag started" in (root / "pantry.log").read_text(),
             "native drag input")
        wait(lambda: "Drag cancelled" in (root / "pantry.log").read_text(),
             "native drag cancellation")
        assert len(json.loads(source_manifest.read_text())["items"]) == 1
        assert daemon.poll() is None
        run([binary, "--stop-daemon"])
        assert daemon.wait(timeout=10) == 0
        print("PASS: two software windows, visible item, native drag input, graceful shutdown", flush=True)
    finally:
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


if __name__ == "__main__":
    main()
