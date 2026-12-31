# Measuring window residency on Hyprland

A parked shelf keeps its renderer textures. Destroying the window releases
them while the daemon retains live data, undo history and decoded previews.
When using OpenGL, the host releases the EGL thread after the painter and
context have been destroyed. See [architecture](architecture.md).

## Method and limits

Use a private nested Hyprland session. Record compositor and driver versions,
the renderer, output geometry and whether the window is parked or destroyed.
Compare empty and populated shelves under the same settings. Measure first
open separately from subsequent cycles. Sample resident and proportional
memory after an equal settling interval and report GPU memory separately.
A screenshot includes polling and capture overhead. It does not measure the
exact presentation time.

## Reproduction

Hyprland 0.56+, `hyprctl`, `nvidia-smi`, and a live parent Wayland session are
required in addition to the native test shell. The fixture prints its artifact
directory and preserves measurements, captures, per-process mappings and logs.

```sh
nix build .#pantry
devenv --profile native-tests shell -- python3 tests/hyprland_performance.py \
  --binary ./result/bin/pantry --label residency \
  --counts 0 256 --cycles 20
```

To measure allocator behavior separately, build the diagnostic probe in
a temporary directory.

```sh
probe="$(mktemp -d)/allocator_probe.so"
cc -shared -fPIC -O2 -Wall -Wextra -Werror -pthread tests/allocator_probe.c -o "$probe"
```

Pass `--probe "$probe"` to the fixture. Add `--trim` to measure an explicit
trim after hiding. The probe only opens its socket in the fixture's private
runtime directory. The production binary does not link it. Keep instrumented
timings separate from the baseline comparison.
