# Pantry

> [!NOTE]
> This project is made with AI.

> [!WARNING]
> This project is still in early development. Bugs, incomplete features, and
> breaking changes are likely before 1.0.

[Release downloads](docs/releases.md) · [NixOS](#install-on-nixos)

A compact place for things on their way somewhere. Drop or paste files, images, text, and links into a resizable **640 × 400** window, then **copy**, **drag**, or **delete** them. The shelf uses a regular color theme, a centered name, and rounded corners. Drag any edge or corner to resize. Scroll to browse items; use Ctrl+wheel to change item size. At the smallest size, items become preview rows that fill a column from top to bottom before wrapping into another column.

![Pantry’s Outing checklist shelf with notes, a color swatch, an image, a file and a link](docs/images/screenshot.webp)

Pantry is a Rust/egui application for Linux and Windows. One persistent daemon owns every shelf window. Each named shelf keeps its own contents, preview cache, and Undo/Redo history while hidden. Contents and jar order survive quitting, logout, and crashes. A pin dragged from Rolling Pin stays on the shelf as a PNG even after you close the pin. Other files and folders remain references to their original locations, and Delete never removes those originals.

## Run

```sh
nix run path:.#pantry -- toggle
nix run path:.#pantry -- new
nix run path:.#pantry -- --shelf work toggle
```

With `pantry` installed:

```sh
pantry                           # Show command help
pantry toggle                    # Show/hide it; start visible if absent
pantry new                       # Create and show a shelf with an automatic name
pantry --shelf work new --background # Start a named shelf hidden
pantry --shelf 'Main Shelf' show # Address the default shelf by name
pantry --shelf work show         # Show a named pantry
pantry --shelf work hide         # Hide only that pantry
pantry list-shelves             # List saved and running names
pantry --shelf work quit         # Close this shelf; keep the daemon running
pantry add text 'A note'        # Add text to the default shelf and show it
pantry add files /absolute/path/to/file # Add a file reference and show it
printf 'A note' | pantry add    # Add piped text as one note
cat image.png | pantry add      # Add piped PNG/AVIF/JPEG XL/JPEG/WebP/GIF image data as PNG
cat image.png | pantry add --background # Add while preserving shelf visibility
pantry add --background text 'A quiet note' # Keep hidden or visible as before
pantry list-themes             # List the color themes
pantry --shelf work config set theme darcula
pantry --all show                # Show every saved or running shelf
pantry --all config set theme darcula # Change every shelf's saved theme
pantry --all quit                # Stop every running shelf
pantry clear 'shelf-*'           # Delete matching shelves after confirmation
pantry clear --all               # Delete every shelf after confirmation
pantry clear --all --accept-clear # Delete without preview or prompt
pantry config show --global      # Inspect effective global defaults
pantry config set --global theme darcula
pantry config set --global view.mode rows
pantry config set --global view.square_size 96
pantry config set --global view.row_width 320
pantry config set --global animation.shelf false
pantry config set --global animation.items false
pantry config set --global view.allow_rows false
pantry config set --global renderer gpu
pantry --shelf work config show
pantry --shelf work config set view.mode squares
pantry --all config set view.square_size 120
```

`--all` applies shelf-level commands (`show`, `hide`, `toggle`, `quit`,
and `config`) to the union of saved and running shelves. Showing or toggling
starts stopped shelves. Shelf-specific config changes also update stopped shelves.
Imports still target one shelf.
`--shelf` selects a single shelf.
`clear` lists every matching shelf before deleting anything and requires typing
`y` or `yes` once, case-insensitively. It quits matching running shelves automatically after confirmation.
`--accept-clear` skips the preview and confirmation and reports each deleted
shelf afterward.
Quote patterns to keep your shell from expanding `*` and `?` as filenames:
`?` matches one character, and `*` matches zero or more characters.

The Nix package installs Bash, Zsh, and Fish completions, including current
shelf names and theme identifiers. For an unpackaged binary, source the generated
completion script in your shell configuration:

```sh
source <(COMPLETE=bash pantry)   # Bash
source <(COMPLETE=zsh pantry)    # Zsh
COMPLETE=fish pantry | source    # Fish
```

After upgrading from an older package, open a new shell or reload its Pantry
completion once. The installed completion then resolves the current `pantry`
from `PATH` when you press Tab.

The default shelf is named **Main Shelf**. Without a global config, its default
theme is **Plain**. The regular grid also supports **Dracula**, **Darcula**,
**Catppuccin Mocha/Latte**, **Nord**, **Gruvbox**, **Solarized Dark**, and **Tokyo Night**.
For example, use `pantry --shelf work config set theme dracula`.
`config set theme <id>` changes a running pantry in place and remembers the choice for
that name. A hidden pantry stays hidden. Shelves without an explicit saved theme use the global theme. Use `config set theme plain` to explicitly choose Plain for one shelf. Theme changes leave selection,
contents, sorting and Undo/Redo intact; there are no new window controls.

Press **Ctrl+Alt+P** to toggle **Main Shelf** while Pantry is running on Windows, X11 or a Wayland compositor advertising `xx-hotkey-v1`. Open **Pantry Settings → Main Shelf → Global shortcuts**, click the binding and choose **Record shortcut**. Select an existing key in the popup to replace it. Escape cancels recording and keeps the binding. Choose **Done**, then **Apply** to activate the change. **Unbind** disables the action. **Restore** uses the managed setting or built-in default.

The recorder reports conflicts with other applications before changing a binding.
To control an individual shelf, select it in Settings and scroll to **Global shortcuts**.
Shelves can share a combination. Pressing it toggles every matching shelf independently.
An explicit shelf override takes precedence over the application shortcut for Main Shelf.

On X11, Windows or GNOME with the Pantry companion enabled, the shelf's trigger
selector also offers **shake mouse** with Ctrl, Alt, Shift or any combination.
Hold the modifiers and shake briskly back and forth. Release them to rearm.
The option is hidden without a supported gesture provider. Pantry does not read
raw input devices. Other Wayland compositors can still use their own bindings.

For example, in `config.toml`, choose a list of keys or one gesture per shelf.

```toml
[pantries.Work]
toggle = ["Ctrl+Alt+P"]

[pantries.Photos]
toggle = ["Ctrl+Shift+Shake"]
```

NixOS and Home Manager use `programs.pantry.settings.pantries.Work.toggle = [ "Ctrl+Alt+P" ];`.
The writable overrides in `shelves/Work.toml` use the same `toggle` field.
An empty list disables the trigger. **Restore** clears the shelf override.

The tray icon toggles Main Shelf. Right-click for **Settings**, **About Pantry** or **Quit Pantry**. Linux requires a StatusNotifierItem host with menu support.

Desktops without global key support hide the keyboard recorder. You can bind `pantry toggle` in your desktop settings. To target another shelf, bind `pantry --shelf work toggle`. Avoid assigning the same key in both places.

The toggle command, Escape, and the window manager's close action fade out and hide the pantry and keep its items and clipboard ownership alive. Use `quit` when you want to stop that pantry. Open **Pantry Settings** from the desktop menu. Use `pantry new` to create another shelf.

Paste uses **Ctrl+V** or Shift+Insert. Click an item to select it; **Ctrl+click** toggles additional items. **Ctrl+A** selects every item and **Ctrl+I** inverts the selection in the focused shelf. Drag from empty shelf space to draw a selection rectangle; hold **Ctrl** to add its contents to the current selection. **Delete** removes the selection as one undoable action. **Ctrl+Z** undoes an addition, deletion, or reorder; **Ctrl+Shift+Z** redoes it. A file/drop batch is one action. Double-click copies one item; **Ctrl+C/Ctrl+Insert** copies the complete selection in shelf order. Hold **Shift while dragging** a selected item to reorder the whole selection. All selected items move with the pointer. Ordinary dragging exports the selected items to another application. Drag the shelf-name header or use **Alt+drag** to move the window. The wheel changes item size; **Shift+wheel** scrolls. Arrow keys, **Home**, and **End** navigate items. **Ctrl+N** opens another independent pantry.

Right-click an item or empty shelf space for a context menu with Copy, Paste, Paste as text, Remove from shelf, Undo/Redo, Selection, Reorder, View, New shelf, Delete this shelf, and Hide shelf. Right-clicking a selected item keeps the group selected; right-clicking another item selects it. Copy item copies a single selection; Copy selection, Copy to shelf, Move to shelf, Remove, and Reorder apply to the selection. View changes square/row mode and item size, remembering the choice for that shelf. Unavailable commands are disabled. Delete this shelf opens a confirmation modal identifying the shelf and its saved-item count; deletion removes the shelf and its saved items while keeping original files. Cancel or Escape dismisses the modal. Escape dismisses an open menu before hiding the shelf.

Selected tiles have an accent outline. Text is flat and wrapped; colors fill the tile, images use a square center crop, and a single emoji fills the content area. Compact rows have a background and a small square preview at their start. Rows move into their new positions when dragged or reflowed by a window resize, including moves across columns. An empty shelf shows a muted “Empty” label. Imports and removals keep the manually chosen window size.

The window remembers its dimensions through hide/show during the running session; a new process starts at 640 × 400. Its minimum size is 200 × 200. The wheel-adjusted square size or row mode is saved for each shelf. [Window screenshots and checks](docs/plain-view.md).

**Find items:** press **Ctrl+F** to search the current shelf by filename, path,
URL, or full text. The search ignores letter case. Use **Up** and **Down** to
choose a match, then **Enter** to select and scroll to it. **Escape** closes Find.

**Group shelf items:** right-click and choose **View → Group by**. **Flat** is
the default. **By type** shows headers for populated sections such as Images,
Files, Links, and Text. **By color** shows populated manual groups, with a
color and shape for each group. Drag a section header to reorder groups,
including the uncolored section in By color.
Pantry remembers the type and color orders separately for each shelf.
Use **Selection → Group color**
on an item or selection to choose from seven swatches or clear the assignment.
**Alt+right-click** opens the seven swatches and **Clear color** directly for
the current selection.
Pantry saves assignments with the items and supports Undo/Redo. Item markers stay
visible in Flat and By type. In By color, hold **Shift** and drag selected
items onto a section to change their group in one undoable action. Dropping
onto the uncolored section clears the assignment. Find and the arrow keys
follow the displayed layout. Use the flat view for manual reordering and
positioned drops.

**Quick Look** opens with **Space** on a single selected item. It shows the
full text or URL, a color swatch, a single emoji, or a file's name and path.
Supported images fit without cropping and show their original pixel dimensions
when space permits. Scroll long text and paths with the wheel, **Up/Down**, or
**Page Up/Page Down**. Use **Left/Right** or the page buttons for longer snippets.
Press **Space** or **Escape** to return to the shelf.

**Drop into position:** on X11 and Wayland, use the insertion marker to place incoming
items between existing items. A drop keeps the incoming order and is one
Undo/Redo action.

Copying or transferring a jar keeps the source item. Shift-drag reorders it without duplication; an ordinary drag back into the same pantry leaves its order unchanged. Dragging into another pantry copies it there. Pasted AVIF, JPEG XL, JPEG, WebP, and PNG jars also offer a named image file during native Wayland drags, allowing Chromium-based receivers to treat them as attachments. Image previews never replace the original clipboard bytes or file reference.

### Working with selections and references

**Use text as a file:** right-click a text item, choose **Use as file…**, and
enter an extension such as `.json`. Copy and drag offer a file named
`text.json` containing the original text bytes. **Change extension…** changes
the suffix and **Use as text** restores text transfer. Pantry remembers the
extension with the item and supports Undo/Redo for changes.

**Use an image from a link:** right-click a saved link and choose **Download and
use image**. If it points directly to a PNG, AVIF, JPEG XL, JPEG, or WebP image, Pantry saves
the image in place and marks it **URL image** (**URL** in compact views). Copy
and drag use the image. Choose **Use as link** to restore the original URL,
even after restarting Pantry. Both actions support Undo/Redo.

**Copy selection:** select several items and use Ctrl+C, Ctrl+Insert, or the context
menu. Text and link selections paste as newline-separated text in other
applications. Files, images, and text with an extension offer native file URIs.
In a mixed selection each text item contributes either text or a file according
to its extension. Pantry retains its item types and extensions when pasting a selection.
A selection copy accepts up to 256 items and remains available while Pantry runs.

**Copy to shelf / Move to shelf:** choose a destination from the context-menu
action's dialog. Saved shelves can receive items while hidden or stopped, without
opening their windows. Copy retains the source entries. Move saves the destination
before removing the source entries; a failed destination save keeps the source.
If source removal fails, the destination copy remains and Pantry reports the
incomplete move. Undo/Redo applies independently within each shelf. Original
files and folders are never moved or deleted by these actions.

**Locate replacement:** an unavailable reference shows a Missing file or Missing
folder badge, shortened to a warning marker at small sizes. Its context menu
opens a replacement dialog showing the filename and original path. Browse starts
with keyboard focus beside an editable replacement field; narrow windows stack
those controls and scroll the form while keeping the action buttons visible.
Choose an existing item of the same kind; Pantry changes its reference in
place as one undoable action. Availability is checked on the existing preview
worker when items enter view or the shelf reopens, including folder references.

**Avoid duplicate items:** enable this in Shelf Defaults or a shelf's Settings.
It is off by default. Exact matches of the same kind and text/image bytes or file
path select the existing entry, preserving its position. This also suppresses
repetitions within one incoming batch; existing duplicates are left intact. File
contents are not compared, and paths and URLs are not normalized. The preference
applies to drops, pastes, CLI imports, and transfers into that shelf:

```sh
pantry --shelf work config set imports.avoid_duplicates true
pantry config set --global imports.avoid_duplicates true
```

Text containing a complete CSS color value appears as a tile filled with that color. Named colors, `#RGB[A]`/`#RRGGBB[AA]`, `rgb()`/`rgba()`, `hsl()`/`hsla()`, `hwb()`, `lab()`/`lch()`, `oklab()`/`oklch()`, and `color()` are supported, including alpha. Copying retains the original text. Pasted images and supported image files fill their tiles with a centered crop, preserving their aspect ratio. Captions sit over the image with a thin contrasting halo; swatches choose light or dark lettering. [Formats and verification](docs/swatches-and-captions.md).

Links show the host above the path and a shortened query. Files show type labels such as **PDF**, **ZIP**, **PNG**, **VIDEO**, or **AUDIO**; long filenames keep their extension, and matching filenames gain parent-folder context. Single emoji previews use bundled [Twemoji 17.0.3 SVGs](assets/twemoji/README.md) by Twitter, Inc., jdecked and other contributors ([CC BY 4.0](assets/twemoji/LICENSE-GRAPHICS)). Flags, skin tones and joined sequences render offline. A missing preview falls back to the emoji’s name. These are display treatments: original URLs, file paths and emoji text remain exact when copied or dragged. [Label behavior](docs/content-labels.md).

Labels use system fonts resolved by Fontconfig. Hover, selection, a successful copy,
and a held drag animate the tile. Showing and hiding fades the whole window.

Shaking repeats for the whole held drag, including outside Pantry, and settles when the native drag is released, cancelled, or finished. If the compositor omits completion after a rejected drop, returning the pointer to Pantry ends the feedback. Sorting requires a new Shift-drag gesture.

## Windows integration

Setup registers a background launch at sign-in for this user. Disable it in
Windows **Startup apps** if you prefer. Shelf commands still start Pantry on demand.

Install `Pantry-0.1.1-x64-setup.exe` for the current user. Start contains only **Pantry Settings**.
On the final screen, **Add a shortcut to the desktop** is checked by default. The shortcut also opens Settings. The setup wizard starts Pantry in the background immediately. Click the
tray icon to toggle Main Shelf or right-click it and choose **Quit Pantry** before
an upgrade. No administrator access or Windows service is required.

The console program accepts the same shelf commands as on Linux. In PowerShell:

```powershell
$pantry = "$env:LOCALAPPDATA\Programs\Pantry\pantry.exe"
& $pantry --shelf Work add text "Review the draft"
& $pantry --shelf Work toggle
& $pantry list-shelves
& $pantry --stop-daemon
```

Windows uses native clipboard formats and OLE drag-and-drop. Shelves and
Settings prefer hardware Direct3D 12 through wgpu by default. Transparent
shelves use DirectComposition. If initialization or presentation fails, the
window falls back to CPU rendering. Set `renderer = "cpu"` in the global
configuration to force software rendering, or `renderer = "gpu"` to restore
hardware preference. Restart the daemon after changing this setting.
Shelf contents live under `%LOCALAPPDATA%\ing.ovenl.pantry\<name>\`.
Window placement goes in `%LOCALAPPDATA%\ing.ovenl.pantry\.state\<name>\window.json`.
The roaming directory `%APPDATA%\ing.ovenl.pantry\` holds `config.toml` and
`shelves\<name>.toml`. Uninstalling keeps these files by default.
Choosing to delete app data also deletes all shelf contents. Files linked
from a shelf stay at their original locations. See [Windows packaging](docs/releases.md).

## Linux integration

Pantry supports X11 and uses native Wayland on Hyprland, Sway, Niri, KDE Plasma, GNOME,
MangoWC, LabWC, and Wayfire.
Its desktop adapters control only its own shelf windows and never request focus
or move the cursor. Settings remains an ordinary desktop window.

| Desktop | Shelf window behavior |
| --- | --- |
| X11 | Requests always-on-top and restores the shelf center on the saved monitor when available. Tiling window managers can override both requests. |
| Hyprland 0.56+ | Floating, pinned across workspaces, with compositor effects suppressed |
| Sway | Floating and sticky across workspaces; other floating/fullscreen or shell surfaces can cover it |
| Niri | Floating on its workspace; Niri provides no sticky or general always-above request |
| KDE Plasma / KWin | Above ordinary windows and visible across workspaces; temporary native KWin scripts, no persistent desktop rules |
| GNOME Shell 50 | Above ordinary windows and visible across workspaces through the optional Pantry extension |
| MangoWC 0.16.2+ | Floating, overlay, and global state through native IPC; remembered placement stays on the window's current output |
| LabWC | Native windows; optional compositor rules keep shelves above ordinary windows and across workspaces; absolute placement is controlled by LabWC |
| Wayfire 0.10.1 | Above/sticky and remembered placement through `ipc`, `ipc-rules`, and `wm-actions`; tiled/fullscreen shelves use ordinary window behavior |

Enable GNOME integration with `programs.pantry.gnome.enable = true;` in Home
Manager, or install the separate `gnome-shell-extension-pantry` flake package and enable
`ing.ovenl.pantry` in GNOME Extensions. Log out and back in after first installing
the extension if Shell has not discovered it. Pantry still opens ordinary native
windows without the extension, with a diagnostic explaining the missing placement
and stacking integration. The main package does not depend on GNOME Shell.

For Niri managed by Home Manager, enable `programs.pantry.niri.enable = true;`.
It supports the enabled built-in `wayland.windowManager.niri` module and
niri-flake's `programs.niri.settings` configuration module. The shelf-only rule
opens shelves floating without initial focus, before Pantry's IPC placement runs.
Existing rules are preserved; Settings keeps ordinary window behavior. For a
manually managed configuration, add the [Niri rule](nix/niri-window-rules.kdl).
Normal `niri-session` startup imports `NIRI_SOCKET` for the Pantry service.

For Mango managed by Home Manager, import Mango's `hmModules.mango`, enable
`wayland.windowManager.mango.enable`, and set `programs.pantry.mango.enable = true;`.
It adds [shelf-only rules](nix/mango-window-rules.conf) for floating, silent opening,
overlay/global state, and suppressed compositor effects. It also enables the
existing Home Manager session hook and adds `MANGO_INSTANCE_SIGNATURE` to its
default environment imports. Existing settings and startup commands are preserved.
If you override `wayland.windowManager.mango.systemd.variables`, include that
variable or import all variables when using Pantry autostart with the systemd
session. Manual configurations can include the same rule file and must import the
socket environment for user services. Mango 0.16.2 or newer is required.

For LabWC managed by Home Manager, enable `programs.pantry.labwc.enable = true;`
alongside `wayland.windowManager.labwc.enable`. It appends shelf-only rules to
your existing configuration and leaves Settings ordinary. For a manually managed
LabWC configuration, include the [window rules](nix/labwc-window-rules.xml) inside
`<labwc_config>`. LabWC exposes no absolute-geometry API suitable for remembered
placement; Pantry keeps the other native shelf features available.

For Wayfire managed by Home Manager, enable `programs.pantry.wayfire.enable = true;`
alongside `wayland.windowManager.wayfire.enable`. It adds `ipc`, `ipc-rules`, and
`wm-actions` to `settings.core.plugins` before existing plugins, preserving the
rest of your configuration. It also adds `WAYFIRE_SOCKET` to Home Manager's default
session environment imports so the Pantry service can use IPC. If you override
`wayland.windowManager.wayfire.systemd.variables`, include `WAYFIRE_SOCKET` or
import all variables when using Home Manager's systemd session and Pantry
autostart. The option defaults to `false`.
For a manually managed Wayfire configuration, add these plugins to your existing `[core]`
`plugins` list, with `ipc` first. Missing plugins produce a diagnostic and leave
an ordinary native window.
Wayfire 0.10 cannot untile a window through this API, so tiled/fullscreen shelves
use that same prompt fallback. Mango requires 0.16.2 or newer for its fixed
client-targeting behavior. Its IPC exposes outer-frame geometry and output
bounds, without panel work areas or border extents; cross-output restoration is
limited to the current output to preserve focus.

**Remembered position:** these adapters restore each shelf's monitor and logical
center after hiding or restarting, where a placement API is available. Sway,
Plasma, Wayfire, and GNOME account for reported work areas; Niri and Mango expose
logical output bounds without reserved panel geometry.
Monitor removal uses an available fallback and clamps the window to that area.
Window position lives in `$XDG_STATE_HOME/ing.ovenl.pantry/<name>/window.json`,
normally `~/.local/state/ing.ovenl.pantry/<name>/window.json`. Changes to position stay out of Undo/Redo.
[Behavior and verification](docs/window-placement.md).

The opt-in Home Manager `hyprland.float` rule makes Hyprland shelves float before
their first map, avoiding a temporary tiled layout change. Hyprland also suppresses
its own borders, shadows, blur, and animation, and gates the initial reveal until
placement settles. Plain shelves remain
manually resizable.

On X11, Pantry uses the clipboard selection and the XDND protocol. On Wayland it uses the compositor’s data devices. The native adapter handles text, URI lists, local file references, and AVIF, JPEG XL, JPEG, WebP, and PNG clipboard and drag transfers. Browser image drops and pastes preserve the original encoded bytes when the browser supplies the file or Pantry can retrieve a supported image from its source URL. Retrieving an image URL makes a separate request without the browser’s cookies. If the original is unavailable or unsupported, Pantry uses the browser’s PNG when offered. Pantry can also convert GIF, BMP, ICO, and SVG originals to PNG when the browser supplies no PNG. Image imports are owned by the shelf. Ordinary file and folder drops keep references to their original locations.

When several native image encodings are offered, Pantry prefers **JPEG XL → AVIF → JPEG → WebP → PNG**. For Firefox and Zen offers that include a generated JPEG and PNG, Pantry uses PNG as the fallback to preserve transparency.

Copied AVIF, JPEG XL, JPEG, and WebP images offer a named `.avif`, `.jxl`, `.jpg`, or `.webp` file, letting attachment-paste targets receive the original format and exact bytes. They also offer PNG for image-paste targets that require it. Pasting back into Pantry keeps an owned image rather than a temporary file reference. PNG copies reuse their original bytes. Animated AVIF and JPEG XL use the first displayed frame for previews and PNG conversion. AVIF previews and PNG conversion use 8-bit RGBA.

**Failure notifications:** failed imports, clipboard/drag transfers, saves, and startup errors use your desktop's notification service, including while Pantry is hidden. They identify the pantry, explain the error, and suggest a next step. Successful actions and cancelled drags stay quiet. Repeated errors are suppressed for five seconds, with at most four notifications per ten seconds per resident. Delivery runs separately with a two-second deadline; an unavailable notification service leaves diagnostics in stderr/the service journal. [Behavior and verification](docs/failure-notifications.md).

**Hyprland 0.56.2** can select Move for Firefox and Nautilus drags even
when Pantry requests Copy. Use Copy in the source and Paste in Pantry.
The [drag negotiation guide](docs/hyprland-drag-fix.md) explains the
compositor issue and how to test a correction. Pantry rejects drops outside
its window and accepts a held drag when it returns inside.

The shared daemon uses winit and egui with a software renderer on X11 and Wayland by default. Set `renderer = "gpu"` to use OpenGL on either backend; `PANTRY_RENDERER=cpu` or `PANTRY_RENDERER=glow` overrides the setting for testing. On Hyprland 0.56+, after its first opening, hiding a shelf parks its mapped window on a private special workspace and pauses rendering. Showing it moves the same window back, preserving the renderer for a faster reopen. This retains graphics memory while hidden. If parking is unavailable or fails, Pantry releases the window and renderer and recreates them on show. Pantry uses upstream egui/eframe 0.37.0 with the optional toolkit clipboard feature disabled, leaving native clipboard ownership to Pantry.

Software rendering uses upstream softbuffer pinned to commit `9a7c9caf4ac29a8ae361d68c9a5babb97e36dc70`. Its unreleased alpha API provides native premultiplied transparency, including rounded shelf corners. Neither dependency requires a local source copy or Cargo patch. See [desktop compatibility](docs/linux-compatibility.md#native-desktop-compatibility).

Each pantry retains the 128 MiB source-payload budget. File/URI imports are limited to 256 items per request, with no fixed total item count. Thumbnail and metadata memory is additional. Native text and URI transfers are limited to 8 MiB. AVIF, JPEG XL, JPEG, WebP, and PNG transfers are limited to 64 MiB and 32 megapixels. A CLI request is limited to 16 MiB. Transfers have deadlines and bounded queues. A Rust preview worker renders PNG, AVIF, JPEG XL, JPEG, WebP, GIF, ICO, and BMP images, SVG artwork, font samples, palette swatches, emoji, audio bars and album art, ZIP/TAR/TAR.GZ counts, EPUB/CBZ covers, embedded previews from OpenDocument and Office Open XML documents, OpenRaster and Krita artwork, fetched favicons, and built-in file type icons. Documents without an embedded preview use file type icons; Pantry does not render their pages. Unsupported formats, including video, PDF, 7z, RAR/CBR, and standalone compressed streams, use file type icons. No preview helper executables are bundled or launched. Each shelf protects visible thumbnails and evicts older offscreen variants to meet its preview budgets. Source changes replace stale variants. Renderer textures remain while a Hyprland window is parked and are released when its window is destroyed. For preview budgets, see [thumbnail storage](docs/thumbnail-performance.md). Original image bytes and Undo/Redo do not depend on cached previews.

When a window is destroyed, Pantry releases its completed EGL rendering session when using OpenGL and returns free allocator pages on glibc systems. Live contents, history and warm caches remain available. [Measuring window residency](docs/hyprland-performance.md).

See [preview footprint](docs/preview-footprint.md) for the mixed-shelf memory measurement procedure.

With the same optimized binary and private headless Sway fixture, two empty Wayland shelves used **35.47 MiB RSS** with software rendering versus **181.77 MiB** with `PANTRY_RENDERER=glow`. With six mixed previews loaded, the figures were **45.13 MiB** and **200.92 MiB**. The software-rendered empty shelf consumed no CPU ticks during a one-second idle sample. These measurements do not include the compositor or predict every theme, scale, or shelf size.

Image previews respect EXIF rotation/reflection before cropping. Referenced-file previews refresh on reopening or when their jars enter view, including deleted files that return. Unchanged files reuse cached pixels; there is no continuous file watcher or idle polling. Copy and drag retain the originals, including image metadata. [Preview behavior and verification](docs/preview-correctness.md).

## Saved data and Undo/Redo

On Linux, data lives in **`$XDG_DATA_HOME/ing.ovenl.pantry/<name>/`**, normally **`~/.local/share/ing.ovenl.pantry/<name>/`**. Each pantry has a versioned manifest and immutable text and image payload files. File and folder jars store their original paths; those originals are never copied or deleted. Missing references remain in the shelf. `pantry list-shelves` includes saved pantries that are stopped; reopen one with `pantry --shelf NAME toggle`.

There is no automatic expiry. Deleted payloads stay available while Undo/Redo needs them. Each pantry keeps up to **100 actions** and **128 MiB of additional historical source content**. A new edit clears redo. Hiding preserves history; quitting/restarting clears history and retains the current jars. Unreferenced payloads are collected after changes, on clean exit, and at startup after a crash. Active native offers keep their own shared bytes.

Changes become visible after an atomic save on the worker. A failed write leaves the last committed shelf and its history intact. Unknown/corrupt storage fails to open without replacing the saved pantry. See [storage, recovery, and history](docs/persistence.md) for the format, guarantees, limits, and verification.

## Global configuration

Open **Pantry Settings** from the application menu, or run `pantry settings`.
One ordinary window belongs to the daemon; opening Settings starts the daemon
if needed without showing or creating a shelf. Launching it again focuses the
existing window and retains drafts. Closing Settings leaves shelves running.

The bottom bar contains Apply and Discard. Each shelf tab and its sidebar context
menu offers Add shelf, Rename,
and Delete. Add creates an
empty hidden shelf; Rename preserves contents, saved settings, and unapplied
settings drafts; Delete asks for confirmation. Main Shelf cannot be renamed or
deleted. Renaming an open shelf restarts that shelf's runtime, so its session-only
Undo/Redo history resets. A shelf running in a separate process must be closed
before renaming or deleting it from Settings.

**Hide shelf names** removes the header and makes its space available to
content. Set it in Shelf Defaults, or override it for a shelf.
To toggle the current shelf's header directly, right-click the shelf and choose
**View → Hide shelf header** or **View → Show shelf header**.
The header includes an **X** that hides the shelf. Under **View** in Shelf
Defaults or an individual shelf's settings, **Show close button** controls its
visibility and **Close button position** selects **Left** or **Right**. The
defaults are visible and right-aligned. In the shelf's context menu, choose
**View → Close button**, then **Hidden**, **Left**, or **Right** to save the
choice for that shelf.

The sidebar lists Application Settings, Shelf Defaults, and saved shelves. Application Settings contains the optional Rolling Pin integration; Shelf
Defaults contains the defaults inherited by shelves. Each field can use an
explicit value or inherit from its parent: global fields inherit Nix/built-in
defaults, and shelf fields inherit global defaults. Inherited values in the
form include pending global drafts, marked with a dot. Edit any value directly to override it. The reset icon to the right
of each field clears its override and is inactive while the field inherits a value. **Apply** saves every edited
scope; **Discard** abandons the remaining drafts. Conflicts require a field-level
choice, failed scopes retain their drafts, and successful scopes remain saved.
Closing with unsaved changes offers Apply changes, Discard changes, or Keep editing. Drafts are held
only in memory and can be lost if the daemon terminates or the session ends.

The packaged menu entry is now `ing.ovenl.pantry.settings.desktop`; it replaces
the former shelf-toggle entry and New pantry action. Existing pins referencing
the old desktop file may need updating. Continue accessing shelves through
commands and your existing desktop shortcuts.

Pantry reads system defaults from `ing.ovenl.pantry/config.nix.toml` under
the absolute directories in `$XDG_CONFIG_DIRS` (normally `/etc/xdg`). Earlier
directories take priority. It then reads the user's managed `config.nix.toml`
and writable `config.toml` under `$XDG_CONFIG_HOME/ing.ovenl.pantry/` (normally
`~/.config/ing.ovenl.pantry/`). Every file is optional. Each global or named
field can be overridden independently. Only the user's `config.toml` is edited
when a global preference is saved.

Example configuration

```toml
theme = "darcula"
renderer = "cpu" # or "gpu"; CPU is the default on X11 and Wayland

[global_shortcuts]
toggle = ["Ctrl+Alt+P"] # [] disables an inherited shortcut

[animation]
shelf = true # animate window appearance and disappearance
items = true # animate items while resizing, moving, and changing size

[view]
mode = "squares" # or "rows"
grouping = "flat" # or "type" or "color"
square_size = 128 # 64 through 256; retained when switching to rows
row_width = 320   # 160 through 320; Ctrl+wheel adjusts it in row mode
hide_shelf_name = false # true removes the shelf title and divider
show_close_button = true # show the X when the header is visible
close_button_position = "right" # or "left"
allow_rows = true # set false to keep only squares
allow_squares = true # set false to keep only rows
```

At least one view mode must remain enabled. A disabled preferred mode temporarily uses the remaining allowed mode and returns when re-enabled; this does not overwrite the preference. The writable TOML can override individual Nix values; omitted fields inherit from `config.nix.toml`.

Shelf overrides live in `$XDG_CONFIG_HOME/ing.ovenl.pantry/shelves/<name>.toml`,
normally `~/.config/ing.ovenl.pantry/shelves/<name>.toml`. A `shelves/Work.toml`
file can set just the theme and square size for Work.

```toml
version = 1
theme = "nord"

[view]
square_size = 96
```

Omitted fields inherit the named shelf defaults or, if those are absent, the global defaults. A wheel gesture makes only the fields it changes explicit.

`pantry config show` prints the resolved preferences for the default shelf.
Add `--shelf NAME` to inspect another shelf or `--global` to inspect global
defaults. `pantry config set [--global] KEY VALUE` accepts `theme`, `view.mode`,
`view.grouping`, `view.square_size`, `view.row_width`, `view.hide_shelf_name`,
`view.show_close_button`, `view.close_button_position`, `animation.shelf`,
`animation.items`, `view.allow_rows`, `view.allow_squares`, `renderer`, and
`integrations.rolling_pin`. Animation, mode availability, renderer, and
integration settings require `--global`. For theme, shelf header settings, and
view size, layout, and grouping, omitting `--global` saves an explicit value for the selected
shelf. GUI and CLI changes share validation and persistence. Supported saved
changes request live updates while keeping hidden shelves hidden. Renderer
changes apply after Pantry restarts. If a live update is unavailable, the saved
preference applies on the shelf's next start. Settings offers no restart action.
Pantry re-reads direct TOML edits on Settings focus and before Apply.
Use `--all config show` or `--all config set KEY VALUE` to inspect or change all existing shelves.

## Rolling Pin integration

Enable **Rolling Pin integration** in **Application Settings**, or set the same
option in `config.toml`:

```toml
[integrations]
rolling_pin = true
```

Home Manager accepts `programs.pantry.settings.integrations.rolling_pin = true;`.
The integration defaults to disabled. Install Rolling Pin separately. On Linux,
make `rolling-pin` available on PATH. On Windows, use Rolling Pin’s per-user
installer in `%LOCALAPPDATA%\Programs\Rolling Pin`. It starts its own daemon
when needed.
A writable TOML override takes precedence over Nix;
clicking the reset icon in Settings restores the Nix or built-in default.

When enabled, shelf context menus include **Pin via Rolling Pin** for the
clicked or selected image. It creates a floating image pin through Rolling Pin.
Pantry sends JPEG XL images and `.jxl` file references to Rolling Pin as PNG.
Other pasted images and image-file references use their original encoding.
The action is hidden for other content and when the
integration is off. Pinning runs in the background, reports failures, and leaves
the shelf, clipboard, and original files untouched. Applying the setting updates
open shelves and hidden shelves without restarting Pantry.

## Browser integration

**Send to Pantry** adds separate context-menu actions for links, displayed
images, selected text, and the current page in Firefox and Chrome. The toolbar
popup also sends the current page and selects the destination shelf. Right-click
sends show a toast and the popup shows inline status. Sends default to **Main
Shelf**. See [browser setup and troubleshooting](browser-extension/README.md).

## Install on NixOS

These steps assume an existing NixOS flake. While the repository is private,
Nix needs GitHub read access to `Ovenling/Pantry` even when using Cachix.

**Without Cachix**, go straight to the installation steps below. Nix uses
your configured caches and builds any missing packages locally.

**With Cachix**, [enable the Ovenling cache](#enable-cachix-on-nixos) first.
Then follow the same steps. On x86-64 Linux, Nix can download a matching
build. Keep the app’s pinned inputs to maximize cache hits.

Add this input at the top level of your system’s `flake.nix`.

```nix
inputs.pantry.url = "github:Ovenling/Pantry/v0.1.1";
```

Bind the inputs in your existing `outputs` function with
`outputs = inputs@{ nixpkgs, ... }: ...`. Add the following entries to
your host’s `nixpkgs.lib.nixosSystem` module list, keeping your other modules.

```nix
modules = [
  ./configuration.nix
  inputs.pantry.nixosModules.default
  { programs.pantry.enable = true; }
];
```

From the flake directory, replace `HOST` with the name under
`nixosConfigurations` and apply the configuration.

```sh
sudo nixos-rebuild switch --flake .#HOST
```

Keep the updated `flake.lock`. Run `pantry toggle` to open the default shelf.

### Enable Cachix on NixOS

This optional step trusts Ovenling’s signing key system-wide. Do it once
for all Ovenling apps. Add these settings inside `configuration.nix`,
appending to existing lists if present. The cache is public and needs no token.

```nix
nix.settings.substituters = [ "https://ovenling.cachix.org" ];
nix.settings.trusted-public-keys = [
  "ovenling.cachix.org-1:vqCffyVwImYT90BabnmfjphNsqCeiFj7KHYtrf/by10="
];
```

Before adding the app, rebuild with your host name and check that both
the URL and the signing key appear in the output.

```sh
sudo nixos-rebuild switch --flake .#HOST
grep -F ovenling.cachix.org /etc/nix/nix.conf
```

## NixOS and Home Manager

The flake uses **Crane** and shares dependency artifacts between the package and the serial Rust workspace tests. It also checks the browser extension. Run `dev-check` for formatting and Clippy. The pinned Rust toolchain is **1.97.1**. The initial packaged system is x86_64-linux.

For the standalone package, use `inputs.pantry.packages.x86_64-linux.pantry`
or its `default` alias. For a system-wide installation, import
`inputs.pantry.nixosModules.pantry` in your NixOS configuration.

```nix
{
  imports = [ inputs.pantry.nixosModules.pantry ];
  programs.pantry = {
    enable = true;
    settings = {
      view.grouping = "type";
      pantries = {
        "Main Shelf" = { };
        Work = { mode = "rows"; avoid_duplicates = true; };
      };
    };
  };
}
```

NixOS installs the package, writes `/etc/xdg/ing.ovenl.pantry/config.nix.toml`
and supplies `ing.ovenl.pantry.service` to each user's systemd manager.
Autostart requires `DISPLAY` or `WAYLAND_DISPLAY` in the graphical session environment.
With `autostart = false;`, start the unit manually with
`systemctl --user start ing.ovenl.pantry.service`. Changes to system
defaults trigger a restart of the running NixOS-managed user service during
a switch. Each user's settings
and shelf data stay in that user's profile. System-wide defaults are public.

For a per-user installation, import `inputs.pantry.homeManagerModules.pantry`
in Home Manager. Both modules also expose a `default` alias and support
`enable`, `package`, `autostart` and `settings`. Choose one module to manage
autostart for a given user. Optional compositor and browser integration
belongs to Home Manager. Here is an example for a Hyprland user.

```nix
programs.pantry = {
  enable = true;
  autostart = true;                 # Default: start hidden with the graphical session
  hyprland.float = true;            # Optional: float before Hyprland tiles the window
  settings = {
    pantries = {                     # Default: { "Main Shelf" = {}; }
      "Main Shelf" = {};             # Inherit global defaults
      Work = {
        theme = "Dracula";
        mode = "rows";
        row_width = 320;
        close_button_position = "left";
      };
    };
    theme = "darcula";
    renderer = "cpu";
    globalShortcuts.toggle = [ "Ctrl+Alt+P" ];
    integrations.rolling_pin = true; # Optional: requires rolling-pin on PATH
    animation = { shelf = true; items = true; };
    view = {
      mode = "squares";
      grouping = "flat";
      square_size = 128;
      row_width = 320;
      hide_shelf_name = false;
      show_close_button = true;
      close_button_position = "right";
      allow_rows = true;
      allow_squares = true;
    };
  };
};
```

`settings.pantries` maps pantry names to optional flat `theme`, `mode`,
`grouping`, `square_size`, `row_width`, `hide_shelf_name`, `show_close_button`,
`close_button_position`, `avoid_duplicates`, `allow_rows`, and `allow_squares` defaults. The view
fields have the same types and bounds as global `settings.view`.
Theme IDs and display names are case insensitive. An empty entry inherits the
global values; an explicit `pantries = {};` configures no startup shelves.

Both modules install the package and support one user service for the names in
`settings.pantries`. The daemon starts with `graphical-session.target`, loads
those shelves hidden, and restarts on failure. Unconfigured shelves open
in the same daemon on demand. Your session must import the normal display
environment into the user service manager, including `XDG_CURRENT_DESKTOP`, the
session bus, and `SWAYSOCK`, `NIRI_SOCKET`, `MANGO_INSTANCE_SIGNATURE`, or
`WAYFIRE_SOCKET` where applicable. Set
`autostart = false` to start the daemon on demand. The module writes `programs.pantry.settings.globalShortcuts.toggle` to
`[global_shortcuts]` in the managed TOML file and leaves compositor bindings alone.

`hyprland.float` defaults to `false`. Enable it when Home Manager manages a Hyprland Lua configuration. It adds exact-class rules so Pantry floats on its initial map, before the compositor can rearrange tiled windows, without taking initial focus or drawing at the temporary position. The compositor reveals Pantry after its placement integration confirms the saved geometry. Pantry still handles pinning and remembered placement through its own Hyprland integration.

Home Manager generates the read-only `config.nix.toml` under `~/.config/ing.ovenl.pantry/`.
Changing these settings restarts `ing.ovenl.pantry.service` during Home Manager
activation so it reads the new defaults. Shelf contents stay under
`$XDG_DATA_HOME/ing.ovenl.pantry/`. The writable preferences for each shelf
stay alongside the global configuration in `shelves/<name>.toml`.

Pantry applies built-in defaults, then global settings, then named shelf
defaults and finally saved shelf overrides. Within each scope the priority
rises from system defaults to Home Manager and then to writable preferences.
Resetting a shelf field reveals its named default before falling
back to the global value. Declared defaults do not create writable overrides.
Per-pantry tables also work in TOML as `[pantries.Work]`. Renaming a shelf through
the GUI leaves its Nix declaration unchanged; update that declaration separately.

## Debian, Ubuntu and Fedora packages

Follow the [package installation instructions](docs/releases.md) for your distribution.
The package starts `ing.ovenl.pantry.service` with the systemd user
`graphical-session.target` on X11 and Wayland. Shelves stay hidden until requested.
Use `pantry toggle` to open a shelf and start the daemon if it is stopped.
To opt out of login startup, run `systemctl --user mask ing.ovenl.pantry.service`.

The packages include Pantry Settings, shell completions and a system-wide
native host for Firefox. Install the browser extension separately. The optional
GNOME Shell 50 extension is available after logging back in. Enable it with
`gnome-extensions enable ing.ovenl.pantry` if you want shelf placement support.

## Settings accessibility

Use Ctrl+Page Up and Ctrl+Page Down to cycle through categories,
and Tab or Shift+Tab to move focus. The settings window exposes
controls to assistive technologies through AccessKit. To reduce motion manually,
launch with `OVENLING_REDUCED_MOTION=1`.

## Development and verification

On Linux, run the settings visual regression tests in the development shell.
They compare compact and wide layouts in both themes at 150% and 100% scale,
respectively.

```sh
cargo test --locked -p pantry-app --features visual-tests settings_visual_regression
```

For intentional changes, prefix the command with `OVENLING_UPDATE_GOLDENS=1`
and review the images in `crates/pantry-app/tests/visual/` before committing.

Use `dev-fmt`, `dev-lint`, or `dev-test` for individual checks inside `devenv shell`; `devenv shell -- dev-check` runs the full development gate directly. `devenv test` performs environment smoke checks without building the application. Development inputs are pinned separately in `devenv.lock`; update them with the devenv CLI and keep their nixpkgs revision aligned with packaging intentionally.

```sh
devenv shell
devenv test                 # toolchain, native headers/linking, metadata
dev-check                   # fmt, strict Clippy, serial workspace and browser tests
nix flake check .           # package, workspace, browser and module tests
nix build .#checks.x86_64-linux.modules  # module evaluation and CLI precedence
nix build .#pantry
```

The compositor Home Manager checks evaluate real pinned Home Manager, niri-flake,
and Mango modules. They cover optional integrations, configuration merging, and
session environment imports. Validate their generated Niri and Mango configurations
with the compositor parsers using:

```sh
devenv shell -- nix eval --impure --json --file tests/compositor-home-manager-check.nix
devenv shell -- nix build --impure --no-link --expr '(import ./tests/compositor-home-manager-check.nix).artifacts'
```

`Cargo.lock` fixes the registry dependencies and exact upstream softbuffer Git
revision. Crane fetches and caches those sources normally; no vendored API
restoration is needed. The full package build above verifies compilation and
installation; `dev-check` does not exercise Crane's dependency build.

Without Nix, use the pinned Rust toolchain, a C compiler, pkg-config, Fontconfig, an installed sans-serif outline font, Wayland, libxkbcommon, X11 libraries (Xlib, Xlib-XCB, XCB, Xcursor, Xi, Xrandr, Xrender, Xfixes and xkbcommon-x11), OpenGL/EGL, and libavif 1.2 or newer with dav1d decoding enabled. Previews are rendered in the Rust process without spawning preview executables. The standalone `devenv.nix`, `devenv.yaml`, and generated `devenv.lock` own development. `flake.nix` and its unchanged `flake.lock` own packaging, NixOS and Home Manager installation. Both use the same native dependency helper and base nixpkgs revision; optional desktop test packages use the separate `desktop-nixpkgs` input. Shell entry does not build Pantry.

Native tests use private compositors/servers, private data directories, and synthetic data. They do not read or write your desktop clipboard or saved pantries:

The optional `native-tests` profile includes GNOME Shell/Mutter, Niri, Sway,
Plasma/KWin (including Plasma Shell), MangoWC, LabWC, and Wayfire. The added
desktop packages use a separate testing pin; the Rust/toolchain pin is unchanged.
The serial desktop matrix uses one private
1280 × 900 output and software rendering. It checks exact clipboard text, PNG,
and file references, independent GTK drag transfers, rendered hide/show, multiple
shelves, Undo/Redo, Settings, and actual remembered placement after reopening and
restart where a placement API is available. LabWC has a separate native suite
with compositor-rule stacking and two-workspace visibility checks, without
claiming a placement API. GNOME's companion checks cover lock mode, extension loss, and output
scale changes. These fixtures do not qualify physical monitors or GPU drivers.
Mango's scenefx renderer needs DMA-BUFs; its test selector boots an owned QEMU
virtio/virgl guest backed by host software rendering. It uses KVM CPU acceleration
when the current user already has access, otherwise TCG. It exports the Nix store
read-only and an owned test directory read/write, with no networking, disk
installation, or host GPU passthrough. The VM needs about 2 GiB of guest RAM.

```sh
devenv --profile native-tests shell -- cargo build --workspace --bins --examples --locked
devenv --profile native-tests shell -- dev-native-env-check
devenv --profile native-tests shell -- python3 -m unittest discover -s tests -p 'test_compositor*.py'
devenv --profile native-tests shell -- dev-test-compositors
devenv --profile native-tests shell -- dev-test-compositors --compositor sway niri
devenv --profile native-tests shell -- dev-test-compositors --compositor mangowc labwc wayfire
devenv --profile native-tests shell -- dev-test-compositors --renderer glow
devenv --profile native-tests shell -- dev-test-gnome
devenv --profile native-tests shell -- python3 tests/compositor_settings_clipboard.py
devenv --profile native-tests shell -- python3 tests/wayland_rendering.py
```

Run native suites serially. The matrix retains per-desktop logs, screenshots,
registry dumps, exact tested binary hashes, and JSON outcomes under its printed
`target/compositors-*` directory. An explicit `--output` directory must not exist.
Every selected desktop must pass for exit status zero. See the
[desktop compatibility and limits](docs/linux-compatibility.md#native-desktop-compatibility).

```sh
devenv --profile native-tests shell
cargo build --workspace --bins --examples --locked
python3 tests/plain_view.py --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/resident_pantries.py --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/shared_daemon.py --binary target/debug/pantry
python3 tests/item_actions.py --binary target/debug/pantry --driver target/debug/examples/input_driver --output "$(mktemp -d)/item-actions"
python3 tests/persistence_history.py --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/failure_notifications.py --binary target/debug/pantry --driver target/debug/examples/input_driver --server target/debug/examples/notification_server
python3 tests/window_placement.py --binary target/debug/pantry --driver target/debug/examples/input_driver # Hyprland 0.56+ in PATH; Wayland parent required
python3 tests/native_smoke.py --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/chromium_image_drag.py --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/chromium_image_drag.py --firefox firefox --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/rendering_scale.py --binary target/debug/pantry
python3 tests/preview_correctness.py --binary target/debug/pantry
python3 tests/content_labels.py --binary target/debug/pantry
python3 tests/system_fonts.py --binary target/debug/pantry
python3 tests/image_transfers.py --output "$(mktemp -d)/image-transfers" # Image priority, persistence, copy, and file/folder drops
python3 tests/hyprland_incoming.py --sway --binary target/debug/pantry --driver target/debug/examples/input_driver
```

The system-font fixture uses private Fontconfig overrides with Inter, Fira Code, and Noto Color Emoji to exercise collection, variable, missing and bitmap-only UI fonts. Desktop font settings stay intact. Noto supplies the bitmap-only test case. Single-emoji previews do not require it.

The Settings fixtures use private session/accessibility buses, synthetic shelves, and a test appearance portal. With `devenv --profile native-tests shell`, run:

```sh
python3 tests/settings_window.py --binary target/debug/pantry --backend wayland --prestart-daemon --interactive --appearance --scale 2 --keyboard --termination
python3 tests/settings_window.py --binary target/debug/pantry --backend wayland --interactive --shelf-management
python3 tests/settings_window.py --binary target/debug/pantry --backend wayland --interactive --appearance --rolling-pin-design
```

These exercise real controls and keyboard input, inheritance, multi-scope Apply, validation, close protection, external conflicts, deleted-draft recovery, and desktop light/dark changes. The test portal requires `dbus-next`; the native-test shell supplies it and the AT-SPI launcher. They never connect to the user's desktop bus or clipboard.

Add `--broken-start --recovery-only` to the interactive prestarted fixture to exercise damaged startup diagnostics and repair.

The Hyprland suites require Hyprland 0.56+ with Lua configuration and open a private nested compositor. Run nested suites serially:

```sh
python3 tests/hyprland_clipboard.py --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/chromium_image_drag.py --hyprland --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/drag_recovery.py --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/hyprland_incoming.py --expect-copy-rejection --binary target/debug/pantry --driver target/debug/examples/input_driver
python3 tests/hyprland_performance.py --binary ./result/bin/pantry --label cleanup --expect-cleanup # NVIDIA benchmark; use an optimized build
```

For patched Hyprland, omit `--expect-copy-rejection`, pass its executable with `--hyprland`, and add `--source-probe target/debug/examples/dnd_source` to check independent Copy/Move/Ask sources. See [the drag negotiation guide](docs/hyprland-drag-fix.md).

The unfinished-drag test needs XWayland for its independent, deliberately incomplete XDND target. It disables inherited input only in its private compositor, creates its own virtual input, and places the receiver clear of the shelf. The clipboard, Chromium, and real-application incoming suites disable XWayland. Artifacts and results are left in printed `/tmp/pantry-*` directories. The native-test shell's Chromium, Firefox, and Nautilus are test endpoints, separate from Pantry's production package. The Chromium fixture checks the browser File API with exact PNG hashes, dimensions, cancellation, and a transfer over 8 MiB. It does not use Discord or establish compatibility with every attachment receiver.

Further compositor, hardware and accessibility testing remains. See [the architecture guide](docs/architecture.md),
[Linux compatibility limits](docs/linux-compatibility.md), and
[the host ADR](docs/adr/0001-eframe-native-transfers.md).
