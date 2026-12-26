# Cleaning duplicate source files

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

`--clean-source-duplicates` (or `clean_source_duplicates = true`) explicitly opts into removing source files that were verified as duplicates of existing destination files. Default behavior keeps duplicate sources in place, even in move mode.

![Synthetic example comparing default duplicate skips with opt-in duplicate source cleanup](assets/pixmov-cleanup.png)

*Synthetic example: default runs skip duplicates; with `--clean-source-duplicates`, verified duplicate sources are reported for removal.*

## Safe cleanup behavior

- Duplicate sources found during planning are revalidated at execution time with
  a fresh source signature and fresh duplicate check before deletion.
  Duplicates found during execution are cleaned immediately after that check.
- The source signature is rechecked again immediately before unlink, and the
  source parent directory is synced after removal. The destination duplicate is
  never modified.
- Success is reported as `REMOVE-DUPLICATE <source> -> <existing>` (JSON
  `duplicate_removed`, TUI `REMOVE-DUP`) and increments both `duplicates` and
  `duplicates_removed`.
- Dry runs report `PLAN REMOVE-DUPLICATE <source> -> <existing>` (JSON
  `would_remove_duplicate`, TUI `PLAN REM-DUP`) and delete nothing.
- Delete or revalidation failure leaves the source in place, emits the normal
  `Duplicate` item plus `RUN ERROR [SOURCE_DELETE_FAILED]`,
  `[SOURCE_CHANGED_BEFORE_DELETE]` or `[SOURCE_SYNC_FAILED]`, and exits 1.
- Only verified duplicates are removed. Burst/similar skips,
  unsupported/missing-date/special files and failed items always remain.
- The plain summary adds `Duplicates removed: N  Would remove: M` when either
  count is nonzero; the JSON summary includes both subcounters.

## Move and cleanup together

| Mode | Unique source | Duplicate source |
| --- | --- | --- |
| `copy` | Kept | Kept unless `--clean-source-duplicates` removes a verified duplicate |
| `move` | Removed after verified copy | Kept unless `--clean-source-duplicates` removes a verified duplicate |

`--clean-source-duplicates` is independent of `--mode move`. See
[Safe transfers and locking](safe-transfers.md) for the verification,
publication and locking guarantees behind these steps.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
