# Thumbnail memory and opening speed

## Limits and ownership

Each shelf has two 64 MiB decoded thumbnail budgets. Images up to 64 KiB
use one pool and larger images use the other. Each pool evicts the least
recently used offscreen variants first. Visible previews can exceed the
budgets until they leave view. Hiding a shelf removes that protection. A parked window keeps textures until destruction.
Undo and saved snapshots hold no thumbnails.

The [image preview worker](../crates/pantry-app/src/preview.rs) limits
ordinary image input to 64 MiB and 32 × 1024 × 1024 pixels. Its thumbnail
edge limit is 512 pixels and its Quick Look limit is 1600 pixels. Special
formats have separate checks. These are per-image limits. The 128 MiB
source-payload budget excludes previews, metadata, texture uploads,
decoder scratch space and driver allocations.

## Measurement method

Run the optimized binary in a private Sway session with software rendering.
The fixture restores shelves referencing the same synthetic PNG to isolate
preview growth from source data. Compare the same item counts and repeat
each run. Record the time to mapping separately from the time to a capture
showing the first row of thumbnails. Sampling includes capture overhead.

Read RSS and PSS from `/proc/<pid>/smaps_rollup` after the same idle
interval. RSS counts shared pages in full. PSS apportions them. Compare
first open, reopen and hidden states separately.

```sh
nix build .#pantry
devenv --profile native-tests shell -- python3 tests/thumbnail_performance.py --binary ./result/bin/pantry --counts 0 24 256 --repeats 5 --label thumbnails
```

For hardware rendering, follow the [Hyprland procedure](hyprland-performance.md).
