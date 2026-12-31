"""Native shelf lifecycle and footer checks on private synthetic stores."""
import json
import time
import tomllib
import subprocess
from pathlib import Path


def exercise(a11y, root, binary, run, wait, windows, settings, capture, backend):
    from PIL import Image

    def screenshot(name, app_id="ing.ovenl.pantry.settings"):
        time.sleep(0.2)
        path = root / name
        if backend == "x11" and app_id == "ing.ovenl.pantry.settings":
            run(["xdotool", "windowraise", str(settings()[0]["id"])])
            time.sleep(0.1)
        capture(path)
        if backend == "wayland":
            window = next(window for window in windows() if window["app_id"] == app_id)
            rect = window["rect"]
            with Image.open(path) as image:
                image.crop((rect["x"], rect["y"], rect["x"] + rect["width"], rect["y"] + rect["height"])).save(path)

    def extent(name):
        node = a11y.find(name)
        return a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]

    run([binary, "--shelf", "Main Shelf", "new", "--background"])
    run([binary, "--shelf", "Work", "new", "--background"])
    run([binary, "settings"])
    a11y.click("Work")
    a11y.find('Settings for shelf "Work"')
    names = [item["name"] for item in a11y.scan()]
    assert not any("Override individual fields" in name or "Defaults for shelves" in name for name in names)
    a11y.click("Add shelf…")
    a11y.enter("Shelf name", "Research")
    a11y.click("Add shelf")
    wait(lambda: (root / "data/ing.ovenl.pantry/Research").exists(), "new shelf created")
    a11y.find('Settings for shelf "Research"')
    assert len(windows()) == 1, "Add revealed the shelf"
    a11y.enter("Square size", "96")
    # Rename a shelf with real content while it is open, and retain a settings draft.
    run([binary, "--shelf", "Research", "add", "text", "Preserved through rename"])
    wait(lambda: (root / "data/ing.ovenl.pantry/Research/manifest.json").exists(), "content persisted before rename")
    original_content = {path.name: path.read_bytes() for path in (root / "data/ing.ovenl.pantry/Research/objects").iterdir()}
    run([binary, "--shelf", "Research", "show"])
    wait(lambda: len(windows()) == 2, "shelf visible before rename")
    a11y.click("Rename…")
    a11y.enter("Shelf name", "Reading")
    a11y.click("Rename")
    wait(lambda: (root / "data/ing.ovenl.pantry/Reading/manifest.json").exists() and not (root / "data/ing.ovenl.pantry/Research").exists(), "rename completed")
    a11y.find('Settings for shelf "Reading"')
    assert a11y.text("Square size") == "96", "rename lost unapplied draft"
    wait(lambda: any(window["name"].endswith("Reading") for window in windows() if window["app_id"] == "ing.ovenl.pantry"), "renamed visible shelf reopened")
    renamed_content = {path.name: path.read_bytes() for path in (root / "data/ing.ovenl.pantry/Reading/objects").iterdir()}
    assert original_content == renamed_content
    assert b"Preserved through rename" in renamed_content.values()
    a11y.click("Apply")
    wait(lambda: (root / "config/ing.ovenl.pantry/shelves/Reading.toml").exists(), "renamed shelf draft saved")
    assert tomllib.loads((root / "config/ing.ovenl.pantry/shelves/Reading.toml").read_text())["view"]["square_size"] == 96
    a11y.click("Delete…")
    a11y.find("Delete shelf?")
    a11y.click("Cancel")
    assert (root / "data/ing.ovenl.pantry/Reading").is_dir(), "Cancel deleted shelf"

    # Global default hides live shelf headers, and a per-shelf override restores one.
    a11y.click("Shelf Defaults", prefix=True)
    before = extent("Theme")
    a11y.enter("Row width", "2")
    assert extent("Theme") == before, "invalid input moved form"
    a11y.enter("Row width", "224")
    assert extent("Theme") == before, "valid input moved form"
    a11y.click("Theme")
    a11y.click("Catppuccin Mocha")
    a11y.click("Hide shelf names")
    a11y.click("Apply")
    global_file = root / "config/ing.ovenl.pantry/config.toml"
    wait(lambda: global_file.exists() and tomllib.loads(global_file.read_text()).get("view", {}).get("hide_shelf_name"), "global hidden header saved")
    screenshot("shelf-hidden-header.png", "ing.ovenl.pantry")
    a11y.click("Reading")
    a11y.click("Hide shelf names")
    a11y.click("Apply")
    shelf_file = root / "config/ing.ovenl.pantry/shelves/Reading.toml"
    wait(lambda: tomllib.loads(shelf_file.read_text())["view"].get("hide_shelf_name") is False, "shelf header override saved")
    screenshot("shelf-visible-header.png", "ing.ovenl.pantry")
    screenshot("settings-shelf.png")

    a11y.click("Main Shelf")
    for name in ("Rename…", "Delete…"):
        node = a11y.find(name, "org.a11y.atspi.Action")
        a11y.call(node, "org.a11y.atspi.Action.DoAction", 0)
        assert not any(item["name"] in ("Rename shelf", "Delete shelf?") for item in a11y.scan()), "main shelf mutation allowed"
    assert (root / "data/ing.ovenl.pantry/Main Shelf").exists()
    # Context menu uses an actual native right-click on the sidebar row.
    node = a11y.find("Reading", "org.a11y.atspi.Action")
    x, y, w, h = a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]
    if backend == "wayland":
        run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] focus'])
        rect = settings()[0]["rect"]
        x += rect["x"]
        y += rect["y"]
        pointer = subprocess.Popen([str(Path(binary).parent / "examples/input_driver")], env=a11y.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        try:
            assert pointer.stdout.readline().strip() == "ready"
            for command in (f"move {x + w // 2} {y + h // 2} 1280 960", "right-press", "right-release"):
                pointer.stdin.write(command + "\n")
                pointer.stdin.flush()
                assert pointer.stdout.readline().strip() == "ok"
                time.sleep(0.12)
        finally:
            pointer.stdin.write("quit\n")
            pointer.stdin.flush()
            pointer.wait(timeout=5)
    else:
        run(["xdotool", "windowraise", str(settings()[0]["id"])])
        run(["xdotool", "windowfocus", str(settings()[0]["id"])])
        geometry = dict(line.split("=") for line in run(["xdotool", "getwindowgeometry", "--shell", str(settings()[0]["id"])]).stdout.splitlines())
        x += int(geometry["X"])
        y += int(geometry["Y"])
        run(["xdotool", "mousemove", str(x + w // 2), str(y + h // 2), "click", "3"])
    screenshot("settings-context-menu.png")
    assert sum(item["name"] == "Add shelf…" for item in a11y.scan()) >= 3, "sidebar context menu did not open"
    a11y.click("Delete…")
    a11y.find("Delete shelf?")
    a11y.click("Delete shelf")
    wait(lambda: not (root / "data/ing.ovenl.pantry/Reading").exists(), "confirmed shelf deleted")
    assert (root / "data/ing.ovenl.pantry/Main Shelf").exists() and (root / "data/ing.ovenl.pantry/Work").exists()
    wait(lambda: len(windows()) == 1, "deleted shelf window closed")

    a11y.click("Shelf Defaults", prefix=True)
    if backend == "wayland":
        run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] floating enable, resize set width 1024 px height 748 px'])
    run([binary, "settings"])
    time.sleep(0.3)
    screenshot("settings-footer.png")
    if backend == "wayland":
        run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] resize set width 560 px height 400 px'])
    else:
        run(["xdotool", "windowsize", str(settings()[0]["id"]), "560", "400"])
    run([binary, "settings"])
    time.sleep(0.3)
    screenshot("settings-minimum.png")
    width = settings()[0]["rect"]["width"] if backend == "wayland" else 560
    def controls_fit():
        for name in ("Apply", "Theme"):
            node = a11y.find(name, "org.a11y.atspi.Action")
            x, y, w, h = a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]
            if not (0 <= x and x + w <= width):
                return False
        return True
    wait(controls_fit, "minimum-width footer and theme controls stay inside window")
    print("Native shelf add/rename/delete/cancel, draft/content preservation, main protection, header inheritance and stable validation: passed", flush=True)


def exercise_layout(a11y, root, run, wait, settings, capture, backend):
    """Resizing must redraw without a command, focus change, or field edit."""
    from PIL import Image
    for width, height in [(1024, 748), (560, 400), (1024, 748)]:
        if backend == "wayland":
            result = run(["swaymsg", f'[app_id="ing.ovenl.pantry.settings"] floating enable, resize set width {width} px height {height} px'])
            (root / f"resize-{width}.json").write_text(json.dumps(dict(result=json.loads(result.stdout), windows=settings()), indent=2))
        else:
            run(["xdotool", "windowraise", str(settings()[0]["id"])])
            run(["xdotool", "windowsize", str(settings()[0]["id"]), str(width), str(height)])
        def fits():
            controls = []
            for name in ("Apply", "Theme"):
                node = a11y.find(name, "org.a11y.atspi.Action")
                x, y, w, h = a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]
                controls.append(dict(name=name, x=x, y=y, width=w, height=h))
            (root / f"layout-{width}.json").write_text(json.dumps(controls, indent=2))
            return all(0 <= control["x"] and control["x"] + control["width"] <= width for control in controls)
        wait(fits, f"native controls fit {width} after resize without refresh")
        path = root / f"layout-{width}.png"
        capture(path)
        if backend == "wayland":
            rect = settings()[0]["rect"]
            with Image.open(path) as image:
                image.crop((rect["x"], rect["y"], rect["x"] + rect["width"], rect["y"] + rect["height"])).save(path)
    print("Native resize redraw without explicit refresh: passed", flush=True)
