"""Private native integration and visual qualification using synthetic shelf data."""
import json
import os
import subprocess
import time
import tomllib
from pathlib import Path


def prepare(root, env, rolling_pin_binary=None):
    config = root / "config/ing.ovenl.pantry"
    config.mkdir(parents=True)
    (config / "config.nix.toml").write_text("[animation]\nshelf = false\nitems = false\n")
    directory = root / "bin"
    directory.mkdir()
    executable = directory / "rolling-pin"
    executable.write_text('''#!/bin/sh
set -eu
for argument do printf '%s\\n' "$argument"; done > "$XDG_RUNTIME_DIR/pin-args"
if [ "$#" = 1 ]; then
    cat -- "$1" > "$XDG_RUNTIME_DIR/pinned.png"
else
    test "$#" = 0
    cat > "$XDG_RUNTIME_DIR/pinned.png"
fi
if [ -n "${PANTRY_TEST_ROLLING_PIN_BINARY:-}" ]; then
    exec "$PANTRY_TEST_ROLLING_PIN_BINARY" "$@" < "$XDG_RUNTIME_DIR/pinned.png"
fi
''')
    executable.chmod(0o700)
    env["PATH"] = str(directory) + os.pathsep + env["PATH"]
    if rolling_pin_binary:
        env["PANTRY_TEST_ROLLING_PIN_BINARY"] = str(rolling_pin_binary.resolve())


