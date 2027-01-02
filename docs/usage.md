# Usage

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

```text
pixmov <SOURCE> <DESTINATION> [OPTIONS]
```

## Common commands

```sh
# Preview without writing to the destination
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

## What a run does

1. Validate arguments, configuration, source/destination roots, log path and
   metadata provider. Reject identical or nested source/destination trees.
2. On a real run, acquire the destination lock, create the destination and
   missing parents, open `<DESTINATION>/.pixmov/index.sqlite3`, and reconcile
   the index with one recursive destination metadata scan.
3. Recursively discover source entries without following symlinks, in stable
   relative-path order; skip unsupported files and special entries.
4. Check content duplicates (size, then full BLAKE3-256) before date extraction.
   Duplicate sources are skipped and report the existing destination path.
5. Resolve the actual media format/extension when reclassification is enabled,
   read capture metadata, apply the naming template, resolve collisions, copy
   each unique file to a temporary file in its target folder, verify the staged
   bytes, preserve source mtime, and publish without clobbering an existing
   target (hard link when supported; filesystems without hard links such as
   FAT32/exFAT use an exclusive-create verified copy on Unix or a no-replace
   `MoveFileExW` move on Windows; see [limitations](limitations.md) for
   atomicity and visibility caveats).
6. Update the index immediately after publication and finish with a summary,
   including for partial failures.

## Options

### Core

| Argument | Behavior |
| --- | --- |
| `SOURCE` | Existing readable directory, recursively traversed. |
| `DESTINATION` | Destination directory. A real run creates it and missing parents even when no media is eligible; generated media folders are created as needed. |
| `-n`, `--dry-run` | Plan without destination, index or media writes. A requested log file is still written (its parent directory must already exist). |
| `--config <PATH>` | Read the named configuration file (conventional name `pixmov.conf`). Built-in defaults apply when omitted. |

### Naming and dates

| Argument | Behavior |
| --- | --- |
| `--template <PATTERN>` | Override the complete folder and filename template. Mutually exclusive with `--folder-format`/`--file-format`. |
| `--folder-format <PATTERN>` | Override only the relative folder pattern; `.` places files directly in the destination root. |
| `--file-format <PATTERN>` | Override only the filename pattern; must end in `.{ext}`. |
| `--missing-date <skip\|mtime\|mtime-utc>` | Default `mtime`: use the source file's local modification-time wall clock (matching Finder/ExifTool display) when no valid capture metadata exists. `mtime-utc` uses UTC wall time; `skip` omits such files. |

### Bursts and best-shot

| Argument | Behavior |
| --- | --- |
| `--skip-bursts` | Enable burst/similar grouping (default). Later frames are skipped and one frame is kept. |
| `--keep-bursts` | Import every burst frame instead of skipping later frames. Mutually exclusive with `--skip-bursts`. |
| `--burst-window <SECONDS>` | Capture-time window for inferred burst candidates (default `2`; finite and non-negative). |
| `--burst-threshold <DISTANCE>` | Maximum 64-bit perceptual-hash Hamming distance for inferred burst similarity, `0`–`64` (default `12`). |
| `--best-shot <off\|basic\|smart>` | Best-shot selection for burst groups. Default `basic`; `off` restores legacy quality heuristic; `smart` uses bundled local face models. |
| `--best-shot-profile <auto\|portrait\|group>` | Scoring profile (default `auto`). `group` balances average and worst primary-face quality. |

### Transfer, deduplication and cleanup

| Argument | Behavior |
| --- | --- |
| `--verify-duplicates` | Byte-compare matching digest candidates before skipping (strict mode). Default trusts a full BLAKE3-256 digest plus revalidated file signatures. |
| `--rebuild-index` | Clear cached fingerprints and rebuild from destination contents. With `--dry-run`, rebuild only in memory. |
| `--mode <copy\|move>` | Operation mode (default `copy`). `move` removes a source only after its destination copy is verified and published; skipped and failed items remain in the source. |
| `--clean-source-duplicates` | Opt-in: after revalidating a verified destination duplicate at execution time, remove the duplicate source. Burst/similar/unsupported/missing-date/error sources are never removed; dry runs report `PLAN REMOVE-DUPLICATE` without deleting. Default off. |
| `--reclassify` | Detect actual media format from content and correct the destination extension/metadata kind (default; overrides `reclassify = false`). |
| `--no-reclassify` | Require source extensions to match the detected media format (strict mode). |
| `--inplace` | Write directly into an exclusively created final target instead of staging (faster on FAT32/exFAT; the target is visible while copying and a crash may leave a partial target; existing targets are never overwritten; default off). |
| `--no-inplace` | Use staged verified publication (default; overrides `inplace = true`). Mutually exclusive with `--inplace`. |

### Output and logging

| Argument | Behavior |
| --- | --- |
| `--output <tui\|plain\|json>` | Presentation mode. Default `tui` on an interactive terminal; falls back to `plain` when stdout is not a TTY or with `--quiet`. `json` emits NDJSON on stdout. |
| `-v`, `--verbose` | Accepted for compatibility; plain item output is on by default. |
| `-q`, `--quiet` | Plain output without per-item lines; failures and summary still print. Mutually exclusive with `--verbose`. |
| `--log-file <PATH>` | Write a filtered itemized UTF-8 report to a new file. No implicit report file is created. |
| `--log-level <info\|skipped\|error\|issues>` | Override the report filter from configuration. Default `info`. Invalid values fail before any writes. |

### Help

| Argument | Behavior |
| --- | --- |
| `-h`, `--help` | Display complete usage, configuration values, naming tokens and examples without traversing or requiring ExifTool. |
| `-V`, `--version` | Display `pixmov 0.2.0` without traversing. |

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
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
