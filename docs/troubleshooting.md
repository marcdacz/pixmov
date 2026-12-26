# Troubleshooting

[Documentation index](README.md) · [Pixmov](../README.md)

- **`error [METADATA_UNAVAILABLE]` / exit 2** — ExifTool is missing from `PATH`.
  Install it (`brew install exiftool`) and retry. `--help`/`--version` work
  without ExifTool.
- **`error [OVERLAPPING_ROOTS]` / exit 2** — source and destination are the
  same directory or one is nested inside the other. Choose a destination outside
  the source tree.
- **`RUN ERROR [INDEX_CORRUPT]` / exit 1** — the destination index is unreadable.
  Retry with `--rebuild-index` to back up the corrupt database and rebuild from
  existing media. Media files are never removed.
- **`RUN ERROR [INDEX_SCHEMA_UNSUPPORTED]`** — the index was written by a newer
  incompatible Pixmov; it is left untouched. Use a compatible version or
  restore a compatible index.
- **`RUN ERROR [DESTINATION_LOCKED]`** — another Pixmov writer is using the same
  destination. Wait for it to finish (or clear a stale process) and retry.
- **`LOG_PARENT_MISSING` / `LOG_EXISTS` / `LOG_INSIDE_SOURCE` /
  `LOG_RESERVED_PATH` / `LOG_MEDIA_EXTENSION`** — choose a new log file outside
  the source, not under `DESTINATION/.pixmov`, and not a media extension inside
  the destination; dry runs need the log parent directory to already exist.
- **`ERROR ... [METADATA_FAILED]` / `[INVALID_MEDIA]`** — ExifTool could not read
  the file or reported a type that disagrees with its extension. Check the file
  is intact and uses a supported container; corrupt media is reported per item
  while other files continue.
- **`ERROR ... [SOURCE_CHANGED]` / `[CANDIDATE_CHANGED]`** — a source or
  destination duplicate candidate changed while it was being read. Retry once
  the file is stable.
- **`ERROR ... [UNSAFE_TARGET_PARENT]`** — an existing folder along the generated
  target path is a symlink or non-directory. Remove or replace it; Pixmov never
  follows such parents during publication.
- **Item reported `[missing-date]`** — no valid embedded capture date exists
  and the missing-date policy is `skip` (use `--missing-date mtime` for the
  default local file-modification-time fallback, `--missing-date mtime-utc` for
  UTC, or fix metadata in the source). With the default `mtime` policy such
  files are imported with `[mtime-local]` provenance.
- **Files skipped as `[duplicate]` unexpectedly** — duplicates are based on full
  content, not names. Use `--dry-run` to see the existing path; only files with
  different bytes are copied.
- **Burst frames skipped as `[burst]`** — by default photos sharing an explicit
  burst ID, or (inferred) the same camera identity, capture timestamps within
  `burst_window_seconds` and perceptual hash distance within
  `burst_threshold`, are grouped; the best-quality frame is kept and the rest
  are skipped. Use `--keep-bursts` or `skip_bursts = false` to import every
  frame; widen/narrow grouping with `--burst-window` and `--burst-threshold`.
  Already imported destination files are never deleted.
- **Frames skipped as `[similar]`** — these were visually matched after a kept
  frame but lacked a reliable capture timestamp (for example `mtime`
  fallback), so Pixmov conservatively labels them similar rather than burst.
  Use `--keep-bursts` to import all frames.

---
[Documentation index](README.md) · [Pixmov](../README.md)