def exercise(a11y, root, binary, run, wait, settings, windows, capture):
    from PIL import Image

    def screenshot(name):
        time.sleep(0.7)
        path = root / name
        capture(path)
        rect = settings()[0]["rect"]
        with Image.open(path) as image:
            image.crop((rect["x"], rect["y"], rect["x"] + rect["width"], rect["y"] + rect["height"])).save(path)

    def verify_real_pin(name):
        real_binary = a11y.env.get("PANTRY_TEST_ROLLING_PIN_BINARY")
        if not real_binary:
            return
        def presented():
            result = run([real_binary, "status", "--json"], check=False)
            return result.returncode == 0 and json.loads(result.stdout)["pin_count"] == 1
        wait(presented, "real Rolling Pin presented the image")
        capture(root / name)
        run([real_binary, "close-all"])

    def bounds(label, prefix=False):
        if label == "Rename…":
            nodes = [item["node"] for item in a11y.scan() if item["name"] == label]
            extents = [a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0] for node in nodes]
            if extents:
                return min(extents, key=lambda rect: rect[0])
        node = a11y.find(label, "org.a11y.atspi.Action", prefix=prefix)
        return a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]

    def pointer_at(label, app_id="ing.ovenl.pantry.settings", right=False, prefix=False, click=False, screenshot_name=None):
        app_id_pattern = app_id.replace(".", "[.]")
        run(["swaymsg", f'[app_id="^{app_id_pattern}$"] focus'])
        if isinstance(label, tuple):
            x, y = label
            width = height = 0
        else:
            x, y, width, height = bounds(label, prefix)
        rect = next(window["rect"] for window in windows() if window["app_id"] == app_id)
        pointer = subprocess.Popen([str(Path(binary).parent / "examples/input_driver")], env=a11y.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        try:
            assert pointer.stdout.readline().strip() == "ready"
            commands = [f'move {rect["x"] + x + width // 2} {rect["y"] + y + height // 2} 1280 960']
            if right:
                commands += ["right-press", "right-release"]
            elif click:
                commands += ["press", "release"]
            for command in commands:
                pointer.stdin.write(command + "\n")
                pointer.stdin.flush()
                assert pointer.stdout.readline().strip() == "ok"
                time.sleep(0.12)
            if screenshot_name:
                if app_id == "ing.ovenl.pantry.settings":
                    screenshot(screenshot_name)
                else:
                    time.sleep(0.2)
                    capture(root / screenshot_name)
        finally:
            pointer.stdin.write("quit\n")
            pointer.stdin.flush()
            pointer.wait(timeout=5)

    for name in ("Main Shelf", "g3", "pantry-4b0694fb"):
        run([binary, "--shelf", name, "new", "--background"])
    run([binary, "settings"])
    a11y.find("g3", "org.a11y.atspi.Action")
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] floating enable, resize set width 1024 px height 768 px'])
    (root / "portal-scheme").write_text("1")
    time.sleep(0.4)
    a11y.click("Application Settings")
    a11y.find("Rolling Pin integration", "org.a11y.atspi.Action")
    screenshot("application-settings-dark.png")
    a11y.click("Rolling Pin integration")
    a11y.click("Apply")
    config = root / "config/ing.ovenl.pantry/config.toml"
    wait(lambda: config.exists() and tomllib.loads(config.read_text()).get("integrations", {}).get("rolling_pin") is True, "integration enabled through Settings")

    image_path = root / "original image.png"
    Image.new("RGB", (80, 60), (41, 126, 206)).save(image_path)
    original = image_path.read_bytes()
    subprocess.run([binary, "--shelf", "g3", "add"], input=original, env=a11y.env, timeout=15, check=True, capture_output=True)
    run([binary, "--shelf", "g3", "add", "text", "A text note"])
    run([binary, "--shelf", "g3", "show"])
    wait(lambda: any(window["app_id"] == "ing.ovenl.pantry" for window in windows()), "image shelf visible")
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] move scratchpad'])
    def image_presented():
        path = root / "shelf-ready.png"
        capture(path)
        with Image.open(path) as image:
            return sum(count for count, color in image.convert("RGB").getcolors(image.width * image.height) if color == (41, 126, 206)) > 100
    wait(image_presented, "shelf image pixels presented before native input")
    # Shelf hit targets follow the default 128px grid (18px padding, 40px header).
    pointer_at((82, 122), "ing.ovenl.pantry", right=True, screenshot_name="shelf-pin-menu.png")
    pointer_at((102, 157), "ing.ovenl.pantry", click=True)
    wait(lambda: (root / "pinned.png").exists() and (root / "pinned.png").read_bytes() == original, "Rolling Pin received image")
    assert (root / "pinned.png").read_bytes() == original
    assert (root / "pin-args").read_text() == ""
    assert image_path.read_bytes() == original
    verify_real_pin("rolling-pin-from-stdin.png")

    # A reference uses one literal positional path, independently of stdin pins.
    (root / "pinned.png").unlink()
    run([binary, "--shelf", "g3", "add", "files", str(image_path)])
    pointer_at((370, 122), "ing.ovenl.pantry", right=True)
    pointer_at((390, 157), "ing.ovenl.pantry", click=True)
    wait(lambda: (root / "pinned.png").exists() and (root / "pinned.png").read_bytes() == original, "Rolling Pin received image reference")
    assert (root / "pin-args").read_text() == str(image_path) + "\n"
    assert image_path.read_bytes() == original
    verify_real_pin("rolling-pin-from-file.png")

    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] scratchpad show'])
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] focus'])
    a11y.click("Rolling Pin integration")
    a11y.click("Apply")
    wait(lambda: tomllib.loads(config.read_text())["integrations"]["rolling_pin"] is False, "integration disabled live")
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] move scratchpad'])
    pointer_at((82, 122), "ing.ovenl.pantry", right=True, screenshot_name="shelf-pin-disabled.png")
    a11y.key("Escape")

    # Reset the writable override and inherit the same Nix option.
    managed = root / "config/ing.ovenl.pantry/config.nix.toml"
    managed.write_text("[integrations]\nrolling_pin = true\n")
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] scratchpad show'])
    run([binary, "settings"])
    a11y.click("Reset Rolling Pin integration to default")
    a11y.click("Apply")
    wait(lambda: "rolling_pin" not in tomllib.loads(config.read_text()).get("integrations", {}), "integration reset to Nix inheritance")
    assert not any(item["name"] == "From Nix defaults" for item in a11y.scan())
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] move scratchpad'])
    (root / "pinned.png").unlink()
    pointer_at((226, 122), "ing.ovenl.pantry", right=True, screenshot_name="shelf-text-menu.png")
    a11y.key("Escape")
    run([binary, "--shelf", "g3", "hide"])

    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] scratchpad show'])
    run([binary, "settings"])
    a11y.click("g3")
    pointer_at("g3", right=True)
    pointer_at("Rename…", screenshot_name="shelf-menu-dark.png")
    a11y.key("Escape")
    a11y.click("pantry-4b0694fb")
    a11y.click("Delete…")
    a11y.find("Delete shelf?")
    screenshot("delete-shelf-dark.png")
    a11y.key("Return")
    wait(lambda: not any(item["name"] == "Delete shelf?" for item in a11y.scan()), "Enter cancels focused delete dialog")
    assert (root / "data/ing.ovenl.pantry/pantry-4b0694fb").is_dir()

    (root / "portal-scheme").write_text("2")
    time.sleep(0.4)
    a11y.click("Delete…")
    screenshot("delete-shelf-light.png")
    a11y.key("Escape")
    (root / "portal-scheme").write_text("1")
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] resize set width 560 px height 425 px'])
    time.sleep(0.4)
    a11y.click("Delete…")
    screenshot("delete-shelf-minimum.png")
    rect = settings()[0]["rect"]
    for label in ("Cancel", "Delete shelf"):
        x, y, width, height = bounds(label)
        assert x >= 0 and y >= 0 and x + width <= rect["width"] and y + height <= rect["height"], (label, rect, (x, y, width, height))
    a11y.key("Escape")
    assert (root / "data/ing.ovenl.pantry/pantry-4b0694fb").is_dir()
    print("Rolling Pin: Settings/Nix inheritance, live menu visibility, original PNG delivery, text menu, delete focus/cancel and dark/light/minimum designs passed", flush=True)
