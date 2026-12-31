# Plain square view

Pantries without a saved appearance open a plain **640 × 400** window. Each
item occupies a square with a flat type label and wrapped content. Colors fill
the tile; images and image files cover it with a square center crop and readable
captions. Single emojis fit inside the tile.

Drag any edge or corner to resize, down to **200 × 200**. Tiles fill the available
width and reflow into fewer or more columns. The chosen height stays fixed as
items arrive or leave; excess rows scroll vertically. Arrow keys follow the
current columns, and Home/End reveal the selected item. Drag the shelf-name
header or use Alt+drag to move the window.

Dragged tiles return to their slots with visible movement. Reordering rows and
resizing a row window move cards through their old and new positions, including
across column boundaries. A resize can interrupt and retarget an in-flight move
without jumping to a new grid coordinate.

Hover lifts
an item; selection keeps it raised and slightly larger; a successful double-click
copy gives one upward/enlargement pulse; dragging raises and shakes it. Shift
must remain held for local sorting. Ordinary drags make native copy offers.
Ctrl+A selects all and Ctrl+I inverts the selection in the focused shelf. Empty
shelves show a large muted “Empty” label. Delete, Undo/Redo, paste, exact clipboard bytes and transfer lifetimes retain
their existing behavior. The whole window fades on show/hide.

```sh
pantry --shelf work config set theme plain
pantry --shelf work show
pantry --shelf work config set theme dracula
```

Changing the theme preserves items, order, selection and history. Each named
shelf owns its appearance and session dimensions.

Image thumbnails are cropped from the oriented source for
the requested shape, before downsampling. A layout change supersedes in-flight
work, while earlier crop variants stay in the shelf cache. Viewed thumbnails
remain decoded until their item is removed; GPU textures remain while the window
is open or parked and are released on destruction. Emoji previews remain aspect-preserving and
uncropped. Original payloads and file references are never rewritten.

![Plain view with text, color, emoji, image, file and link items](plain-view.png)

![The same square grid in a narrower window](plain-view-narrow.png)

## Verification

The repeatable native fixture creates its own headless Sway compositor, private
XDG directories, and synthetic inputs; it removes `DISPLAY` and disables
XWayland. It checks rendered square bounds, hover/selection/copy motion, exact
clipboard content, Shift sorting and Undo, rejected native drags, actual pointer
corner resizing, narrow-column navigation, scrolling, Delete/Undo, preserved
dimensions through hiding and theme changes, complete repaint after resizing,
fractional/2× display density, and saved appearance on restart.

```sh
devenv --profile native-tests shell
cargo build --workspace --locked
cargo build -p pantry-platform --example input_driver --locked
python3 tests/plain_view.py --binary target/debug/pantry \
  --driver target/debug/examples/input_driver
```

These checks exercise software-rendered Wayland in a private session.

## Regular window appearance

The regular window has a 14-point rounded border and transparent corners.
Rotated tile and image meshes feather their edges at one physical pixel, including
fractional display scales. Selection adds a soft accent-colored shadow and
stronger grounding shadow; the tint follows the active palette.

Regular themes now include `plain`, `dracula`, `darcula`, `catppuccin` (Mocha),
`catppuccin-latte`, `nord`, `gruvbox`, `solarized-dark`, and `tokyo-night`.
Choose one using `pantry --shelf work config set theme dracula`; `list-themes` lists
the supported palettes. Switching themes
keeps the window, dimensions, selection, and contents.

Type and filename labels have translucent rounded backplates. Over images,
these sample a blurred version of the underlying preview using matching crop
coordinates. The blur is generated once per thumbnail revision at a maximum
64-pixel edge; both textures contribute to the renderer's memory use.
This blur is local to the image tile and requires no desktop compositor blur.

Restored items initialize their rows, columns, selection, and selected-item
scroll position from the first native viewport size, before the window fades
in. Reopening a resized window no longer reflows from four-column positions.
Subsequent manual resizes and sorting retain their normal animations.

![Regular Plain window with rounded corners and frosted labels](regular-plain.png)

![Dracula regular palette with a selected tile](regular-dracula.png)

The restore regression checks the first and intermediate frames at 200, 340,
and 826-point widths, including selected-item scroll position; later resizing
still animates. Unit coverage also checks rotated flat-mesh feather widths,
premultiplied blur pixels, and thumbnail texture ownership.
