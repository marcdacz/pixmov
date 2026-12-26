# Copy and move modes

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Copy (default)

`--mode copy` leaves source files untouched. Unique files are staged, verified
and published to the destination; skipped and failed items remain in the
source.

## Move (`--mode move`)

Move removes each source file only after its destination copy is fully verified
and published. It uses the same safe copy pipeline described in
[Safe transfers and locking](safe-transfers.md):

1. Stage the copy in the target directory.
2. Verify size, digest and source signature.
3. Publish atomically without clobbering and sync the destination directory.
4. Recheck the source signature.
5. Unlink the source file and sync the source parent directory.

Move never uses rename, never deletes directories, and never removes a source
when the copy, verification, cache update or report write fails.

### What stays in the source

- Duplicates, burst/similar skips, unsupported/missing-date/special files and
  failed items.
- With best-shot enabled, only the kept/transferred frame is moved; skipped
  burst or similar frames stay.
- Empty source directories are left untouched.
- Dry runs delete nothing and report planned moves as `WouldMove`.

### Reporting

| Output | Move behavior |
| --- | --- |
| Plain | Real moves: `MOVE <source> -> <target> [provenance]`; dry runs: `PLAN MOVE …`; summary adds `Moved: N  Would move: N` |
| JSON | Item statuses `move` / `would_move`; start/summary include `"operation": "copy"\|"move"`; counters include `moved` and `would_move` |
| TUI | Header shows `COPY`/`MOVE`; first statistics card shows `Moved`/`Would move`; completion grid shows moved/would-move counts |
| Bytes | Moved bytes count in `bytes_transferred`; would-move bytes in `bytes_planned` (destination-write totals) |

Copy-mode summary output is unchanged.

### Failure handling

| Failure | Result |
| --- | --- |
| Destination copy or verification fails | Source remains untouched |
| Source deletion fails | Verified destination copy remains; source remains; item is recorded as `Moved` plus `RUN ERROR [SOURCE_DELETE_FAILED]`; exit 1 |
| Source changes before deletion | Destination copy remains; source remains; `Moved` plus `RUN ERROR [SOURCE_CHANGED_BEFORE_DELETE]`; exit 1 |
| Source parent directory sync fails after unlink | Destination remains; `RUN ERROR [SOURCE_SYNC_FAILED]`; exit 1 |

For opt-in removal of duplicate sources, see [Cleaning duplicate source files](clean-source-duplicates.md).

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
