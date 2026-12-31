"""Selected Add shelf design: native captures and creation flow in private data."""
import time


def exercise(a11y, root, binary, run, wait, settings, windows, capture):
    from PIL import Image

    def screenshot(name):
        time.sleep(0.25)
        path = root / name
        capture(path)
        rect = settings()[0]["rect"]
        with Image.open(path) as image:
            image.crop((rect["x"], rect["y"], rect["x"] + rect["width"], rect["y"] + rect["height"])).save(path)

    def bounds(name, interface=None):
        return a11y.call(a11y.find(name, interface), "org.a11y.atspi.Component.GetExtents", 0)[0]

    def add_button():
        return a11y.find("Add shelf", "org.a11y.atspi.Action")

    # No saved shelves must still expose the sidebar action.
    a11y.click("Add shelf…")
    initial_field = a11y.find("Shelf name", "org.a11y.atspi.Text", role=79)
    wait(lambda: bool(a11y.call(initial_field, "org.a11y.atspi.Accessible.GetState")[0][0] & (1 << 12)), "name field automatically focused")
    a11y.call(add_button(), "org.a11y.atspi.Action.DoAction", 0)
    time.sleep(0.2)
    assert any(item["name"] == "Shelf name" for item in a11y.scan()), "invalid Add unexpectedly closed dialog"
    assert not any("Shelf names must contain" in item["name"] for item in a11y.scan())
    a11y.key("Escape")
    wait(lambda: not any(item["name"] == "Shelf name" for item in a11y.scan()), "Escape cancels empty creation")

    for name in ("Downloads", "Inbox", "Main Shelf", "Work"):
        run([binary, "--shelf", name, "new", "--background"])
    managed = root / "config/ing.ovenl.pantry/config.nix.toml"
    managed.parent.mkdir(parents=True, exist_ok=True)
    managed.write_text('renderer = "gpu"\n[view]\nrow_width = 240\n')
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] floating enable, resize set width 1024 px height 793 px'])
    run([binary, "settings"])
    a11y.find("Work", "org.a11y.atspi.Action")
    _, top, _, height = bounds("Work", "org.a11y.atspi.Action")
    assert top + height <= bounds("Add shelf…", "org.a11y.atspi.Action")[1]
    assert not any(item["name"] in ("Close settings", "Pantry Settings") for item in a11y.scan())
    run(["wtype", "-M", "ctrl", "-k", "f", "-m", "ctrl"])
    assert not any(item["name"].startswith("Search settings") for item in a11y.scan())
    a11y.click("Increase Square size")
    (root / "portal-scheme").write_text("1")
    time.sleep(0.4)
    a11y.click("Add shelf…")
    screenshot("dark-empty.png")
    a11y.enter("Shelf name", "Projects")
    assert a11y.enabled(add_button())
    screenshot("dark-valid.png")
    baseline = bounds("Cancel", "org.a11y.atspi.Action")
    a11y.enter("Shelf name", "Work")
    a11y.find("A shelf named ‘Work’ already exists.")
    a11y.call(add_button(), "org.a11y.atspi.Action.DoAction", 0)
    assert any(item["name"] == "Shelf name" for item in a11y.scan()), "invalid name was submitted"
    assert bounds("Cancel", "org.a11y.atspi.Action") == baseline, "validation moved dialog actions"
    screenshot("dark-duplicate.png")
    a11y.enter("Shelf name", "invalid/name")
    a11y.call(add_button(), "org.a11y.atspi.Action.DoAction", 0)
    assert any(item["name"] == "Shelf name" for item in a11y.scan()), "invalid name was submitted"
    assert bounds("Cancel", "org.a11y.atspi.Action") == baseline
    a11y.enter("Shelf name", "Projects")
    a11y.click("Cancel")
    assert not (root / "data/ing.ovenl.pantry/Projects").exists()
    (root / "portal-scheme").write_text("2")
    time.sleep(0.4)
    a11y.click("Add shelf…")
    a11y.enter("Shelf name", "Projects")
    screenshot("light-valid.png")
    a11y.click("Add shelf")
    wait(lambda: (root / "data/ing.ovenl.pantry/Projects").exists(), "shelf created")
    a11y.find('Settings for shelf "Projects"')
    assert len(windows()) == 1, "creation must leave the new shelf hidden"
    assert not (root / "config/ing.ovenl.pantry/shelves/Projects.toml").exists(), "new shelf should inherit defaults"
    a11y.click("Shelf Defaults", prefix=True)
    assert a11y.enabled(a11y.find("Apply", "org.a11y.atspi.Action")), "creation lost the existing global draft"
    (root / "portal-scheme").write_text("1")
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] resize set width 560 px height 425 px'])
    run([binary, "settings"])
    a11y.click("Add shelf…")
    a11y.enter("Shelf name", "Reading")
    screenshot("minimum-valid.png")
    rect = settings()[0]["rect"]
    for name in ("Shelf name", "Cancel", "Add shelf"):
        x, y, width, height = bounds(name)
        assert x >= 0 and x + width <= rect["width"] and y >= 0 and y + height <= rect["height"], (name, rect, (x, y, width, height))
    a11y.key("Escape")
    screenshot("minimum-sidebar.png")
    a11y.click("About")
    a11y.find("Copy system information")
    screenshot("about.png")
    a11y.click("Close")
    assert not (root / "data/ing.ovenl.pantry/Reading").exists()
    assert not (root / "config/ing.ovenl.pantry/config.toml").exists(), "draft changed persisted preferences"
    print("Add shelf: empty-store entry, focus/Escape, validation geometry, cancel, hidden creation, inherited defaults and narrow-window controls passed", flush=True)
