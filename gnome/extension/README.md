# Pantry companion extension

Pantry's optional GNOME Shell 50 extension provides always-above shelves across
workspaces and remembered monitor-relative placement. It targets the pinned
GNOME Shell/Mutter 50.4 development environment; other Shell versions are not
qualified. Shelves use the existing native Wayland xdg-shell host. Settings
retains ordinary desktop window behavior.

The base Pantry package has no GNOME Shell dependency. Install the separate
`gnome-shell-extension-pantry` flake package and enable `ing.ovenl.pantry`, or use the
Home Manager opt-in:

```nix
programs.pantry.gnome.enable = true;
```

The option installs the separate extension and adds its UUID to GNOME Shell's
enabled extensions. Shell controls when a newly installed extension is loaded;
log out and back in if needed. No changes to the running desktop are made by
the development fixtures. Without the extension, Pantry falls back to normal
native Wayland windows and prints how to enable the placement integration.

The extension owns `ing.ovenl.pantry.gnome` at `/ing/ovenl/pantry/gnome`:

- `Ping() -> u`: protocol version 1.
- `Snapshot(s title) -> s`: JSON with an issued ID, frame geometry and logical
  monitor metadata, or an empty string when the requested shelf is absent or
  the session is locked.
- `Configure(s id, i monitor, b positioned, i x, i y) -> b`: applies above/sticky
  window policy and optional global logical position. A lock-time request is
  deferred until unlock.

Every call resolves the actual unique D-Bus sender's Unix PID with a 350 ms
authentication deadline. A shelf must be a mapped native root with that PID,
the exact `ing.ovenl.pantry` app ID and an exact `Pantry · <valid shelf name>`
title. Settings, XWayland, transient and foreign-process windows are excluded.
Random issued capability IDs belong to one native window, one unique sender
and its authenticated PID. Retitling, native window destruction, bus disconnect
and extension disable revoke them. The registry permits 64 windows per caller,
256 total, and 64 pending authentication calls.

The extension keeps NORMAL window roles and exposes no focus, activation,
evaluation, keyboard injection or pointer warp method. Native click focus keeps
the compositor's clipboard serial behavior. Pantry already requests undecorated
windows. Mutter bounds are already scaled and transformed logical coordinates,
so exported placement metadata uses scale 1 and transform 0 with actual workarea
reservations and connector names.

The extension stays enabled in user and unlock-dialog session modes. It acquires
one reference-counted mapping inhibit for each owned shelf while either the
session mode or screen shield is locked; it releases that inhibit only after
both report unlocked. Configure does not change geometry or stacking while
locked. Snapshots do not capture lock-time positions. Disconnect and disable
restore prior above/sticky flags and release our inhibit, leaving an ordinary
window under compositor control. There are no Shell method injections.

Run focused tests through the pinned native-test environment:

```sh
devenv --profile native-tests shell -- bash tests/gnome/run.sh
devenv --profile native-tests shell -- python3 tests/compositor_gnome.py
```

The policy suite exercises exact native credentials, capability ownership,
resource bounds and lock inhibition. The D-Bus suite uses a fresh private bus
with real unique senders and a foreign-PID child. The window-policy suite checks
deferred placement, restoration and absence of automatic focus. The native
policy suite captures actual rendered stacking, Settings exclusion, remembered
placement, Shell unlock-dialog mode transitions, a supported fractional output
scale through DisplayConfig, and visible fallback after extension disable or
absence. Its lock check exercises Shell's real session-mode and extension
lifecycle signals in a private headless session; it does not authenticate a
physical login session. These tests complement the clipboard/drag native
matrix and do not qualify a physical multi-monitor session or third-party
window tiling extensions.
