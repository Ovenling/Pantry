# Saved pantries and Undo/Redo

Pantry saves each named collection automatically. Text, links, CSS color values,
pasted AVIF/JPEG XL/JPEG/WebP/PNG images, file/folder references, item IDs, and jar order survive quitting and
restarting. `pantry list-shelves` lists saved and
running names; use `pantry --shelf NAME toggle` to reopen one.

## Location and format

The data root is `$XDG_DATA_HOME/ing.ovenl.pantry/`, or `$HOME/.local/share/ing.ovenl.pantry/` when
XDG_DATA_HOME is unset, empty, or relative. For the default pantry:

```text
~/.local/share/ing.ovenl.pantry/Main Shelf/
├── manifest.json
├── image-checks-v1 (optional)
├── store.lock
└── objects/
    ├── <item-uuid>.txt
    ├── <item-uuid>.jxl
    ├── <item-uuid>.avif
    ├── <item-uuid>.jpg
    ├── <item-uuid>.webp
    └── <item-uuid>.png
```

Pantry caches SHA-256 digests of successfully validated images and their formats
in `image-checks-v1`. Startup still reads each payload and checks its length and
digest. New or changed images pass full decoder validation before the shelf opens.
Removing the cache causes a full check on the next open.

The version-1 JSON manifest records ordered IDs, content kinds, payload lengths,
reference paths, and an optional manual group color for each item. A missing
color means the item is ungrouped. The grouping view and the separate type and
color section orders live in the shelf's TOML file. Payload files contain
the exact original bytes, including
text whitespace and AVIF/JPEG XL/JPEG/WebP/PNG encoding. Paths preserve native Unix filename bytes,
including names that are not UTF-8. Jars with identical contents still have
independent IDs and payload objects. Thumbnails are regenerated, not persisted.

Directories use mode 0700 and files use mode 0600. A per-pantry file lock remains
held for the resident's lifetime, including while hidden. It also prevents two
different runtime sessions from writing the same saved pantry concurrently.
The separate socket under `$XDG_RUNTIME_DIR/ing.ovenl.pantry/` is only for live commands.

Pantry keeps these files outside the data directory.

| Purpose | Linux default | Windows |
| --- | --- | --- |
| Preferences | `~/.config/ing.ovenl.pantry/shelves/<name>.toml` | `%APPDATA%\ing.ovenl.pantry\shelves\<name>.toml` |
| Placement | `~/.local/state/ing.ovenl.pantry/<name>/window.json` | `%LOCALAPPDATA%\ing.ovenl.pantry\.state\<name>\window.json` |

Absolute `XDG_CONFIG_HOME` and `XDG_STATE_HOME` override the Linux roots.
Each version-1 TOML file contains just the shelf's explicit settings.
Renaming a shelf moves its files within each root. Deleting a shelf removes its
preferences and placement. An existing destination blocks a rename.

`window.json` stores the monitor and position separately from the jar manifest.
It survives cleanup and does not enter Undo/Redo. Invalid placement is reported
and ignored without preventing valid jars from opening. See [window placement](window-placement.md)
for its format, capture timing, and monitor fallback behavior.

File and folder jars save references, never managed copies. Removing, undoing,
or cleaning up a jar never changes its original. Missing originals retain their
jars; previews can be absent and transfers report an access error. Restoring the
original location makes the reference usable again.

## History and cleanup

| Action | Ctrl+Z | Ctrl+Shift+Z |
| --- | --- | --- |
| Paste, drop, or add | Remove the added jars | Restore the same jars |
| Delete | Restore the jar at its previous position | Remove it again |
| Shift-drag sort | Restore the previous order | Reapply the sort |

A file/drop batch is one action. Values in `pantry add text` are individual
additions. Copy, native drag transfers, selection, showing, and hiding are not
history actions. A successful new edit clears redo; no-ops and rejected edits do
not. Undo restores stable IDs, exact contents, and ordering. Its previews are
reused from the shelf cache or regenerated from the original contents.
Departure animations reverse continuously; returning shelves finish opening
before their jars appear.

Each pantry retains at most **100 actions** and **128 MiB of historical source
bytes beyond its live jars**, counting each retained item once. Oldest undo
actions are evicted first; if necessary, the farthest redo actions are evicted
next. This is additional to the existing 128 MiB live source budget. Thumbnails,
metadata, snapshots, staging files, and active transfers add memory or disk use.
The shelf retains decoded thumbnails for viewed items and the open window retains
their textures; memory grows with viewed item count. History does not retain
thumbnails. There is also a 16 MiB serialized manifest limit. These are
component limits, not a total process-memory guarantee.

History lasts for the running session. Hiding keeps it; quitting or restarting
clears it while retaining the current jars. Loading a saved pantry does not
create a synthetic addition to undo.

There is no time-based expiry. After a committed change, payloads stay on disk
only while live jars or undo/redo entries reference them. Clean exit collects
everything except live payloads. Startup does the same for orphaned payloads and
abandoned temporary writes after a crash. Only recognized, regular app-owned
object/temporary files are collected; unknown files and symlinks are left alone.
Native clipboard and drag offers own shared in-memory bytes, so deleting an
unused disk object cannot invalidate an active transfer.

## Saving and recovery

The import/save worker serializes all changes, including hidden imports:

1. Validate and prepare a candidate model and its history.
2. Write new immutable payloads through temporary files and sync them and their directory.
3. Write and sync a temporary manifest, then atomically replace `manifest.json`.
4. Sync the pantry directory, publish the committed snapshot, and collect unused objects.

The UI only adopts committed snapshots. Failure before manifest replacement
keeps the previous visible model and undo/redo position. Diagnostics report that
the change was not saved. If the manifest was replaced but directory sync fails,
the model adopts that commit and reports uncertain disk durability; cleanup waits
until the manifest directory can be synced. Explicit `quit` drains accepted
worker requests even without a renderer. A CLI IPC acknowledgment means queued,
not yet committed; the worker's “Added … and saved” message follows the commit.

After an interruption, the manifest describes either the previous or new complete
state. Startup validates every live payload before collecting anything. Invalid
JSON, unsupported versions, duplicate IDs, invalid paths, missing/truncated
payloads, invalid images, and oversized data fail to open without replacing the
saved pantry or deleting its objects. This recovers interrupted saves; it does
not repair arbitrary disk corruption or preserve an operation that never committed.

## Verification

Storage and history tests exercise exact-byte and
non-UTF-8 reference round trips, independent histories, byte/action limits,
redo invalidation, interrupted writes, orphan collection, corrupt/future
manifests, missing payloads, private permissions, symlinks, store locking, failed
commit rollback, hidden shutdown flushing, and animation reversal.

Run `tests/persistence_history.py` in an isolated session.

The persistence fixture drives actual Ctrl+Z/Ctrl+Shift+Z, Shift sorting,
clipboard image copy/paste, hide/show, clean quit/restart, and SIGKILL recovery.
It verifies that redo invalidation reclaims an image object while an active
clipboard copy remains readable, and that a real failed manifest replacement
leaves the selected jar usable and history intact. Recovery preserves missing
references and does not affect another pantry.

Use synthetic data in a private Sway session with XWayland disabled.
