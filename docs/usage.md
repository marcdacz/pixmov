# Usage

[Documentation index](README.md) · [Pixmov](../README.md)

```text
pixmov <SOURCE> <DESTINATION> [OPTIONS]
```

```sh
# Preview everything without writing to the destination
pixmov ./camera-card /Volumes/Photos/Events --dry-run --verbose

# Import and write an itemized report
pixmov ./camera-card /Volumes/Photos/Events --log-file ./import-2026-12-22.log

# Use a configuration file
pixmov ./camera-card /Volumes/Photos/Events --config ./pixmov.conf

# Override folder and filename patterns independently
pixmov ./camera-card /Volumes/Photos/Events \
  --folder-format '{YYYY}/{MM}_{MMM}' \
  --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'

# Reconstruct the destination index from existing files
pixmov ./camera-card /Volumes/Photos/Events --rebuild-index
```

What a run does:

1. Validates arguments, configuration, source directory, destination path, log
   path and metadata provider. Resolves actual roots and rejects identical or
   nested source/destination trees.
2. On a real run, acquires the destination lock, creates the destination and
   all missing parent directories, opens `<DESTINATION>/.pixmov/index.sqlite3`,
   and reconciles the index with one recursive destination metadata scan.
3. Recursively discovers source entries without following symbolic links, in
   stable relative-path order. Skips unsupported files and special entries.
4. Checks for content duplicates (size, then full BLAKE3-256) before attempting
   date extraction. Duplicate sources are skipped and reported with the existing
   destination path.
5. Reads capture metadata, applies the naming template, resolves collisions,
   and copies each unique file to a temporary file in its target folder,
   verifies the staged bytes, preserves the source modification time, and
   publishes with an atomic no-replace hard link.
6. Updates the index immediately after publication and finishes with a summary
   even for partial failures.

## Options

| Argument | Behavior |
| --- | --- |
| `SOURCE` | Existing readable directory, recursively traversed. |
| `DESTINATION` | Destination directory. A real run creates it and missing parents automatically, even when no media is eligible. Generated media folders are created as needed. |
| `-n`, `--dry-run` | Plan the import without destination, index or media writes. A requested log file is still written (its parent directory must already exist). |
| `--output <tui\|plain\|json>` | Presentation mode. Default `tui` on an interactive terminal; falls back to `plain` when stdout is not a TTY or with `--quiet`. `json` emits an NDJSON stream on stdout. |
| `-v`, `--verbose` | Accepted for compatibility; plain item output is on by default (equivalent to the default plain behavior). |
| `-q`, `--quiet` | Use plain output without per-item lines; failures and the summary still print. Mutually exclusive with `--verbose`. |
| `--log-file <PATH>` | Write a filtered itemized UTF-8 report to a new file. No implicit report file is created. |
| `--log-level <info\|skipped\|error\|issues>` | Override the report filter from configuration. Default `info`. Invalid values fail before any writes. |
| `--verify-duplicates` | Byte-compare matching digest candidates before skipping (strict mode). Default trusts a full BLAKE3-256 digest plus revalidated file signatures. |
| `--rebuild-index` | Clear cached fingerprints and rebuild them from the destination contents. With `--dry-run`, rebuild only in memory. |
| `--config <PATH>` | Read the named configuration file (conventional name `pixmov.conf`). Built-in defaults apply when omitted. |
| `--template <PATTERN>` | Override the complete folder and filename template. Mutually exclusive with `--folder-format`/`--file-format`. |
| `--folder-format <PATTERN>` | Override only the relative folder pattern. Use `.` to place files directly in the destination root. |
| `--file-format <PATTERN>` | Override only the filename pattern, which must end in `.{ext}`. |
| `--missing-date <skip\|mtime\|mtime-utc>` | Missing capture date policy. Default `mtime`: use the source file's local modification-time wall clock (matching Finder/ExifTool display) when no valid capture metadata exists. `mtime-utc` uses UTC wall time; `skip` omits such files. |
| `--skip-bursts` | Enable burst/similar grouping (default). Later frames of a burst are skipped and the best-quality frame is kept. |
| `--keep-bursts` | Import every burst frame instead of skipping later frames. Mutually exclusive with `--skip-bursts`. |
| `--burst-window <SECONDS>` | Capture-time window used to find inferred burst candidates (default `2`; must be finite and non-negative). |
| `--burst-threshold <DISTANCE>` | Maximum 64-bit perceptual-hash Hamming distance for inferred burst similarity, `0`–`64` (default `12`). |
| `--best-shot <off\|basic\|smart>` | Best-shot selection mode for burst groups. Default `basic` (technical ranking without ML). `off` restores the legacy quality heuristic; `smart` uses the bundled local face model. |
| `--best-shot-profile <auto\|portrait\|group>` | Scoring profile for best-shot selection (default `auto`). `group` balances average and worst primary-face quality. |
| `--mode <copy\|move>` | Operation mode (default `copy`). `move` removes each source file only after its destination copy is verified and published; skipped and failed items remain in the source. |
| `--clean-source-duplicates` | Opt-in: after revalidating a verified destination duplicate at execution time, remove the duplicate source file. Burst/similar/unsupported/missing-date/error sources are never removed; dry runs report `PLAN REMOVE-DUPLICATE` without deleting. Default off. |
| `-h`, `--help` | Display complete usage, configuration values, naming tokens and examples without traversing or requiring ExifTool. |
| `-V`, `--version` | Display `pixmov 0.1.0` without traversing. |

Explicit CLI values override the configuration file, which overrides built-in
defaults. Paths with spaces or Unicode work as normal quoted shell arguments.
Invalid or unknown options, configuration keys/values, date policies, template
syntax or log levels fail with exit status `2` before any media writes.

## Exit status

| Code | Meaning |
| --- | --- |
| `0` | Completed, including expected skips and empty sources. |
| `1` | Operational failure: inaccessible files, invalid/corrupt media, failed copies, incomplete inventory, index/report failures. Prior committed copies remain usable. |
| `2` | Invalid arguments or configuration, invalid/overlapping roots, unsafe log path, or missing required metadata dependency (ExifTool). |
| `130` | Interrupted by Ctrl+C. Stops before the next item, discards any uncommitted staged copy, and emits a partial summary when possible. |

---
[Documentation index](README.md) · [Pixmov](../README.md)
