"""Selected close-dialog design and actual native Settings outcomes."""
import json
import time
import tomllib


def exercise(a11y, root, binary, run, wait, settings, capture, close_settings):
    from PIL import Image

    title = "Apply changes before closing?"
    config = root / "config/ing.ovenl.pantry/config.toml"
    shelf_config = root / "config/ing.ovenl.pantry/shelves/Work.toml"
    run([binary, "--shelf", "Work", "new", "--background"])
    run([binary, "settings"])
    run(["swaymsg", '[app_id="^ing[.]ovenl[.]pantry[.]settings$"] floating enable, resize set width 1024 px height 748 px'])
    (root / "portal-scheme").write_text("1")

    def screenshot(name):
        time.sleep(0.35)
        path = root / name
        capture(path)
        rect = settings()[0]["rect"]
        with Image.open(path) as image:
            image.crop((rect["x"], rect["y"], rect["x"] + rect["width"], rect["y"] + rect["height"])).save(path)

    def open_prompt():
        close_settings()
        a11y.find(title)
        keep = a11y.find("Keep editing", "org.a11y.atspi.Action")
        wait(lambda: bool(a11y.call(keep, "org.a11y.atspi.Accessible.GetState")[0][0] & (1 << 12)), "Keep editing initially focused")

    def draft_width(value):
        a11y.enter("Row width", value)

    a11y.find("Work", "org.a11y.atspi.Action")
    draft_width("224")
    open_prompt()
    screenshot("unsaved-dark.png")
    a11y.key("Return")
    wait(lambda: not any(item["name"] == title for item in a11y.scan()), "Enter keeps editing")
    assert a11y.text("Row width") == "224" and not config.exists()
    open_prompt()
    a11y.key("Escape")
    wait(lambda: not any(item["name"] == title for item in a11y.scan()), "Escape keeps editing")
    assert a11y.text("Row width") == "224" and not config.exists()

    open_prompt()
    (root / "portal-scheme").write_text("2")
    screenshot("unsaved-light.png")
    run(["swaymsg", '[app_id="^ing[.]ovenl[.]pantry[.]settings$"] resize set width 560 px height 425 px'])
    screenshot("unsaved-minimum-light.png")
    geometry = {}
    for label in ("Discard changes", "Keep editing", "Apply changes"):
        node = a11y.find(label, "org.a11y.atspi.Action")
        x, y, width, height = a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]
        rect = settings()[0]["rect"]
        assert x >= 0 and y >= 0 and x + width <= rect["width"] and y + height <= rect["height"], (label, (x, y, width, height), rect)
        geometry[label] = (x, y, width, height)
    (root / "minimum-geometry.json").write_text(json.dumps(geometry, indent=2))
    (root / "portal-scheme").write_text("1")
    screenshot("unsaved-minimum-dark.png")
    a11y.click("Keep editing")
    a11y.enter("Row width", "2")
    open_prompt()
    wait(lambda: any("between 160 and 320" in item["name"] for item in a11y.scan()), "validation reason visible")
    screenshot("unsaved-invalid.png")
    a11y.call(a11y.find("Apply changes", "org.a11y.atspi.Action"), "org.a11y.atspi.Action.DoAction", 0)
    assert settings() and not config.exists(), "invalid draft was saved or Settings closed"
    a11y.click("Keep editing")
    a11y.enter("Row width", "224")
    open_prompt()
    a11y.click("Discard changes")
    wait(lambda: not settings(), "discard closes Settings")
    assert not config.exists(), "discard saved unapplied changes"

    run([binary, "settings"])
    wait(lambda: len(settings()) == 1, "reopen Settings")
    a11y.window_id = settings()[0]["id"]
    assert a11y.text("Row width") == "320", "discard retained the draft"
    draft_width("224")
    a11y.click("Work")
    a11y.enter("Square size", "160")
    open_prompt()
    a11y.click("Apply changes")
    wait(lambda: not settings(), "Apply changes closes Settings")
    assert tomllib.loads(config.read_text())["view"]["row_width"] == 224
    assert tomllib.loads(shelf_config.read_text())["view"]["square_size"] == 160
    print("Native unsaved dialog: initial focus, Enter/Escape, minimum dark/light layouts, validation denial, Discard and Apply across scopes passed", flush=True)
