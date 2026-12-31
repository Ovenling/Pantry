# Measuring in-process previews

The preview worker runs inside the daemon. Compare equivalent builds using
the same inputs, window dimensions, renderer and allocator settings.

Each run starts a fresh Pantry daemon and a private headless Sway session with
software rendering. The shelf is measured hidden and empty, visible and empty,
visible with the same six items, and hidden again with its thumbnails cached.

Record RSS and PSS separately from bytes owned by cached previews. Shared
libraries, decoder buffers and allocator pages can affect process memory.
Use a second shelf to check the additional per-shelf cost.

```sh
nix build .#pantry
devenv --profile native-tests shell -- python3 tests/preview_footprint.py --binary ./result/bin/pantry --label single
devenv --profile native-tests shell -- python3 tests/preview_footprint.py --binary ./result/bin/pantry --label pair --two-shelves
```

See [thumbnail limits](thumbnail-performance.md) and the
[Hyprland measurement procedure](hyprland-performance.md).
