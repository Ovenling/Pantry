# Incoming drags on Hyprland 0.56.2

Pantry requires Copy for incoming version-3 Wayland drops. Hyprland 0.56.2 at
`efb50993780079460b0cbed1363e2166a2de1d9f` selects Move whenever the source supports
it and does not handle the destination's `set_actions` request. Firefox and
Nautilus offer both actions, so Pantry rejects their drags.

The [versioned compositor implementation](https://github.com/hyprwm/Hyprland/blob/efb50993780079460b0cbed1363e2166a2de1d9f/src/protocols/core/DataDevice.cpp)
and [Wayland action contract](https://wayland.freedesktop.org/docs/html/apa.html#protocol-spec-wl_data_offer)
explain why removing Pantry's check is not a Copy fix: a source may delete its
data after a completed Move. Both endpoints need the same negotiated action.

## Correction

A compositor-side fix for the revision above needs the following behavior.

- Handles the destination's supported-action mask and preferred action.
- Selects from the intersection with the source's supported actions.
- Reports the selected action to both source and destination.
- Rejects a drop when there is no agreed action, retaining the existing
  receive/MIME acceptance rule, and requires Copy or Move before `finish`.
- Preserves implicit Copy for protocol versions before version 3.

Pantry retains its Copy-only receiver and source. It checks incoming
motion and drop coordinates against its actual window bounds. Hyprland can
keep the old focus over empty desktop space; Pantry withdraws acceptance there
and resumes acceptance if a held drag returns. A stale outside drop cannot
import an item.

The correction is specific to the tested compositor revision. Pantry
does not ship a Hyprland patch or modify the desktop session. On affected
desktops, copy the item at the source and paste it into Pantry.

## Reproduction

Use the native-test shell and build the fixtures:

```sh
devenv --profile native-tests shell
cargo build --workspace --bins --examples --locked
python3 tests/hyprland_incoming.py --binary target/debug/pantry \
  --driver target/debug/examples/input_driver --source-probe target/debug/examples/dnd_source \
  --hyprland /path/to/patched/Hyprland
```

The same suite accepts `--sway` as an independent protocol control. Use
`--expect-copy-rejection` without the source probe to reproduce the unpatched
Hyprland failure. Applications use private XDG/D-Bus state, a fresh Firefox
profile, synthetic files, separate clipboard/input, and XWayland disabled.

The independent `dnd_source` fixture offers action masks Copy+Move, Move only,
Ask only, Copy+Ask, all three, and Copy only. It removes its private synthetic
canary only on a completed Move. Checks require exact bytes and an intact source
after Copy; incompatible actions must cancel without reading data or finishing.
Firefox and Nautilus source traces also verify that the source receives Copy.
