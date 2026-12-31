# ADR 0001 — Native transfers with eframe and winit

## Decision

Use eframe and winit for the Linux host. Keep native clipboard and drag
operations in a separate adapter so hidden shelves can serve offers
without depending on visible widgets. The [shared daemon](../architecture.md)
owns shelf state independently of window lifetime.

## Display and clipboard ownership

`EventLoop::owned_display_handle()` provides a reference-counted display owner before a window exists. The adapter registers and flushes its data devices on a separate event queue before calling `eframe::create_native`. `CreationContext::winit_window()` then exposes the matching `Arc<Window>` and surface for attachment. This ordering gives Pantry the first receiver on Hyprland without another top-level window or a toolkit fork. The borrowed-display pattern is also used by smithay-clipboard.

The adapter observes its own pointer and keyboard objects to retain input serials and focus for each seat. A drag uses the actual left-button press serial, while the button is held, and the actual origin surface. It advertises only the Copy action. No hard-coded keycodes or custom text/IME implementation are used by the application adapter.

Use a single Pantry receiver per borrowed Wayland display. Separate toolkit
receivers on one client can compete for offers on Mutter. Disable toolkit
clipboard handling and route explicit text operations from settings and
shelves through the shared receiver. Keep event, source and request
identity per shelf. Never monitor selection contents continuously.

Keep the ordinary core clipboard path where an offer is available. Otherwise, an explicit Paste with keyboard focus starts one temporary `ext-data-control-v1` query, or a `wlr-data-control` query when only that protocol is advertised. The query uses the same display and exact seat on a separate event queue. It requests only the chosen representation of the regular clipboard; primary-selection payloads are never read. Its device is destroyed after the first selection response, and a sync drains remaining metadata before the bounded pipe read. Offer objects are destroyed on success or failure. This follows the protocol's initial-selection behavior without retaining a clipboard watcher. [Protocol definition](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/staging/ext-data-control/ext-data-control-v1.xml).

The request shares the four-job transfer limit. Negotiation and payload reading share one ten-second deadline and the existing byte caps; shutdown cancels the worker. A genuine empty response, an unsupported format, and unavailable protocol support have distinct errors. The fallback remains for missing core selection offers, including newly available seats whose receiver order is not yet validated.

## Drag negotiation

The receiver requests Copy and rejects a selected Move or Ask before reading data. A version-3 drop imports only with an explicitly selected Copy. Earlier versions lack action negotiation.

Outgoing drags carry a random per-adapter MIME marker. The matching
receiver rejects self-drops. Clipboard offers omit the marker. This check
prevents duplication and does not authenticate the source.

See [Hyprland action negotiation](../hyprland-drag-fix.md) for compositors
that select Move despite a Copy-only offer.

## PNG attachment interoperability

Enrich PNG offers only at native drag start with `application/octet-stream;name="pantry-image.png"` and a local `text/uri-list`. The alias and `image/png` share immutable source bytes. Firefox file inputs need the URI, so the native worker lazily writes exact PNG bytes to a private directory. Clones of the source offer retain and reuse that file across completion and repeated drags; the final release removes its directory. Clipboard copy remains PNG-only, original file URIs and Copy-only actions are preserved, and Pantry receivers prefer the PNG bytes when the named stream is present to avoid retaining an ephemeral reference.

## Recovery from an unfinished outgoing drop

Track the pointer gesture separately from the lifetime of its immutable source offer. A physical-drop notification or a native button release ends the gesture. A fresh left-button press on the same seat also proves that the previous gesture ended when the drop notification is missing; duplicate requests with the same press serial do not. Pending offers can still serve requests until completion, cancellation, or a ten-second deadline after the gesture is known to have ended. The source list is capped at 16. Already-started pipe workers retain their own bytes and existing IO limits.

This distinction follows Wayland's separate physical-drop and receiver-completion events: the source must remain available after the physical drop. [Wayland data-source protocol](https://wayland.freedesktop.org/docs/html/apa.html#protocol-spec-wl_data_source).

