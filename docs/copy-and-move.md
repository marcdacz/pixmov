# Copy and move modes

[Documentation index](README.md) · [Pixmov](../README.md)

`--mode copy` (the default) leaves source files untouched. `--mode move` moves
each successfully transferred source file using the same safe copy pipeline
(see [Safe transfers and locking](safe-transfers.md)):
the file is staged, digest-verified, published atomically without clobbering,
the destination directory is synced, and the source signature is rechecked
before the source file is unlinked. The source parent directory is then synced.
Move never uses rename, never deletes directories, and never removes a source
when the copy, verification, cache update, or report write fails.

Outcomes and reporting are distinct from copy:

- Real moves are reported as `MOVE <source> -> <target> [provenance]`; dry runs
  as `PLAN MOVE <source> -> <target> [provenance]`.
- JSON item statuses are `move` and `would_move`; JSON start/summary events
  include `"operation": "copy"|"move"`, and summary counters include `moved`
  and `would_move`. The TUI header shows `COPY`/`MOVE`, the first statistics
  card shows `Moved`/`Would move` in move mode, and the completion grid shows
  moved/would-move counts.
- Move mode adds `Moved: N  Would move: N` to the plain summary; copy-mode
  summary output is unchanged.
- Moved bytes count in `bytes_transferred` and would-move bytes count in
  `bytes_planned`, so byte totals and throughput remain destination-write
  totals.

Only successfully transferred files are removed from the source. Duplicates,
burst/similar skips, unsupported/missing-date/special files and failed items
always remain in the source and are logged with their normal statuses. With
best-shot enabled, only the kept/transferred frame is moved; skipped burst or
similar frames stay in the source. Empty source directories are left untouched.

Failure handling:

- **Destination copy/verification fails:** source remains untouched.
- **Source deletion fails:** verified destination copy remains, source remains,
  item is recorded as `Moved`, and `RUN ERROR [SOURCE_DELETE_FAILED]` is emitted
  (partial error, exit 1).
- **Source changes before deletion:** destination copy remains, source remains,
  `Moved` item plus `RUN ERROR [SOURCE_CHANGED_BEFORE_DELETE]`, exit 1.
- **Source parent directory sync fails after unlink:** destination remains,
  `RUN ERROR [SOURCE_SYNC_FAILED]`, exit 1.
- Dry runs never delete anything and report planned moves as `WouldMove`.

## Cleaning duplicate source files (`--clean-source-duplicates`)

By default, a source file that matches an existing destination file is logged
as `SKIP <source> [duplicate] -> <existing>` and remains in the source, even in
move mode. `--clean-source-duplicates` (or `clean_source_duplicates = true`)
explicitly opts into removing those duplicate source files.

Safe cleanup behavior:

- Duplicate source files found during planning are revalidated at execution
  time with a fresh source signature and fresh duplicate check before deletion;
  duplicates found during execution are cleaned immediately after that check.
- The source signature is rechecked again immediately before unlink, and the
  source parent directory is synced after removal. The destination duplicate is
  never modified.
- Successful cleanup is reported as `REMOVE-DUPLICATE <source> -> <existing>`
  (JSON status `duplicate_removed`, TUI `REMOVE-DUP`), and increments both
  `duplicates` and the `duplicates_removed` subcounter.
- Dry runs report `PLAN REMOVE-DUPLICATE <source> -> <existing>` (JSON
  `would_remove_duplicate`, TUI `PLAN REM-DUP`) and delete nothing.
- Delete/revalidation failure leaves the source in place, emits the normal
  `Duplicate` item, adds `RUN ERROR [SOURCE_DELETE_FAILED]`,
  `[SOURCE_CHANGED_BEFORE_DELETE]` or `[SOURCE_SYNC_FAILED]`, and exits 1.
- Only verified duplicates are removed. Burst/similar skips,
  unsupported/missing-date/special files and failed items always remain.
- The plain summary adds `Duplicates removed: N  Would remove: M` when either
  count is nonzero; JSON summary includes both subcounters.

`--clean-source-duplicates` is independent of `--mode move`: copy mode keeps
unique sources and removes only duplicate sources; move mode removes unique
sources after verified copy and duplicate sources when cleanup is confirmed.
See [Safe transfers and locking](safe-transfers.md) for the verification,
publication and locking guarantees behind these steps.

---
[Documentation index](README.md) · [Pixmov](../README.md)
