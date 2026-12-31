# Pantry architecture

Pantry is an Ovenling desktop application for Linux and Windows. It uses
Rust, egui and winit with native clipboard and drag integration. The Linux
adapter uses `ovenling-x11` for selection transfers and `ovenling-wayland`
for bounded reads on its clipboard worker. The
[host decision](adr/0001-eframe-native-transfers.md) covers toolkit
choices and interoperability constraints.

## 1. Product contract

The primary interaction is: show a pantry, put something into it, copy or drag something out, and hide the pantry again. A pantry is an independent collection with its own window, contents, selection, and identity.

Items support these operations:

- **Copy** the complete item or selected group to the clipboard, in shelf order.
- **Drag** with Shift held to sort the item within its pantry, or without Shift to transfer it into another application or pantry using native copy semantics.
- **Delete** the item from its pantry. Original files and folders remain untouched.
- **Copy to shelf / Move to shelf** transfers a selection to a saved shelf, preserving visibility. A move removes source entries only after the destination save is confirmed; Undo/Redo remains per shelf.
- **Locate replacement** repairs an unavailable file/folder reference with an existing item of the same kind, preserving its position as an undoable replacement.

Image items fill their tiles with a centered crop. Complete CSS color
values fill the tile with the represented color. Find searches the current
shelf, Quick Look previews a selection, and optional Rolling Pin integration
provides image pinning. Copy and drag leave the original item on the shelf.

The optional `imports.avoid_duplicates` preference defaults to false and can be inherited or overridden per shelf. When enabled, imports select exact matching items instead of adding duplicates; comparison preserves content kind, bytes and original path spelling. Existing duplicates are not removed.

Items enter a shelf through drops, explicit paste, commands and browser
sends. Pantry does not monitor clipboard history. Image imports can
retrieve a source URL, and link previews can fetch favicons. See
[browser integration](../browser-extension/README.md) for the data flow.

## 2. Visual design

### Layout and appearance

The default window is **640 × 400 logical pixels** with a **200 × 200** minimum.
Items reflow into columns or compact rows and scroll within the chosen height.
Imports and removals leave the window size fixed. Each shelf remembers its item
size and layout, and each running shelf retains its dimensions across hide/show.

Color themes apply to both layouts. Shell users can list them with `pantry
list-themes` and choose one with `pantry --shelf work config set theme dracula`.
Changing the theme preserves items, selection, history, and visibility.

### Labels, previews and interaction

Flat labels use system fonts resolved through Fontconfig. Complete CSS colors
fill their tiles, image previews center-crop the oriented source, and a single
emoji uses bundled Twemoji SVG artwork. Links and file types receive descriptive labels.
Copying and dragging still use the authoritative item contents. See
[content labels](content-labels.md) and [preview behavior](preview-correctness.md).

Hover lifts an item, selection keeps it raised and adds an accent outline,
and successful copy pulses once. A held drag keeps its feedback until release,
cancellation, or completion. Local moves and responsive layout changes animate
items to their new slots. Showing and hiding fades the whole window.

### Sorting and native drag lifetime

Holding Shift while dragging within a pantry reorders existing items, including across rows, preserving their IDs, original representations, file references, previews, and byte accounting. Shift must be held when the drag begins and until the drop. Releasing it cancels sorting and returns the jar to its slot. A local sort never becomes an external transfer midway through the gesture. Dropping a plain native drag into another pantry follows the normal Copy-only import path.

Shift sorting uses egui's local pointer gesture on both Wayland and X11. Ordinary dragging on either backend starts a native Copy transfer. The adapter identifies this shelf's own offers with a random MIME marker and a drag request ID, rejecting them so a plain self-drop cannot reorder or duplicate an item. Another shelf in the same daemon remains a valid Copy receiver. The marker is an internal routing aid, not an authentication boundary. Plain self-drops leave item order unchanged.

Native drag feedback is correlated by request ID. A late receiver finish cannot stop a newer gesture. Release, cancellation, a fresh press, or ordinary pointer input resuming after the compositor's drag grab ends releases the visual gesture. Receiver sources can remain alive briefly to finish reading; their retention is independent of the jar animation. Native motion is checked against the current surface bounds: Hyprland can keep delivering motion outside the surface instead of sending leave. This controls own-jar feedback and withdraws incoming MIME acceptance outside Pantry. Returning a held drag restores acceptance; drop coordinates are checked again before any read.

Hyprland 0.56.2 can omit the source notification after an explicitly
rejected XDND drop. Feedback can continue until ordinary pointer input
resumes. A new sorting operation requires a fresh Shift-drag.

