"""Native evidence for Settings inheritance, reset buttons and compact footer."""
import json
from pathlib import Path
import subprocess
import time


def exercise(a11y, root, binary, run, wait, settings, capture):
    from PIL import Image

    run([binary, "--shelf", "Work", "new", "--background"])
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] floating enable, resize set width 1024 px height 748 px'])
    run([binary, "settings"])
    if (root / "portal-scheme").exists():
        (root / "portal-scheme").write_text("1")
        time.sleep(0.4)
    a11y.find("Reset Square size to default", "org.a11y.atspi.Action")

    def screenshot(name):
        time.sleep(0.2)
        path = root / name
        capture(path)
        rect = settings()[0]["rect"]
        with Image.open(path) as image:
            image.crop((rect["x"], rect["y"], rect["x"] + rect["width"], rect["y"] + rect["height"])).save(path)



    scope_geometry = {}
    def check_scope_rows(stage):
        bounds = {}
        for name in ("Application Settings", "Shelf Defaults"):
            node = a11y.find(name, "org.a11y.atspi.Action", role=62)
            bounds[name] = a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]
        application = bounds["Application Settings"]
        defaults = bounds["Shelf Defaults"]
        assert application[1] + application[3] <= defaults[1], (stage, bounds)
        scope_geometry[stage] = bounds
        (root / "scope-row-geometry.json").write_text(json.dumps(scope_geometry, indent=2))

    check_scope_rows("normal")
    a11y.click("Application Settings")
    assert not any(item["name"] in ("Global shortcuts", "Toggle Main Shelf") for item in a11y.scan())
    screenshot("application-settings.png")
    a11y.click("Shelf Defaults")
    assert not any(item["name"] == "All changes saved" for item in a11y.scan()), "status row remains"
    screenshot("inherited-inputs.png")
    # Capture row geometry around real edits, including an active mode
    # constraint and invalid numeric prefixes that used to remove its note.
    geometry = {}
    row_nodes = {name: a11y.find(name, role=29) for name in ("Preferred view", "Square size", "Row width", "Allow rows", "Animate shelf")}
    def row_geometry(stage):
        positions = {}
        for name, node in row_nodes.items():
            positions[name] = a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]
        geometry[stage] = positions
        (root / "edit-layout-geometry.json").write_text(json.dumps(geometry, indent=2))
        if stage != "baseline":
            assert positions == geometry["baseline"], (stage, geometry)
    row_geometry("baseline")
    a11y.click("Preferred view")
    a11y.click("Rows")
    a11y.key("Escape")
    row_geometry("view mode changed")
    a11y.click("Allow rows")
    row_geometry("mode constrained")
    assert any("Using squares while rows are disabled" in item["name"] for item in a11y.scan()), "real mode constraint disappeared"
    a11y.enter("Row width", "2")
    row_geometry("invalid numeric prefix")
    a11y.enter("Row width", "224")
    row_geometry("valid numeric value")
    screenshot("edit-layout-stability.png")
    a11y.click("Discard")
    wait(lambda: a11y.text("Row width") == "320", "layout probe drafts discarded")
    row_geometry("drafts discarded")
    a11y.click("Theme")
    a11y.click("Catppuccin Mocha")
    a11y.key("Escape")
    a11y.enter("Square size", "144")
    screenshot("explicit-and-inherited-inputs.png")

    pointer = subprocess.Popen([str(Path(binary).parent / "examples/input_driver")], env=a11y.env,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    try:
        assert pointer.stdout.readline().strip() == "ready"
        def send(command):
            pointer.stdin.write(command + "\n")
            pointer.stdin.flush()
            assert pointer.stdout.readline().strip() == "ok"
            time.sleep(0.12)
        reset = a11y.find("Reset Theme to default", "org.a11y.atspi.Action")
        assert not any(item["name"].startswith(("Explicit value", "From ")) for item in a11y.scan())
        assert a11y.enabled(reset)
        x, y, width, height = a11y.call(reset, "org.a11y.atspi.Component.GetExtents", 0)[0]
        rect = settings()[0]["rect"]
        send(f'move {x + width // 2 + rect["x"]} {y + height // 2 + rect["y"]} 1280 960')
        screenshot("reset-hover.png")
        send("press")
        send("release")
        wait(lambda: not a11y.enabled(reset),
             "pointer clears the theme override only")
        assert a11y.text("Square size") == "144"
        screenshot("reset-inactive.png")
    finally:
        pointer.stdin.write("quit\n")
        pointer.stdin.flush()
        pointer.wait(timeout=5)

    reset = a11y.find("Reset Square size to default", "org.a11y.atspi.Action")
    assert a11y.call(reset, "org.a11y.atspi.Component.GrabFocus") == (True,)
    a11y.key("space")
    wait(lambda: a11y.text("Square size") == "128", "inherited value restored")
    a11y.click("Increase Square size")
    wait(lambda: a11y.text("Square size") == "129", "stepper directly edits an inherited value")
    a11y.click("Reset Square size to default")
    wait(lambda: a11y.text("Square size") == "128", "stepper override reset")
    screenshot("keyboard-reset.png")

    a11y.enter("Row width", "2")
    assert not any(item["name"] in ("Details…", "Settings status") for item in a11y.scan()), "removed Details flow remains"
    apply = a11y.find("Apply", "org.a11y.atspi.Action")
    a11y.call(apply, "org.a11y.atspi.Action.DoAction", 0)
    assert a11y.text("Row width") == "2" and not (root / "config/ing.ovenl.pantry/config.toml").exists(), "Apply saved an invalid draft"
    screenshot("invalid-draft.png")
    a11y.enter("Row width", "224")
    a11y.click("Discard")
    wait(lambda: a11y.text("Row width") == "320", "discard restores inherited defaults")
    assert not (root / "config/ing.ovenl.pantry/config.toml").exists(), "UI review wrote unapplied preferences"
    screenshot("compact-footer.png")
    run(["swaymsg", '[app_id="ing.ovenl.pantry.settings"] resize set width 560 px height 425 px'])
    a11y.click("Application Settings")
    check_scope_rows("minimum")
    screenshot("minimum-application-settings.png")
    for name in ("Apply", "Discard"):
        node = a11y.find(name, "org.a11y.atspi.Action")
        x, y, width, height = a11y.call(node, "org.a11y.atspi.Component.GetExtents", 0)[0]
        rect = settings()[0]["rect"]
        assert x >= 0 and y >= 0 and x + width <= rect["width"] and y + height <= rect["height"], (name, rect, (x, y, width, height))
    if (root / "portal-scheme").exists():
        (root / "portal-scheme").write_text("2")
        time.sleep(0.4)
        check_scope_rows("minimum-light")
        screenshot("minimum-application-settings-light.png")
    print("Native scope-row spacing, edit-frame geometry, inheritance, pointer/keyboard activation, disabled action denial, invalid-draft protection and compact footer: passed", flush=True)
