# Remembered window placement

On **Hyprland 0.56 and newer, Sway, Niri, KDE Plasma/KWin, GNOME Shell 50,
MangoWC 0.16.2 and newer, and Wayfire 0.10.1**, each pantry remembers its
position where the desktop provides a suitable API. GNOME requires the separately
installed optional `ing.ovenl.pantry` Shell extension; Home Manager can install
and enable it with `programs.pantry.gnome.enable = true;`.
Drag a board or the empty backing as usual. Hiding and showing, or quitting and
restarting, restores that pantry's placement. Background startup stays hidden.
The regular color themes use the same resizable shelf window.
Sway uses floating/sticky windows. Niri provides floating windows per workspace,
without sticky or general always-above controls. Plasma and the GNOME extension
keep shelves above ordinary windows across workspaces. Adapters do not request
focus, warp the cursor, or install shortcuts. Plasma uses temporary private KWin
scripts without persistent desktop configuration. GNOME leaves Settings ordinary
and suspends shelf visibility during the lock screen.

The opt-in Home Manager `programs.pantry.niri.enable` rule opens shelf windows
floating without initial focus. It supports Home Manager's built-in Niri module
and niri-flake's typed configuration, preserving existing rules and leaving
Settings ordinary. This avoids inserting a temporary tiled column before the
runtime adapter floats the shelf. Manually managed configurations can include
the [same rule](../nix/niri-window-rules.kdl). Normal `niri-session` startup imports
`NIRI_SOCKET` for user services.

MangoWC uses floating, global, and overlay state. Its adapter restores placement
only within the window's current output: moving between outputs requires an IPC
operation that changes focus. Version 0.16.2 is the minimum because older IPC can
apply a command for a missing client to the focused window instead.
Home Manager's optional `programs.pantry.mango.enable` adds
[shelf-only rules](../nix/mango-window-rules.conf) that apply these states before
mapping, suppress compositor effects, and prevent initial focus. It requires the
enabled Mango Home Manager module, preserves existing configuration/startup
commands, and enables that module's session hook with `MANGO_INSTANCE_SIGNATURE`
in its default imports. Custom `wayland.windowManager.mango.systemd.variables`
lists must include the socket variable or import all variables for Pantry autostart
with Home Manager's systemd session. This does not expand cross-output placement.

Wayfire requires `ipc`, `ipc-rules`, and `wm-actions` in the existing `[core]`
plugin list, with `ipc` first. Home Manager adds these plugins before existing
entries when `programs.pantry.wayfire.enable = true;` is set alongside
`wayland.windowManager.wayfire.enable`. This opt-in preserves other plugins and
settings, and includes `WAYFIRE_SOCKET` in the default session environment imports
for Pantry's user service. Custom `wayland.windowManager.wayfire.systemd.variables`
lists must retain that variable (or import all variables) when using autostart
with Home Manager's systemd session integration.
Wayfire uses sticky and always-on-top state, and confirms placement from
the applied base geometry. A tiled or fullscreen shelf falls back promptly to
ordinary native window behavior because this API cannot untile it.

LabWC has no suitable API for querying absolute window geometry, so it controls
placement itself. Optional [shelf rules](../nix/labwc-window-rules.xml) enable
always-on-top and omnipresent state. Home Manager appends these rules when both
`programs.pantry.labwc.enable` and `wayland.windowManager.labwc.enable` are true.
The rules match shelf windows and leave Settings ordinary. Other shelf features
continue to work without remembered absolute placement.

