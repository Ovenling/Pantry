# Failure notifications

Pantry reports failures through the Linux desktop notification service while preserving the immersive shelf. Each notice names the independent pantry, describes the failure, and provides recovery guidance. Notifications work with a visible, hidden, or never-shown pantry.

| Situation | Behavior |
| --- | --- |
| Empty/unavailable clipboard, unsupported formats, failed native reads/writes | Transfer failure, with the native reason and a retry suggestion |
| Invalid PNG, inaccessible imported path, or capacity/validation failure | Import failure; no jars are inserted |
| Save failure before manifest replacement | Save failure; the last committed shelf/history stays intact |
| Durability/cleanup warning after replacement | Storage warning; do not claim that the committed change was rejected |
| Corrupt storage or another fatal startup error | Startup notification gets a bounded delivery opportunity before the process exits unsuccessfully; saved data is preserved |
| Successful copy/save, Undo/Redo, hide/show, drag cancellation | No notification; normal jar feedback is unchanged |
| Hovering a drag that cannot negotiate Copy | Diagnostic only, since hovering is not a completed drop |

Native failures are reported at their worker boundary, including a receiver requesting a now-missing original after the window was hidden. The UI can still consume the event later to reset local drag feedback without sending a second notice. Recipient pipe closure and shutdown cancellation are diagnostic-only. Unsupported drops are reported if the compositor delivers the drop event; a compositor that rejects the offer without delivering that event cannot provide a confirmed failure for Pantry to report.

The implementation uses the [freedesktop notification protocol](https://specifications.freedesktop.org/notification/latest/protocol.html) through zbus on the session D-Bus. It requires the desktop's notification service. It does not require GTK, X11/XWayland, a shell command, or a new notification daemon. The desktop-entry/icon name is `ing.ovenl.pantry`. Hints request normal urgency and suppress sound; the desktop decides appearance, expiration, sound policy, and whether to display a notification. There are no notification action buttons. Windows delivery is unimplemented.

Every error remains in stderr/the service journal even when its popup is suppressed. Notices never include clipboard payloads; a reported path or operational error may appear. Bodies escape markup and cap the diagnostic at 600 Unicode characters. Duplicate category/detail pairs are suppressed for five seconds, and each resident permits at most four notices in any ten-second interval. Separate residents have independent limits. A full eight-message queue drops the new notice without blocking; notices more than ten seconds old are skipped. Short-lived commands have their own limits.

Only the notification worker connects to D-Bus. Each delivery has a two-second deadline covering connection, authentication, and the method reply. Connections are created on demand, so restarting the notification service requires no Pantry restart. Failed delivery is logged without recursively notifying. Shutdown permits a flush of at most 2.1 seconds, then discards queued messages; it does not wait again for a still-running notification call. This is separate from the save worker, which drains accepted changes before exit.

## Controlled verification

Build the examples, then run:

```sh
devenv --profile native-tests shell
cargo build --workspace --bins --examples --locked
python3 tests/failure_notifications.py --binary target/debug/pantry \
  --driver target/debug/examples/input_driver \
  --server target/debug/examples/notification_server
```

The fixture uses a private Sway session with XWayland disabled, a private D-Bus daemon with no service activation directories, private saved data, and synthetic clipboard/file content. The mock implements the actual notification method and records JSON requests. It can reject or stall method replies. A separate Unix socket stalls D-Bus authentication to exercise the connection deadline. Both helper binaries refuse the ordinary desktop environment. No desktop session, user clipboard, or real notification service is changed.

These checks establish production protocol calls and failure isolation. They do not establish the appearance of notifications in the user's Hyprland session or every notification daemon's presentation policy.
