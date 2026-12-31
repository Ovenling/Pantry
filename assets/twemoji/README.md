# Twemoji shelf previews

The [community Twemoji 17.0.3 release](https://github.com/jdecked/twemoji/releases/tag/v17.0.3)
supplies 4,009 original SVGs, including Emoji 17.0 artwork. See
[NOTICE.txt](NOTICE.txt) and [LICENSE-GRAPHICS](LICENSE-GRAPHICS).

Normal builds use the checked-in catalog. For a single emoji on the shelf,
Pantry looks up the complete Unicode sequence, decompresses one page, and
renders the matching SVG at the requested preview size. Both the indexer
and reader ignore U+FE0F while preserving joiners, modifiers, regional
indicators and flag tags. The preview needs no emoji font or network
connection. Clipboard data stays plain text.

## Reproduce the catalog

Run the following from the project root with Python 3 and the Brotli 1.2.0
command-line tool. The script verifies the source archive's SHA-256 before
reading any artwork. Omit `--check` to regenerate the files.

```sh
curl -fL https://codeload.github.com/jdecked/twemoji/tar.gz/refs/tags/v17.0.3 -o twemoji.tar.gz
python3 scripts/pack-twemoji.py --check twemoji.tar.gz
```

Each line of `pages.tsv` gives the last sequence of a sorted page, the
part number (0 for `a.bin`, 1 for `b.bin`), the byte offset and the
compressed length. Each Brotli page expands to at most 128 KiB of alternating
UTF-8 keys and unmodified SVG files, each terminated by a zero byte.