Feedback continues throughout a held drag, even outside the window.
A rejected XDND drop can omit completion. Resumed pointer input clears
the remaining feedback.

## Ownership and work boundaries

- The adapter retains the owned display handle and attached window until its worker has stopped, including initialization failure. The two raw-handle conversions are confined to `pantry-platform`, with documented safety requirements.
- Native protocol handling has its own event queue and worker. Up to four pipe IO jobs run concurrently. Pipes are nonblocking, enforce byte limits and a ten-second deadline, and check shutdown cancellation.
- Each clipboard or drag source retains its own immutable offer. Replacing the selection or removing a shelf item does not mutate bytes already promised to a receiver.
- Dropped offers remain alive until their receive operation completes. Successful copy receives finish the offer; failed receives destroy it. Source files are never deleted.
- An import worker parses MIME data, checks file references, validates PNGs, and prepares thumbnails. The UI receives prepared items through bounded queues.
- Clipboard changes alone never trigger a capture. Capture requires an explicit Paste action or a drop.

## X11 selection ownership

The X11 adapter uses a dedicated connection and hidden selection windows.
Each paste gets its own requestor so late replies cannot affect the next
request. The host window keeps its event masks. Large clipboard transfers
use ICCCM INCR in both directions, with a byte budget for each representation.
A stalled transfer cannot allocate an unbounded queue of pending requests.

## Window and drag behavior

The resizable shelf uses an undecorated native window. Wayland placement and
stacking come from desktop integrations where available. The host waits for the
fade-out to finish before parking or releasing the window.

Copy feedback begins after the native adapter confirms clipboard publication
with the matching request ID. Shift sorting stays within the local pointer
gesture and preserves item identity. Normal drags make native Copy offers, and
own offers are rejected to avoid duplicating an item. The adapter checks drag
coordinates against the current native surface before accepting a drop.

## Rendering and placement

The software renderer uses premultiplied alpha. With tightly packed
rows it writes BGRA directly. For padded rows it copies from a packed
canvas and excludes padding from screenshots. The OpenGL and software
hosts share the same clipboard adapter.

See [desktop compatibility](../linux-compatibility.md#native-desktop-compatibility)
for placement limitations and [window placement](../window-placement.md)
for compositor integrations.

## When to revisit

Keep eframe/winit while the remaining native and accessibility work fits a maintained adapter. If testing identifies an unmet requirement or excessive maintenance, record the exact failure, tested alternatives, and affected environments before prototyping GTK4. The successful Wayland fixture alone is not permission to declare M0 complete.

## Primary references

- [eframe CreationContext and native window access](https://docs.rs/eframe/0.37.0/eframe/struct.CreationContext.html)
- [eframe App lifecycle](https://docs.rs/eframe/0.37.0/eframe/trait.App.html)
- [eframe public native application integration](https://docs.rs/eframe/0.37.0/eframe/fn.create_native.html)
- [winit owned display handle](https://docs.rs/winit/0.30.13/winit/event_loop/struct.OwnedDisplayHandle.html)
- [wayland-backend borrowed display API](https://docs.rs/wayland-backend/0.3.17/wayland_backend/client/struct.Backend.html)
- [Smithay Client Toolkit data-device manager](https://docs.rs/smithay-client-toolkit/0.20.0/smithay_client_toolkit/data_device_manager/index.html)
- [smithay-clipboard source](https://docs.rs/smithay-clipboard/0.7.3/src/smithay_clipboard/lib.rs.html)
- [egui-winit input handling source](https://docs.rs/egui-winit/0.37.0/src/egui_winit/lib.rs.html)
- [ICCCM selection and INCR protocols](https://www.x.org/archive/current/doc/xorg-docs/icccm/icccm.pdf)
- [xclip INCR implementation](https://github.com/astrand/xclip/blob/master/xclib.c)
- [Crane build API](https://crane.dev/API.html)
