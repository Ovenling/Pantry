# Image orientation and referenced-file previews

Memory pressure within a shelf’s preview budget can evict offscreen thumbnails.
Removing an item or changing its source invalidates all crops and densities.

Pantry applies EXIF rotation and
reflection before cropping a preview, and revalidates referenced-file previews
when they are requested after reopening or enter view. The originals remain
the source for copy and drag operations.

## Behavior

All eight EXIF orientations are supported, including the two diagonal
reflections. Quarter turns swap dimensions before the tile crop is calculated.
PNG, JPEG and WebP metadata are covered by fixtures; GIF retains its existing
still-frame behavior. Missing or invalid orientation falls back to the stored
pixel order. Color-profile conversion remains separate future work.

References are checked on the preview worker:

- After the window reopens, before reusing its cached previews.
- When a jar enters the nearby working set.
- When a prefetched jar becomes visible, even if its ID was already requested.

Unchanged files reuse the same decoded allocation and preview revision.
Changed files get new pixels; missing, unsupported or unreadable images lose
their old texture and use the existing file type and name label. The jar
keeps its identity and reference. A file that reappears or becomes a supported
image again recovers on the next qualifying visit.

There is **no continuous file watcher or periodic polling**, either visible or
hidden. Editing a file while its jar stays visible does not immediately refresh
it; hide/show or scrolling away and back triggers revalidation. Successful
refreshes add no controls or notifications.

## Ownership and limits

The cache stores a metadata stamp alongside each disposable preview. It uses
size, modification time and read-only status; Unix also includes device, inode
and change time with nanosecond precision. This detects atomic replacements
that preserve size/mtime, in-place rewrites with restored mtime, and permission
changes. Access time is excluded so reading an unchanged file does not
invalidate its cache entry. Stamps are metadata comparisons, not content hashes.

Metadata checks, file reads and decoding run outside the UI/model locks on the
existing single preview worker. Requests remain a coalesced, bounded working
set. Metadata is compared before and after preparation; a changing file gets
one retry. If it remains unstable, no preview is published and its next visit
can retry. A hide or superseding request discards stale results. An already
started filesystem operation can finish after hiding; no timer starts more work.
Unix opens use nonblocking mode and check the opened file's metadata, so a
reference replaced by a FIFO cannot block waiting for a writer.

A changed preview revision reaches the view even if it already holds a texture
at the same resolution. An absent preview explicitly releases the old texture;
restoration uploads the new one. The view retains handles and revision numbers,
not duplicate CPU pixels. The shelf cache retains viewed items, including
negative results, and a parked window keeps its textures.
Existing input, dimension and decoder-allocation limits remain in force. Original bytes, file paths,
manifests, history and native offers do not depend on a preview revision.

## Verification

The regression suite covers the following cases.

- Every orientation in PNG/JPEG/WebP, both EXIF byte orders, dimensions after
  rotation/cropping, missing/invalid/truncated metadata, and untouched originals.
- Allocation reuse for unchanged files, no work on repeated frames or hidden
  changes, cached failures and recovery, and already-prefetched visibility entry.
- Same-size/mtime atomic replacement and in-place rewriting on Unix; a replaced
  FIFO; stale publication rejection; revision-driven texture removal/recovery
  and bounded negative entries.

Use the private Sway fixture to check rendered orientation, scrolling,
reopening, file replacement and removal, and unchanged clipboard bytes.
Check that idle and hidden shelves stop requesting new previews.

```sh
devenv --profile native-tests shell
cargo build --workspace --bins --examples --locked
python3 tests/preview_correctness.py --binary target/debug/pantry
```

See the [thumbnail](thumbnail-performance.md) and [hardware](hyprland-performance.md)
measurement procedures for timing checks.