## 3. Background lifecycle and shortcuts

The daemon registers a Windows notification icon or a Linux StatusNotifierItem.
Activation toggles Main Shelf. The Windows tray menu includes Settings and Quit.
On Linux, a context request opens Settings. Shelf-specific mouse shakes use
cursor position and modifiers from Windows or signals from the GNOME Shell
companion. Settings hides gestures when neither provider is available.


Running `pantry` without a command shows help. Windows setup and the
native Linux packages enable [login startup](releases.md) for the daemon.
It keeps shelves hidden until requested. Shelf commands can also start
the daemon on demand.

**The toggle command, Escape, and the window manager's close action hide the pantry.** They do not quit it or clear its contents. Copy ownership and transfer workers remain alive while hidden. An explicit `quit` flushes accepted changes and terminates that named pantry. Its saved jars survive; its session Undo/Redo history ends.

The shared resident owns one `ovenling-hotkeys` session on Windows, X11 or Wayland with `xx-hotkey-v1`. Its listener wakes the window event loop. Each distinct combination has one reservation and a list of shelf names. A press toggles each matching shelf through the normal request path, including when the shelf has no window yet. A shelf-specific binding replaces the application default for Main Shelf. An idle shelf needs a repaint to start its hide animation. Application settings reload updates the reservations together. On other desktops the setting is ignored. Compositor bindings can still target named shelves through commands such as `pantry --shelf work toggle`.

The Pantry Settings desktop entry opens the shared settings window.
NixOS and Home Manager can start selected shelves with the graphical session.

### eframe/winit residency

Winit 0.30.13 does not implement `Window::set_visible` on Wayland.
Pantry keeps the model and display connection alive independently of the
window. On Hyprland 0.56+, hiding can park the window on a private special
workspace and pause drawing. If parking is unavailable, hiding releases
the window and renderer. Showing recreates them around the same model.

The native Wayland worker acknowledges surface detachment before the last retained window reference is released. Its owned display handle, data sources, and pipe workers survive. Reopening registers the new surface with the existing receiver. A shared repaint callback follows the current egui context; background imports never depend on a destroyed renderer.

On Linux, the host calls `eglReleaseThread` on the event-loop thread after eframe has destroyed its painter and GL context. Deleting an EGL context while it remains current otherwise defers its release. This cleanup must follow eframe's teardown; `App::on_exit` runs too early because the painter still needs a current context to delete GL objects. After clearing retained view contexts, glibc builds call `malloc_trim(0)` once to return free allocator pages. Live sources, history, fonts and cached previews remain available. See [window residency procedure](hyprland-performance.md).

