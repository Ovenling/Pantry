# Linux compatibility and limits

See [architecture](architecture.md) for the shared daemon and
[releases](releases.md) for packaged targets.

## Native desktop compatibility

Window placement and stacking depend on the window manager or compositor. See
[window placement](window-placement.md) for setup and fallback behavior.

| Desktop | Placement constraints |
| --- | --- |
| X11 | Restores the shelf center and requests always-on-top. A tiling window manager may override either request. |
| Sway | Floating and sticky windows |
| Niri | Floating within one workspace |
| Plasma | Above ordinary windows across workspaces |
| GNOME | Above and sticky with the optional Shell extension |
| MangoWC | Floating and global on the current output. OpenGL remains unverified. |
| Labwc | Shelf-specific stacking and workspace rules |
| Wayfire | Above and sticky with the required IPC plugins |

A software-rendered session cannot establish hardware driver compatibility.
Check the actual display layout, scale, renderer and compositor version.
On Wayland, verify that resizing updates the view without further input.
Headless X11 checks alone cannot establish visual fidelity.

## Native transfers

On X11, Pantry owns the clipboard selection independently of shelf visibility.
Each shelf registers an XDND proxy. To exercise clipboard transfers, including
large incremental offers and recovery from stalled transfers, run
`python3 tests/x11_clipboard.py --binary target/debug/pantry` with Xvfb, xclip,
xdotool, Pillow and python-xlib. The `native-tests` profile provides them.

Browser attachment handling varies with browser version and destination.
Check ordinary file uploads before testing an image drag. A successful
file input does not establish compatibility with a messaging client.
Firefox 157 attachment handling remains unverified.

Stock Hyprland 0.56.2 can select Move when a source offers both Copy and
Move. Pantry rejects these drops to protect the source. See the
[negotiation guide](hyprland-drag-fix.md) for the tested correction.
An explicitly rejected XDND drop can also omit the source notification.
In that case, drag feedback can continue until ordinary pointer input resumes.

## Previews and memory

[Thumbnail storage](thumbnail-performance.md) grows with viewed items.
[Window residency](hyprland-performance.md) and [mixed previews](preview-footprint.md)
measure different costs. Check [orientation](preview-correctness.md) and
[content labels](content-labels.md) independently of memory use.

## Remaining boundaries

- File and folder references depend on their original locations.
  Undo history lasts for the running session.
- Ordinary text uses installed fonts. Single-emoji previews use the bundled
  [Twemoji catalog](../assets/twemoji/README.md).
- Additional fractional scales, multiple seats, accessibility tools,
  color management and broader desktop interoperability require separate
  testing. The native suite targets Linux Wayland.
