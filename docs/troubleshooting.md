# Troubleshooting

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Setup and paths

- **`error [METADATA_UNAVAILABLE]` / exit 2**: ExifTool is missing from
  `PATH`. Install it (`brew install exiftool`) and retry. `--help` and
  `--version` work without ExifTool.
- **`error [OVERLAPPING_ROOTS]` / exit 2**: source and destination are the same
  directory or one is nested inside the other. Choose a destination outside the
  source tree.
- **`LOG_PARENT_MISSING` / `LOG_EXISTS` / `LOG_INSIDE_SOURCE` /
  `LOG_RESERVED_PATH` / `LOG_MEDIA_EXTENSION`**: choose a new log file outside
  the source, not under `DESTINATION/.pixmov`, and not a media extension inside
  the destination. Dry runs need the log parent directory to already exist.

## Index and locking

- **`RUN ERROR [INDEX_CORRUPT]` / exit 1**: the destination index is unreadable.
  Retry with `--rebuild-index` to back up the corrupt database and rebuild from
  existing media. Media files are never removed.
- **`RUN ERROR [INDEX_SCHEMA_UNSUPPORTED]`**: the index was written by a newer
  incompatible Pixmov and is left untouched. Use a compatible version or
  restore a compatible index.
- **`RUN ERROR [DESTINATION_LOCKED]`**: another Pixmov writer is using the
  same destination. Wait for it to finish (or clear a stale process) and retry.

## Files and metadata

- **`ERROR ... [METADATA_FAILED]` / `[INVALID_MEDIA]`**: ExifTool could not
  read the file or reported a type that disagrees with its extension. With the
  default `reclassify = true`, supported media with wrong extensions are
  corrected automatically and AppleDouble/MacOS sidecars and obvious junk
  names (`.DS_Store`, `._*`, `Thumbs.db`, `desktop.ini`, `.localized`) are
  ignored and skipped during scanning; `--no-reclassify` restores strict
  `INVALID_MEDIA` errors.
  Empty/corrupt files still report `METADATA_FAILED`. Check the file is intact;
  corrupt media is reported per item while other files continue.
- **`ERROR ... [SOURCE_CHANGED]` / `[CANDIDATE_CHANGED]`**: a source or
  destination duplicate candidate changed while being read. Retry once the file
  is stable.
- **`ERROR ... [UNSAFE_TARGET_PARENT]`**: an existing folder along the target
  path is a symlink or non-directory. Remove or replace it; Pixmov never follows
  such parents during publication.
- **Item reported `[missing-date]`**: no valid embedded capture date exists and
  `missing_date = "skip"`. Use `--missing-date mtime` (default local
  modification time), `--missing-date mtime-utc`, or fix metadata in the source.
  With the default `mtime` policy such files import with `[mtime-local]`
  provenance.

## Skips and grouping

- **Files skipped as `[duplicate]` unexpectedly**: duplicates are based on full
  content, not names. Use `--dry-run` to see the existing path; only files with
  different bytes are copied.
- **Burst frames skipped as `[burst]`**: photos sharing an explicit burst ID,
  or (inferred) the same camera identity, timestamps within
  `burst_window_seconds` and perceptual hash distance within
  `burst_threshold`, are grouped; one frame is kept. Use `--keep-bursts` or
  `skip_bursts = false` to import every frame; tune with `--burst-window` and
  `--burst-threshold`. Already imported destination files are never deleted.
- **Frames skipped as `[similar]`**: visually matched frames that lacked a
  reliable capture timestamp (for example an `mtime` fallback), so Pixmov labels
  them similar rather than burst. Use `--keep-bursts` to import all frames.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
