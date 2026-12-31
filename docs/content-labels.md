# Link, file and single-emoji labels

Labels affect presentation only. Copy, drag, sorting and Undo/Redo
preserve the original content.

## Links

The host is centered above the path, query and fragment. Host lettering is
up to 13.25 logical pixels and details are 11.25, both using the system Medium
face. Hosts shrink as far as 11.25 pixels to avoid an orphaned short TLD before
wrapping when necessary.
The full ASCII host retains subdomains, IPv6 brackets and non-default ports;
credentials are omitted from the label. Paths display readable percent-encoded
text, with control characters kept out of labels. Long paths, queries and
fragments are shortened. Root links can display just the host.

Copy and drag retain the exact original URL, including credentials, encoding,
parameters, fragments and surrounding whitespace. The preview worker can fetch
a favicon for display. **Download and use image** saves an image from a direct
PNG, AVIF, JPEG XL, JPEG, or WebP URL and labels the item **URL image**. Copy and drag then use
the image bytes. **Use as link** restores the original URL.

## Files and folders

File type labels use a short extension such as PDF, ZIP, PNG, JPG, TXT or NIX. Common video
and audio extensions use VIDEO/AUDIO. Compressed tar archives use TAR. Unknown,
long or unusual extensions retain FILE; folders retain FOLDER. This is a
filename-based display hint, not MIME validation or a promise that the file
can be decoded. Existing raster-image previews remain unchanged.

Filename layout measures the available tile width and row count, shortening
in the middle while preserving ordinary extensions and `.tar.gz`, `.tar.bz2`,
`.tar.xz` and `.tar.zst` suffixes. Truncation respects grapheme boundaries.
Distinct paths with the same basename receive the shortest distinguishing
parent suffix. Duplicate jars referencing the same path alone need no context.
Removing or undoing a collision updates the other jar's label; sorting keeps
context associated with the original item ID. Labels are recalculated when
the item list changes, with no filesystem checks on the render thread.

## Single emojis

An exact lookup in the [Unicode 17 emoji sequence database](https://docs.rs/emojis/0.9.0/emojis/)
recognizes one emoji, including skin tones, flags, keycaps and joined sequences.
Surrounding whitespace is ignored only for detection. Multiple emoji, prose,
standalone digits/modifiers, incomplete joiners and explicit text-presentation
variants remain ordinary text. Shortcodes such as `:bread:` are not expanded.

The shelf uses [Twemoji 17.0.3](../assets/twemoji/README.md) for single emoji
on Linux and Windows. The preview worker looks up the complete sequence,
decompresses one page of the bundled catalog and draws the SVG with resvg.
It centers the symbol without stretching it, at the requested preview size
up to 512 pixels. A missing preview falls back to the readable emoji name.
Ordinary text still uses system fonts.

The shelf caches decoded thumbnails, including failed lookups, while the
item remains on the shelf. Hiding the shelf stops preview work.

Original text remains authoritative: flags, variation selectors, modifiers,
joiners and whitespace copy and drag byte-for-byte, including after Undo or
hide/show. A rendered emoji never becomes an image item or PNG transfer.

## Verification

The native label fixture checks rendering, exact URL, URI and emoji clipboard
bytes, Undo, file order, cache reuse and density changes at 1×, 1.5× and 2×.

```sh
devenv --profile native-tests shell
cargo test --workspace --locked
cargo test -p pantry-ui --locked -- --ignored
cargo build --workspace --bins --examples --locked
python3 tests/content_labels.py --binary target/debug/pantry
```