No private winit fields, layer-shell surface, or GTK dependency are needed. The supported public API is described in [winit's run-on-demand documentation](https://docs.rs/winit/0.30.13/winit/platform/run_on_demand/index.html); the [window visibility documentation](https://docs.rs/winit/0.30.13/winit/window/struct.Window.html#method.set_visible) records the Wayland limitation. Other desktops use window recreation.

## 4. Independent pantries and local IPC

One daemon can own multiple named shelves. Each shelf has one owner,
its own contents and independent visibility. The default name is
`Main Shelf`. A name contains 1–48 ASCII letters, digits, hyphens,
underscores or single internal spaces. `pantry new` generates a fresh
name and opens the shelf.

Invoking an existing name sends that owner a local request. It never creates a duplicate owner or merges collections. Dragging from one pantry to another copies the item; dropping back onto the source pantry does not duplicate it.

Linux endpoints live under `$XDG_RUNTIME_DIR/ing.ovenl.pantry/`. The runtime directory and Pantry directory must be private. The endpoint directory uses mode 0700 and sockets mode 0600. A process-held file lock serializes startup and stale socket recovery. Only the lock holder may remove its stale socket. The server blocks while idle; it does not poll the clipboard or wake at a fixed rendering rate.

Requests are bounded JSON messages with an operation, paths, and text. Unix paths preserve their original bytes, including non-UTF-8 names. IPC carries at most 16 MiB per message, has read/write deadlines, and uses an eight-request queue. Relative CLI paths are made absolute in the calling process. An OK response acknowledges queuing, not successful import; the normal import validator and diagnostic error reporting still apply. A connection may be retried before sending, but an uncertain toggle response must never trigger automatic replay.

| Command | Behavior |
| --- | --- |
| `pantry` | Show command help |
| `pantry toggle` | Toggle `Main Shelf`, starting it visible if absent |
| `pantry show` / `pantry hide` | Set visibility explicitly |
| `pantry --shelf work toggle` | Address the independent `work` pantry |
| `pantry new` | Create and show a shelf with an automatic name |
| `pantry --shelf work new --background` | Start `work` hidden |
| `pantry list-shelves` | List saved and running names, including stopped pantries |
| `pantry --shelf work quit` | Save and quit only `work`; clear its Undo/Redo history |
| `pantry add text 'A note'` | Add text to `Main Shelf` and show it |
| `pantry add files /absolute/file` | Add a reference to `Main Shelf` and show it |

Hide and Quit against a nonexistent name are harmless no-ops. The
next owner can recover a stale socket after a crash. Reopening a shelf
loads its last committed state and starts a fresh Undo history.

## 5. Item and import model

Supported items are plain text, HTTP/HTTPS links, regular file references, folder references, and AVIF/JPEG XL/JPEG/WebP/PNG bytes. Each has a random UUID, a derived display title, and authoritative content. There are no pin or search fields in the model.

Pantry keeps text and image bytes in memory and saves them to the shelf’s private store. Files and folders refer to their original absolute paths. A file reference does not freeze the file's contents: later transfers read its current location, and missing files fail with an error. Deleting a pantry item never deletes, moves, renames, or edits that source.

Imports run on a bounded worker, including filesystem checks and AVIF/JPEG XL/JPEG/WebP/PNG validation. Image validation requires a decodable still frame and enforces decoded dimension and allocation limits. Thumbnail decoding is independent of import/save work and begins only when a jar is near the visible viewport. Image orientation is applied to the decoded preview before calculating the preview crop, including swapped dimensions for quarter turns. Missing or invalid orientation falls back to the stored pixel order. Previews are center-cropped before shrinking, capped at a 512-pixel edge without upscaling, so panoramic sources retain detail in the visible crop. Image-file references are probed by signature, then PNG/AVIF/JPEG XL/JPEG/WebP/GIF images are decoded under the same pixel/allocation limits. Unsupported, missing, oversized, or malformed file previews do not invalidate an otherwise usable reference. Animated formats show a still frame. JPEG XL previews use sRGB. An import batch inserts atomically into its named pantry when capacity permits.

Each shelf has a 128 MiB source-payload budget. A file import accepts up
to 256 items per request. Text and URI transfers have an 8 MiB limit.
Supported image transfers have limits of 64 MiB and 32 megapixels.

Each shelf budgets decoded thumbnails by size and protects visible variants. A parked window keeps renderer textures. Destroying the
window releases those textures. History and saved snapshots keep no
thumbnails. See [thumbnail storage](thumbnail-performance.md) for per-image limits. Total memory also includes cached
pixels, metadata, decoder scratch space and graphics allocations.

Referenced-file previews are revalidated by the preview worker when requested after reopening, when entering the nearby working set, and when becoming visible even if already prefetched. Unchanged metadata reuses the same decoded pixels and revision. Size/mtime and, on Unix, device/inode/ctime detect changes; access time is excluded. Replacement, deletion, unsupported content and recovery publish a new revision that updates or removes the GPU texture. Metadata is checked around preparation; a changing file gets one retry before falling back to no preview until its next visit. Non-regular files are rejected; Unix preview opens use nonblocking mode to avoid hanging on a replaced FIFO. There is no continuous file watcher or periodic hidden/visible polling. Files edited while a jar stays visible refresh on the next qualifying visit. All checks, reads and decoding stay off the UI thread; original bytes, paths, manifests, history and transfer offers are unchanged. See [preview correctness](preview-correctness.md).

## 6. Transfer guarantees

- Native drag operations advertise **Copy only**. Move or Ask must not silently become successful imports.
- Format precedence avoids duplicates: owned Pantry selections first, then supported URI lists, images, and text. When multiple image encodings are available, prefer JPEG XL, then AVIF, then JPEG, then WebP, then PNG. Browser native-image offers and images carrying Pantry's named-image stream take precedence over temporary URIs so a receiving Pantry stores image bytes. Local file URIs otherwise become references; HTTP/HTTPS URIs become links. Unsupported remote file authorities and malformed URIs are rejected.
- Browser image imports try the named stream, Firefox image source, or a standalone image's clipboard markup when that representation is available. URL recovery runs on the import worker with a three-second deadline that includes redirects. A supported original keeps its encoding and bytes. When source recovery fails or returns an unsupported image, the offered PNG takes precedence over Pantry's own conversion. All representations come from the same transfer and produce at most one image item.
- Plain-text transfers preserve complete UTF-8 bytes, including CRLF, indentation, and tabs. Labels never replace the payload.
- A native Wayland PNG drag offers `image/png`, `application/octet-stream;name="pantry-image.png"`, and `text/uri-list`. The named stream supports Chromium attachment targets; a lazily staged `pantry-image.png` supports Firefox file inputs. Staging runs on the native worker in a private directory, preserves exact PNG bytes, and is shared by clones of the source offer. The file remains readable across completed and repeated drags until the last source offer is released, then its directory is removed. AVIF, JPEG XL, JPEG, and WebP images offer equivalent streams and staged files with `.avif`, `.jxl`, `.jpg`, and `.webp` suffixes. Clipboard copy offers the selected original image encoding, a named original file through `text/uri-list`, and the existing typed-item representation for AVIF/JPEG XL/JPEG/WebP images. This lets file-paste targets retain original encoding while Pantry imports owned bytes rather than staged paths. A PNG compatibility representation preserves transparency and applies image orientation for image-only paste targets. Pantry receivers prefer image bytes over the temporary URI. Existing file references retain their original URI and filename.
- Replaceable hover and outgoing pointer feedback occupy one slot each, outside the bounded transfer-result queue. Motion cannot displace release, completion, or import results; result overflow remains an explicit transfer failure.
- Native pipe transfers have deadlines, byte limits, and bounded concurrency. Serving a slow client must not block the UI.
- A physical drag gesture and the lifetime of its data offer are separate. Abandoned or unfinished receivers cannot leave all future drags stuck.
- Self-drop markers are per process. Another pantry has a different marker and receives ordinary public MIME representations.
- Deleting an item does not invalidate an already published clipboard offer or active transfer lease; their shared content remains until the native source releases it.

Wayland and X11 support incoming and outgoing drags and explicit clipboard operations. On X11, each shelf registers an XDND proxy. Its dedicated selection connection handles bounded transfers independently of the winit event queue.

On stock Hyprland 0.56.2, a source offering both Move and Copy can
receive Move despite Pantry requesting Copy. Pantry rejects the drop to
protect the original. Use copy and paste on affected desktops. The
[negotiation guide](hyprland-drag-fix.md) describes compositor-side handling.
Pantry leaves the compositor unchanged. See the
[Linux compatibility guide](linux-compatibility.md) for other limits.

## 7. Rust architecture

| Crate | Responsibility |
| --- | --- |
| `pantry-core` | Portable content types, stable item identity, ordered collection, capacity accounting, bounded command history |
| `pantry-transfer` | MIME negotiation, public representations, path validation, bounded image validation |
| `pantry-platform` | Native clipboard and drag workers, focus/serial tracking, attach/detach lifecycle |
| `pantry-ui` | Resizable grid and compact rows, color themes, previews, item interactions and sorting |
| `pantry-app` | CLI, resident ownership and IPC, ordered import/save worker, atomic storage, desktop error notifications, window lifecycle |
| `pantry-browser` | Browser Native Messaging host, request framing, validation and response types |

Workers handle transfer payloads and filesystem operations independently
of UI frames. The native adapter owns display handles and manages the
lifetimes of clipboard and drag offers.

On Linux, a separate notification worker calls `org.freedesktop.Notifications` over the session bus using pure-Rust zbus. Native workers report failures directly, without waiting for an egui poll; imports and save errors report from the save worker. There is an eight-message notification queue, a two-second deadline covering bus connection/authentication and delivery, five-second duplicate suppression, and a four-per-ten-second burst limit per resident. Details are bounded and escaped as plain text; hints request normal urgency and no sound. Queued notices older than ten seconds are discarded. Startup failures get a bounded flush before exit. A missing or stalled service never blocks the UI or save worker, never triggers another notification, and is retried on the next eligible failure. Protocol delivery is best effort; the desktop controls presentation. Windows notifications remain later work. See [notification behavior](failure-notifications.md).

Hyprland 0.56+ also remembers each pantry's placement through its existing per-window IPC adapter. Save the monitor connector and logical center, matching the compositor's centered floating-window growth. Restore to that monitor, or an available fallback, and clamp against its scaled/rotated area and reserved panels, including when the full shelf layout arrives after mapping. Keep the initial window content transparent until Hyprland reports the saved geometry on successive observations; an IPC acknowledgement alone does not reveal it. The optional Home Manager floating rule disables initial focus and compositor decorations on the first map, before placement IPC runs; otherwise a border or shadow can reveal the temporary position. Never request focus during restoration or warp the cursor. Observe only while visible, coalesce stable geometry changes, and capture once more before hide/quit. IPC runs off the UI thread with a 500 ms total request deadline and a 1.2-second close-capture bound independent of rendering. Cold startup allows 30 seconds for mapping. Window integration only addresses the current process's validated Pantry window. Sway, Niri, Plasma and GNOME now reuse this persisted placement model through their own bounded adapters; GNOME uses a separately installed optional Shell extension. Sway provides floating/sticky state, Niri floating per workspace, and Plasma/GNOME above/sticky state. Niri's IPC exposes output bounds without reserved-panel metadata. See [window placement](window-placement.md).

## 8. Persistence, retention, and Undo/Redo

Each named pantry persists its ordered item IDs, exact text/URL/CSS bytes, pasted AVIF/JPEG XL/JPEG/WebP/PNG bytes, and original file/folder references. Storage is `$XDG_DATA_HOME/ing.ovenl.pantry/<name>/`, falling back to `$HOME/.local/share/ing.ovenl.pantry/<name>/`. Relative XDG values are ignored. Directories are private (0700), files are private (0600), and a per-store process lock prevents separate runtime sessions from writing the same pantry. The runtime IPC socket remains under `$XDG_RUNTIME_DIR`; it is not durable storage. `list-shelves` merges saved and running names so a stopped pantry created by `new` can be reopened.

Pantry resolves each setting from system `ing.ovenl.pantry/config.nix.toml` files in XDG configuration directories, then `$XDG_CONFIG_HOME/ing.ovenl.pantry/config.nix.toml` and the user's writable `config.toml` in the same directory. Named defaults follow global settings with the same order of precedence. Missing files use Plain and 128-pixel squares. A shelf's explicit fields in `$XDG_CONFIG_HOME/ing.ovenl.pantry/shelves/<name>.toml` take precedence; absent fields inherit. Wheel changes save only the fields intentionally changed. Home Manager may generate the read-only `.nix.toml` from `programs.pantry.settings`, while the writable overlay remains user-owned.
The `config show` and `config set` subcommands expose effective global or named-shelf values. `config set --global` edits only the writable overlay. Shelf-specific theme and view edits use the save worker when a resident is running, so they appear without restarting; stopped shelf edits are written with the normal private store lock.

A version-1 JSON manifest stores item order, IDs, types, payload lengths, and native paths; immutable files under `objects/` hold exact text and AVIF/JPEG XL/JPEG/WebP/PNG bytes. Unix references encode native filename bytes without lossy Unicode conversion. References never become managed copies. A missing original retains its jar and can be removed or restored through history; unavailable previews and failed transfers do not erase the reference.

Optional version-1 `$XDG_STATE_HOME/ing.ovenl.pantry/<name>/window.json` stores placement separately, with private permissions, bounded validation, and atomic replacement on the same save worker. Moving the window neither rewrites the jar manifest nor enters history. Invalid placement is reported and ignored without rejecting valid jar storage; a later valid capture can replace it. Shelf discovery relies on the data store. A standalone settings or placement file cannot create a shelf.

One bounded worker serializes preparation, mutation, and saving, including while hidden. It validates a candidate state, writes and syncs new payload files, syncs their directory, writes and syncs a temporary manifest, atomically replaces `manifest.json`, then syncs the pantry directory. Only a committed candidate reaches the UI or advances history. A failure before replacement preserves the previous model and history. A directory-sync error after replacement is reported as a durability warning; the committed model is adopted and cleanup is deferred until the manifest directory can be synced. Explicit quit drains accepted worker requests without requiring a renderer. IPC acknowledgment means queued, not yet committed.

At startup, load and validate the complete manifest and its live payloads before cleanup. Incomplete temporary files and unreferenced owned payloads left by interrupted writes are removed. Missing/truncated payloads, malformed or unsupported schemas, duplicate IDs, unsafe paths, and oversized data cause a clear startup error without replacing the saved manifest or collecting its objects. Atomic saves recover the previous or new complete state after an interrupted write; they do not repair arbitrary disk corruption. No originals, unknown files, or symlink targets are collected.

**Ctrl+Z** undoes additions, deletions, and Shift-drag reorders. **Ctrl+Shift+Z** redoes them. Each file/drop batch is one action; values in `add text` are separate additions. Undo restores the same IDs, exact payloads, and positions. A new successful edit clears redo; no-op or rejected edits leave it intact. Copy, selection, visibility, and external transfers do not enter history. Restoring a jar during departure reverses its motion continuously.

Each pantry keeps at most **100 actions** and **128 MiB of unique historical source bytes beyond its live content**, evicting the oldest undo actions first and then the farthest redo actions. The existing 128 MiB live source budget still applies. Historical items share immutable payloads; thumbnails use a separate disposable cache. Metadata has a 16 MiB serialized manifest limit; thumbnails, model metadata, staging files, and in-flight offers add memory/storage beyond source budgets. These are not process RSS limits.

History is **session-scoped**: hiding preserves it, quitting/restarting clears it, and restored jars create no synthetic undo action. There is no time-based expiry. After a committed change, only payloads referenced by live jars or retained history remain on disk. Clean exit retains only live payloads; startup does the same after a crash. Native offers hold their own in-memory bytes, so collection cannot invalidate a clipboard/drag transfer. Search, pinning, and editing remain excluded. See [persistence details and verification](persistence.md).

## 9. Linux packaging and Windows path

The flake builds for `x86_64-linux` with pinned nixpkgs and Crane. Crane shares dependencies across package, formatting, Clippy and unit-test checks. `rust-toolchain.toml` pins Rust. A separate native-test shell supplies isolated compositor and clipboard fixtures. Test-only GTK applications do not introduce GTK into Pantry's production dependencies.

The desktop entry `ing.ovenl.pantry.settings.desktop` runs `pantry settings`.
The daemon owns one settings window independently of shelf visibility.
Closing it leaves the daemon running.

NixOS and Home Manager can install the user service and generate read-only
`config.nix.toml` defaults. The `programs.pantry.settings.globalShortcuts.toggle`
option configures Main Shelf. Set `programs.pantry.settings.pantries.<name>.toggle` for individual shelves. Pantry registers the binding on supported
compositors. See [global configuration](../README.md#global-configuration).


## 10. Acceptance and verification

A release of this direction must demonstrate:

1. Hidden startup without a mapped window; a real desktop binding can show it without XWayland.
2. Repeated toggle, Hide, Escape, and window close preserve contents and clipboard service.
3. Two visible named pantries hold different contents; deleting, hiding, or quitting one does not affect the other.
4. Ctrl+N creates a new pantry, names are discoverable, and simultaneous launches cannot create duplicate owners.
5. Copy and drag preserve exact text/URL/file/PNG data; labels never intercept item drags. A native Chromium receiver obtains a named, decodable File with identical PNG bytes, including after cancellation and above the text-transfer limit. Direct application compatibility is reported separately from browser-engine evidence.
6. Self-drops, failed drops, missing files, stalled receivers, and capacity failures leave subsequent operations usable.
7. Empty and populated shelves render correctly in the grid and row layouts. Verify scrolling, image and text labels, drag feedback, and window placement on supported desktops.
8. Hidden imports, clean restart, and forced-crash recovery preserve exact data and order; saved names remain discoverable.
9. Undo/Redo reverses atomic batches, deletion and sorting, survives hiding, and resets after restart; failed saves do not alter visible jars or history. Cleanup respects live/history/transfer ownership and preserves originals.
10. fmt, clippy, unit tests, Crane package/checks, and Home Manager evaluation pass independently of runtime testing.

Native tests use private compositors/servers, synthetic files, private runtime directories, and fresh application profiles. They never write the user's clipboard or activate desktop configuration. See [Linux compatibility](linux-compatibility.md) for desktop-specific limits.

## Windows desktop

The same Rust shelf model, history, persistence, command protocol and egui
views run in one per-session resident. Windows AF_UNIX sockets live under
`%LOCALAPPDATA%\ing.ovenl.pantry\.runtime\<session>`. The session directory
isolates simultaneous logins. A separate file lock guards each endpoint.
Shelf references retain native UTF-16 paths.

The Windows adapter in `pantry-platform` handles the clipboard and OLE data
objects. The host disables winit’s own drop handler so each window has a
single drop target. With CPU rendering, the shelf submits premultiplied BGRA
to a layered window and Settings uses an opaque framebuffer. `pantry-windows`
isolates native handles, dialogs and notifications. It uses `ovenling-windows`
for the session ID, browser host registration and layered bitmap uploads.
The app also uses the shared D3D12 device and per-window presenters.
Shelf state and the decision to fall back to CPU rendering stay with Pantry.
The native host and command-line program keep binary standard I/O available
for browser messages. The Start menu and optional desktop shortcut open Settings through a windowless launcher.