Sway, Plasma, Wayfire, and GNOME normalize the reported work area before reusing
the monitor-relative placement model. Niri and Mango lack reserved-panel geometry,
so their clamp uses logical output bounds. Mango reports outer-frame geometry
without border extents, so its initial viewport size is not inferred from that
geometry. Physical-monitor transitions and arbitrary desktop versions remain
separate qualification work. See the
[desktop compatibility guide](linux-compatibility.md#native-desktop-compatibility).

## Coordinates and changed monitors

Pantry saves the connector name and the window's center in logical coordinates
relative to that monitor.
Moving an output within the desktop layout preserves the relative placement,
including negative desktop coordinates.

Restoration uses the saved monitor when available, then the focused usable
monitor, then another usable monitor. Position is clamped to the monitor's
available area, accounting for scale, rotation, and reserved panel space. If a
display is smaller than the window, use the shelf’s resize controls.

Pantry keeps its initial frames transparent until restoration finishes. The
optional Home Manager `programs.pantry.hyprland.float` rules additionally hold
the whole window at zero compositor opacity while it maps and moves. After
Pantry confirms the saved geometry, it tags the window to release that gate.
This covers content drawn before the application's own
opacity gate takes effect. The rules also remove compositor-drawn borders,
shadows, blur, and animations on the first map. Placement never requests focus
or warps the cursor, and the rule leaves the previously focused window active.
Click Pantry when you want to type or paste into it.

Pantry confirms that Hyprland reports the saved monitor and coordinates twice,
with a frame interval between observations, before it starts fading in. An IPC
acknowledgement alone does not mean the move has reached the compositor's
reported geometry. If the shelf changes height during mapping, confirmation
uses the current size and the saved center.

Winit does not expose absolute placement for ordinary Wayland windows. Hyprland
uses [IPC](https://wiki.hypr.land/IPC/) and addressed Lua window dispatchers.
Sway, Niri, Mango, and Wayfire use their IPC, Plasma temporary KWin scripts, and
GNOME its optional companion extension. Every adapter checks its own process,
application ID, and exact shelf title before controlling a window. Saved monitor names are resolved
against live outputs rather than interpolated into commands. On X11 and Windows, the native window API saves the shelf center
relative to its current monitor and clamps it to the new bounds on restore.
Always-on-top is a request to the window manager. Older Hyprland versions,
LabWC and other unsupported Wayland compositors handle placement themselves.

## Storage and lifetime

Pantry saves placement in `$XDG_STATE_HOME/ing.ovenl.pantry/<name>/window.json`,
normally `~/.local/state/ing.ovenl.pantry/<name>/window.json`. An example follows.

```json
{"version":1,"monitor":"DP-2","center":[814.5,312.0]}
```

It has mode 0600 and is read with a 4 KiB bound. The existing save worker writes
and syncs a private temporary file, replaces `window.json` atomically, then syncs
the directory. Placement updates coalesce to the latest position. They do not
rewrite `manifest.json`, consume Undo/Redo actions, or trigger jar animations.
Payload cleanup preserves placement. Even an empty pantry with only saved
placement remains discoverable through `list-shelves` after quitting.

Malformed or unsupported placement produces a storage notification and is
ignored; valid jar storage still opens. A subsequent valid position can replace
that optional file. A placement write failure reports the error without
changing jars or their history. To reset placement manually, stop that pantry
and remove only its `window.json`.

While the window is visible, a worker samples geometry every 500 ms and queues
a save once two successive observations are stable, normally within about a
second of finishing a move. Hide and Quit request a final capture, covering a
move immediately followed by closing. That capture overlaps the fade and has a
1.2-second limit, driven by the event loop independently of rendering. Each
compositor request has a bounded deadline covering connection, write, and reading
the complete reply (350 ms for Mango/Wayfire, 500 ms for Hyprland).
Broken IPC retains the last known placement and is retried on the next show.
After its first opening on Hyprland 0.56+, a hidden pantry parks its mapped
window on a private special workspace. The placement worker waits for a reveal
request without polling, and rendering pauses. The original workspace and
position are restored when the shelf is shown. On other compositors, or if
parking fails, hiding destroys the native window and renderer. A crash during
a move can lose its final, not-yet-saved position; committed jars remain
independent.
Cold startup allows up to 30 seconds for the first window to map.
The per-request and close-capture deadlines are independent.

## Verification

The native fixture uses its own nested Hyprland, two virtual Wayland outputs,
synthetic input, private data, and an IPC proxy for fault injection. It disables
parent-derived input devices inside the test compositor. On a Hyprland parent,
only the fixture's own temporary compositor windows get `render_unfocused=1`,
so tests remain responsive on an inactive workspace; they disappear on cleanup.
No other parent windows, configuration, clipboard, or Pantry data are changed.
Nested output pixel sizes come from the parent compositor; the fixture uses
their actual dimensions and permits fractional scaling on those arbitrary
pixel sizes.

`tests/parked_repaint.py` separately checks the parked-window wake-up path on
headless Sway, using a Hyprland IPC fixture that completes moves without native
window events. It checks actual rendered pixels after a single idle toggle of
each of two shelves, and after a show request during in-flight parking. Worker
completion wakes the event loop directly: egui repaint requests can coalesce
while drawing is suspended and cannot serve as control notifications.

```sh
python3 tests/parked_repaint.py --binary target/debug/pantry --renderer gpu
python3 tests/parked_repaint.py --binary target/debug/pantry --renderer cpu
```

```sh
devenv --profile native-tests shell
cargo build --workspace --bins --examples --locked
python3 tests/window_placement.py \
  --binary target/debug/pantry \
  --driver target/debug/examples/input_driver
```

Hyprland 0.56+, `hyprctl`, and `grim` must be available in PATH. The fixture requires a
Wayland parent with a compatible graphics allocator. It checks real board
dragging followed immediately by hiding, restoration of a two-level shelf,
clean restart, hidden startup, independent names, monitor relocation/scaling/
removal, forced-exit recovery, invalid metadata, stopped hidden polling,
stalled IPC, temporary-map pixel comparisons, cross-monitor focus/cursor
preservation, and clean shutdown. This is controlled compositor evidence,
not a claim about every Linux compositor or an activated desktop service.

Run the fixtures serially to keep compositor startup and timing checks independent.
