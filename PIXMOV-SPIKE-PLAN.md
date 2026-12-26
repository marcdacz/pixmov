# Pixmov — Rust media transfer spike

**PM-01 · Finalized for implementation · 2026-12-22 · Revision 1**

Build a standalone, rsync-inspired CLI that recursively imports photos and videos into an organized destination, skips content-identical duplicates, and produces a readable report. The experiment should establish a reusable Rust transfer engine suitable for a future Pixierge integration.

The first release should be copy-first, with a dry run and deterministic naming. Deliver production Rust code with at least 90% unit-test line coverage, scenario tests across success and failure paths, and user documentation via `pixmov --help` and a repository `README.md`. The owner requested finalization and an implementation-agent handoff after reviewing the requirements and decisions in this plan. This is the initial implementation scope; proceed through the tasks without waiting for routine approvals. Further Pixierge integration is a separate feature. Any material contract changes required by probe findings need separate owner approval.

## 1. Baseline and spike question

Can a standalone Rust engine reliably transfer mixed photo/video collections using embedded capture dates, including files from multiple cameras taken in the same second, without overwriting or duplicating media?

- `/Users/marcdacz/src/pixmov` is a greenfield directory with no Git history, source, task store, or project-specific rules. This file is the canonical private implementation plan, revision 1. Establish a local baseline when implementation begins and keep the plan private if publishing the project later.
- The sibling Pixierge checkout at `db069b5` has a Rust 2021 workspace and a `pixierge-core` crate. Its `catalog/scan.rs` classifies photos using a case-insensitive extension allowlist, and its current catalog excludes MOV and MP4. Reuse that classification convention and keep media processing independent of its catalog and Tauri interface.
- The standalone tool introduces a destination-local SQLite fingerprint index and optional log files. No Pixierge database, HTTP, or IPC interface is changed.
- Target the current macOS Apple Silicon environment first. Capture versions and filesystem type in validation evidence. Cross-platform packaging and other filesystems can follow.

### Technical evidence and prerequisite

The current shell has Python 3.9.6 and macOS 27.3.1 arm64. `cargo`, `rustc`, `exiftool`, and `ffprobe` were absent from PATH. A synthetic Python probe under the temporary directory successfully published a staged file using a hard link, removed the staged name, and confirmed that a second hard link to the same target was refused while the existing bytes remained intact. This establishes local filesystem behavior for that directory only. Repeat the operation on the actual test destination filesystem.

ExifTool is the recommended first metadata provider because its tag definitions cover image and QuickTime-family capture timestamps. Its documented QuickTime handling acknowledges that some cameras encode local wall time in timestamp fields normally interpreted as UTC. [QuickTime tag reference](https://exiftool.org/TagNames/QuickTime.html), [EXIF tag reference](https://exiftool.org/TagNames/EXIF.html).

The Rust implementation agent must begin with PM-01A: make the Rust environment and ExifTool available, then run the bounded real-media probe below. No metadata extraction or supported-format behavior has been measured yet. The format and timestamp contract below is the finalized target, subject to confirmation by that prerequisite. If dependencies cannot be installed in the permitted environment, report the blocker and probe results available. The owner can then approve an alternative provider or narrowed format contract.

## 2. User experience

```sh
pixmov ./camera-card /Volumes/Photos/Events --dry-run --verbose
pixmov ./camera-card /Volumes/Photos/Events --log-file ./import-2026-12-22.log
pixmov ./camera-card /Volumes/Photos/Events --config ./pixmov.conf
pixmov ./camera-card /Volumes/Photos/Events --folder-format '{YYYY}/{MM}_{MMM}' --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'
```

1. Validate arguments, configuration, readable source directory, destination path and log path. Resolve actual roots and reject identical or nested roots in either direction.
2. Create the destination and missing parent directories automatically on a real run. Open the destination-local SQLite index and refresh it with one recursive destination metadata scan. Recursively discover source media, skipping symbolic links and other special entries. Process source files in stable relative-path order; create generated media subdirectories as needed.
3. Detect duplicate content anywhere in the existing destination and among accepted files in this run. Skip matching files before attempting date extraction.
4. Read capture metadata for unique media. Apply the configured date path and collision policy.
5. Copy each selected file to a temporary file in its target directory, verify it, and publish it under the planned name. Keep the original media and bytes intact.
6. Print a final summary even for partial failure. If requested, write a UTF-8 report containing the selected file outcomes and a complete summary.

The dry run evaluates the same inventory, duplicate decisions, timestamps and collision rules without making destination directories, persisting index changes, or transferring files. Its report is a forecast based on the observed destination state.

## 3. CLI contract

```text
pixmov <SOURCE> <DESTINATION> [OPTIONS]
```

| Argument | Behavior |
| --- | --- |
| `SOURCE` | Existing readable directory, recursively traversed. |
| `DESTINATION` | Destination directory. A real run creates it and all missing parent directories automatically if absent, including when no media is eligible. Generated media subdirectories are created as needed. |
| `-n`, `--dry-run` | Plan imports without destination writes. Explicit log output remains available. |
| `-v`, `--verbose` | Print one line per item and summary. Otherwise print failures and summary. |
| `--log-file <PATH>` | Write a filtered itemized text report and summary to a new file. No implicit report file. |
| `--log-level <info\|skipped\|error\|issues>` | Override the configured report outcome filter. Default `info`. See section 7. |
| `--verify-duplicates` | Byte-compare matching digest candidates before skipping. Default uses a full matching BLAKE3-256 digest, with filesystem signature validation. |
| `--rebuild-index` | Discard cached fingerprints and rebuild from the destination contents. With `--dry-run`, rebuild only in memory. |
| `--config <PATH>` | Read the named configuration file (conventional name `pixmov.conf`). Built-in defaults apply without it. |
| `--template <PATTERN>` | Override the complete folder and filename template. |
| `--folder-format <PATTERN>` | Override only the relative folder pattern. Use `.` to place files directly in the destination. |
| `--file-format <PATTERN>` | Override only the filename pattern, including `.{ext}`. |
| `--missing-date <skip\|mtime>` | Override missing date policy. |
| `-h`, `--help` | Display complete usage, options, configuration values, naming tokens, and examples without traversing. |
| `-V`, `--version` | Display version without traversing. |

Source and destination paths with spaces must work as normal shell-quoted arguments. Explicit CLI values override the configuration file, which overrides defaults. `--folder-format` and `--file-format` can be used individually or together. They are mutually exclusive with `--template`, which specifies the entire path. A conflicting invocation returns exit 2 before media writes. Invalid or unknown options, configuration keys, date policy, template syntax, and log level fail before media writes. A log path must lie outside the source and point to a previously nonexistent file. After validating paths, a real run creates missing log parent directories as needed; a dry-run log requires an existing parent so it creates no directories. Reject a log inside the destination with a supported media extension or anywhere under the reserved `.pixmov` state directory. Open the log before processing any media. A failure to write a requested log stops processing and returns an error.

| Exit status | Meaning |
| --- | --- |
| `0` | Completed, including expected skips and empty sources. |
| `1` | Operational failure, including inaccessible files, corrupt media, failed copies, incomplete inventory or report write failure. Prior committed copies remain usable. |
| `2` | Invalid arguments or configuration, invalid roots, or missing required metadata dependency. |
| `130` | Interrupted by Ctrl+C. Stop before the next item, discard any uncommitted staged copy and emit a partial summary where possible. |

Representative successful request and response appear in section 8. Representative setup failure:

```sh
pixmov ./card ./card/archive
```

```text
error [OVERLAPPING_ROOTS] Source and destination directories overlap.
Choose a destination outside the source tree.
```

Exit `2`. No media or log created. Runtime per-file errors are itemized and produce exit `1`, with other independent files continuing when safe. If destination inventory cannot be completed, abort before transferring anything because reliable global deduplication is unavailable. Errors in source inventory may be reported and reachable files processed.

CLI version 0.1 should implement the documented options only. Source deletion, synchronization/deletion of destination files, and automatic parallelism are outside this spike.

## 4. Metadata, naming and configuration

### Supported formats

The proposed media allowlist is intentionally bounded for the first spike and matched on the final extension, case-insensitively.

- Photos: `jpg`, `jpeg`, `png`, `heic`, `heif`, `tif`, `tiff`, `dng`, `gif`.
- Videos: `mov`, `mp4`, `m4v`, `avi`, `3gp`, `3g2`, `mpg`, `mpeg`, `wmv`,
  `flv`, `mkv` (AVI `RIFF:DateCreated` → `riff-datecreated`, WMV
  `ASF:CreationDate` → `asf-creationdate`, MKV `Info:DateTimeOriginal` →
  `matroska-datetimeoriginal`; 3GP/3G2 use QuickTime `CreateDate`; MPEG/FLV/GIF
  without embedded dates use `missing_date` policy).

The probe must cover each proposed extension. Additional camera RAW formats, MKV, AVI, GIF, WebP and other formats can be added after measured provider compatibility. XMP sidecars and other non-media files are counted as unsupported. Live Photo pairs are treated as individual photo and video files. A file selected by extension that the provider explicitly identifies as invalid is a media error.

### Capture time

Recommended precedence, subject to exact group/tag confirmation in PM-01A:

| Media | First | Second | Third |
| --- | --- | --- | --- |
| Photo | EXIF `DateTimeOriginal` with offset if present | XMP `DateTimeOriginal` | EXIF `CreateDate` |
| Video | QuickTime `Keys:CreationDate` | QuickTime `UserData:DateTimeOriginal` or equivalent capture-date field confirmed by probe | Movie header `QuickTime:CreateDate` |

Use a typed date result carrying a valid calendar date/time, optional offset, and provenance. If timestamps include an explicit offset, preserve the recorded local date/time when naming. If timestamps are unzoned, preserve the provided wall time. For unzoned QuickTime creation fields mark provenance `quicktime-unzoned` and do not convert using the host timezone. This is a deliberate first-pass policy because the capture timezone may be unknown. Exclude missing, zero, invalid and known placeholder dates, and fall through to the next valid field. Do not use a current timestamp. Fractions of seconds are truncated by the default template.

When all capture fields are absent or invalid, default to a `missing-date` skip. With `mtime`, use the source filesystem modification timestamp represented in UTC; report `mtime-utc` as provenance. Explicit provider errors, inaccessible files and malformed provider output remain operational errors. Read the provider with argument arrays and JSON output, using absolute file paths, avoiding a shell and extracting only relevant tags. Record metadata provenance in the report.

### Example configuration

```toml
# pixmov.conf
template = "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}"
missing_date = "skip"
log_level = "info"
```

The configuration uses a simple TOML-compatible `key = "value"` syntax, with `#` comments. The conventional filename is `pixmov.conf`, and `--config` accepts any valid file path regardless of extension. The default template syntax borrows DIM's calendar naming style while braces identify the tokens unambiguously. The path is always relative to destination. Literal spaces and separators are preserved.

| Token | Value for a September 9, 2012 capture |
| --- | --- |
| `{YYYY}` | `2012` |
| `{MM}` | `09` (month) |
| `{MMM}` | `Sep` (fixed English abbreviations) |
| `{DD}` | `09` |
| `{HH}` | `07` (24-hour) |
| `{mm}` | `36` (minute) |
| `{ss}` | `11` |
| `{ext}` | Lowercase original extension, e.g. `jpg` |

The default yields `/Events/2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg`. A simple custom example is `{YYYY}/{YYYY}-{MM}-{DD}/{HH}{mm}{ss}.{ext}`.

The configured or default template is split at its final `/` into a folder pattern and a filename pattern (a template without `/` uses the destination root). Each of `--folder-format` and `--file-format` independently replaces its corresponding pattern. Folder patterns may contain `/` separators, but filename patterns must be a single filename without separators. The special folder-format value `.` means the destination root and is normalized before validation.

```sh
pixmov ./camera-card /Volumes/Photos/Events \
  --folder-format '{YYYY}/{MM}_{MMM}' \
  --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'
```

This example yields `/Volumes/Photos/Events/2012/09_Sep/2012-09-09 07.36.11.jpg`. Both overrides can also be used with `--config`; the unspecified component remains from the file or defaults.

Require the final filename to end in `.{ext}`; no format conversion occurs. Reject absolute paths, empty or dot segments, traversal, unknown tokens, unbalanced braces, and platform-invalid filename characters. Validate both the config and rendered path, including destination containment. Reject symlinks in destination ancestors and block unsafe target parents. Reject any rendered path under the reserved `.pixmov` directory, taking actual filesystem case equivalence into account. If a generated target exceeds filesystem limits, report that item as an error.

## 5. Duplicate and collision policy

A duplicate is a regular supported media file with identical content, regardless of source name, metadata-derived name, or relative location. For the 800 GB library, the recommended default is equal byte length and full 256-bit BLAKE3 digest, with current filesystem identity and timestamps checked before accepting a cached match. This changes the earlier proposed always-compare behavior: cryptographic hash equality has a negligible collision risk, and `--verify-duplicates` additionally requires a streaming byte-for-byte comparison. The finalized spike uses this default, with strict comparison available when requested. Copies with modified embedded metadata or separately encoded content normally have different digests. Perceptual similarity is out of scope. [BLAKE3 official implementation](https://github.com/BLAKE3-team/BLAKE3/).

- Store destination file signatures and BLAKE3 digests in SQLite at `<DESTINATION>/.pixmov/index.sqlite3`. Exclude the reserved `.pixmov` directory from media discovery. The index is derived from files on disk and can always be rebuilt.
- Reconcile once per invocation with a recursive directory and filesystem-stat scan. Insert previously unseen paths, invalidate digests when identity, size, modification time, or change time differs, and remove stale paths only after a complete scan. Unchanged entries reuse their digest without opening media files. Refreshing the index does not run ExifTool over the existing library.
- For each source, first probe for the existence of same-size rows with an indexed `LIMIT 1` lookup. If there are none, skip duplicate hashing until the file is copied. Otherwise stream the source BLAKE3 digest once and look up `(size_bytes, blake3)`. Check cached matching candidates first; if a valid match exists, skip immediately without reading their contents in default mode. In strict mode, compare the bytes of matching candidates until one matches or all are exhausted.
- On a digest miss, stream only previously uncached destination candidates of that size, recording each digest as it is computed. Stop at the first valid matching candidate; otherwise copy the source. Never hash candidates whose known digest differs. File-hashing operations use bounded sequential reads and prepared SQL statements. Cache new digests with batched transactions within the processing loop rather than committing once per hash when many uncached candidates are encountered.
- Hash new media while streaming the copy, so files without any same-size records need only one source payload read. For files hashed during preflight, compare the digest from the copy against the preflight digest and source signature to detect changes. Independently confirm the staged file's digest before publication. This requires reading the newly written destination file, but never unrelated existing archive media. Keep metadata extraction after deduplication, and measure its cost separately.
- Index newly published files immediately with their verified digest and final filesystem signature. Dry runs use a transactionally consistent read-only snapshot of cached rows copied into an in-memory index, including virtual entries referencing planned source files. The cache is never created or modified by dry runs.
- If a duplicate is found, report its existing destination path. Existing copies elsewhere in the directory tree remain in place. A duplicate without capture metadata still skips as duplicate.
- When a desired filename is occupied by different content or any existing directory entry, choose `__2`, `__3` and so on immediately before the extension, using the smallest available number. Same-second media therefore remains separate. Use actual filesystem collision behavior as authoritative, including case-insensitive names on macOS.
- A dry run reserves proposed filenames and accounts for actual destination filesystem case behavior; validate the behavior on the supported target. If a path becomes occupied while publishing, never replace it. Retry with a new suffix after checking whether the newly occupied file is itself a duplicate. Concurrent external changes may cause plans to change between runs.

### SQLite schema and lifecycle

Use one database per destination directory, with a single `media_files` table and SQLite `user_version = 1`. Paths are relative to the destination, so moving or renaming the whole library can be reconciled on the next run. There is no dependency on source device identity or absolute source paths.

| Column | SQLite type | Null/default and constraints | Purpose |
| --- | --- | --- | --- |
| `relative_path` | BLOB | NOT NULL, PRIMARY KEY | Lossless native relative path bytes on the initial macOS target. |
| `size_bytes` | INTEGER | NOT NULL, CHECK >= 0 | File size and first-stage duplicate filter. |
| `device_id` | TEXT | NOT NULL | Canonical decimal representation of filesystem device ID. |
| `file_id` | TEXT | NOT NULL | Canonical decimal representation of inode/file ID. |
| `mtime_sec` | INTEGER | NOT NULL | Modification time seconds. |
| `mtime_nsec` | INTEGER | NOT NULL, CHECK 0..999999999 | Modification time precision. |
| `ctime_sec` | INTEGER | NOT NULL | Filesystem status-change time seconds. |
| `ctime_nsec` | INTEGER | NOT NULL, CHECK 0..999999999 | Status-change time precision. |
| `blake3` | BLOB | NULL until calculated; CHECK length = 32 when present | Binary digest of file content. |

Create a non-unique composite index `media_files_size_hash` on `(size_bytes, blake3)`. Its left prefix serves size-only lookups and its full key serves exact digest candidates. Multiple rows may share a digest since the destination may already contain duplicates. There are no foreign keys, relationships, or cascading deletes. No prior schema or data exists; the initial migration creates the table and index atomically. Future schema versions require a defined migration or rebuild path. Refuse unknown newer schemas instead of modifying them.

Representative lookup statements (bind binary digests and native path parameters):

```sql
SELECT relative_path FROM media_files
WHERE size_bytes = ? AND blake3 = ?;

SELECT relative_path FROM media_files
WHERE size_bytes = ? AND blake3 IS NULL;
```

Use prepared statements and batched transactions for the inventory. A temporary seen-path primary-key table lets the refresh remove disappeared paths in one operation. Only new or changed signatures update persistent rows. Roll back an incomplete destination scan and abort before transfer. Successful file publication is followed by its own committed index upsert. A crash between publication and the SQLite commit is recoverable by the next inventory; a failed cache commit after publication counts the published media as transferred, increments `run_errors`, and stops the run. Never report a duplicate solely from an unreconciled database row: revalidate the current candidate signature and source signature before skipping. In `--verify-duplicates` mode, also compare both files byte-for-byte and revalidate their signatures after reading. If a candidate has changed since inventory, invalidate and recompute that candidate before accepting it; on an uncertain match, fail the affected item rather than silently skipping.

Store the advisory lock and SQLite artifacts under `.pixmov`, creating the directory as necessary for a real run. Reject unsafe symlinks and unexpected reserved-state entries. Use local SQLite rollback-journal mode for the first spike. All metadata and hashes are local to the user's destination. Test that opening a clean database read-only leaves its files and directory contents unchanged; a dry run that cannot read a consistent cache (including a pending journal) builds a temporary in-memory index from the filesystem. It must never create SQLite sidecars in the destination.

`--rebuild-index` clears cached rows in a transaction and refreshes them from disk; no media is removed. For a corrupt recognized SQLite database, preserve it under a unique `.pixmov` backup name and create a replacement only when explicitly invoking a real `--rebuild-index`. Otherwise fail with an actionable error and the recovery command. Unknown schema versions require an explicit compatible migration or owner-approved recovery. A representative error is:

```text
error [INDEX_CORRUPT] Could not read destination fingerprint index.
Retry with --rebuild-index to reconstruct it from existing media.
```

Exit `1`; previously published media remains intact. Example recovery: `pixmov ./card ./Events --rebuild-index`.

### Worked scenario — cached library refresh

A destination has 10,000 media files whose content digests were previously cached. One source matches an existing digest, and another source has the same size but a different digest. One metadata-only walk verifies 10,000 destination signatures; both lookups use the composite index. In default mode, the source is hashed and the matching candidate is checked by filesystem signature without reopening its payload. In strict verification mode, both files are also byte-compared. The distinct source is copied and its digest inserted, resulting in 10,001 indexed paths. No unchanged destination digest is recomputed. If a user externally replaces an existing file, deletes another, and adds a new file, the next run invalidates the replaced file's fingerprint, removes the deleted path, and inserts the added path with a NULL digest until needed. If the run fails mid-inventory, the index remains at the previous committed state and no media is transferred.

A filesystem metadata walk per invocation is intentional for correctness when users organize archives outside Pixmov. On a warm default run, destination content reads are limited to uncached relevant candidates and verification of newly published copies. Optional strict duplicate verification adds byte comparisons for matched candidates. Indexed lookup avoids a full destination scan for every source file. Continuous watchers or trusting the cached contents without reconciliation are future optimizations requiring a different consistency contract.

### Performance plan for the 800 GB archive

Size is a fast rejection filter. A 3.7 MB photo cannot be a duplicate of a 3.8 MB photo. The size index first answers whether a candidate exists; the digest index then resolves matching content without enumerating other photos. Only if a destination candidate's digest is absent does Pixmov read that candidate. Source files normally need a full digest to identify whether they match; caching their fingerprints across runs is a separate optimization if the same very large source is repeatedly imported. The initial spike avoids persisting source identities because removable media can be replaced or remounted.

Example read budget (illustrative, assuming an 800 GB existing archive and a 20 GB source):

| Operation | Existing archive media payload reads |
| --- | --- |
| First run, no same-size candidates | 0 GB for deduplication, after filesystem inventory |
| First run with an unindexed archive and many same-size candidates | Only those candidate files; up to 800 GB in the worst case |
| Subsequent run with every relevant candidate digest valid | 0 GB for default duplicate lookup |
| Subsequent strict verification | Only the matched duplicate content, in addition to any cache misses |
| New or modified destination files | Hash only relevant uncached entries when needed |

A full pass over 800 GB at an assumed sustained 100 MB/s takes about 2 hours 13 minutes, excluding metadata, copies, verification and seek overhead. Avoiding repeated full passes is the principal optimization. A real import must still write unique source data and verify the newly copied bytes. Each invocation also incurs one filesystem directory/stat pass, with cost governed by file count and storage latency. The 800 GB capacity alone cannot determine elapsed time.

Local planning probe (synthetic, no media reads): Python 3.9.6 with SQLite 3.54.0, in-memory database with 100,000 rows and synthetic 32-byte digests. Both the size-plus-digest lookup and size-plus-NULL lookup used `media_files_size_hash` according to `EXPLAIN QUERY PLAN`. Inserting 100,000 rows took 0.140 seconds and 10,000 indexed lookups took 0.009 seconds as observed by the script. This does not establish the performance of Rust, an on-disk database, actual filesystem metadata traversal, or an 800 GB archive. The implementation must benchmark the real paths and retain full evidence.

Start with one sequential filesystem walker and copy/hash loop, using SQLite prepared queries and bulk refresh transactions. Parallelism and random-read partial fingerprints can make spinning disks slower. If measurements show many same-size, unhashed candidates dominate cold performance, investigate a persistent sampled fingerprint (beginning/middle/end) as an additional rejection filter; only a full file digest may establish a normal duplicate. Evaluate bounded parallel hashing on SSD/NVMe only if measured I/O and CPU utilization support it. Avoid a new schema or concurrency feature until the baseline shows where the time goes.

## 6. Transfer engine and filesystem behavior

Recommended implementation structure:

```text
Cargo.toml
Cargo.lock
crates/
  pixmov-core/
    src/{lib,scan,metadata,template,index,duplicate,transfer,report}.rs
  pixmov-cli/
    src/main.rs
tests/ or crate integration tests/
```

Use a Rust library with a thin CLI binary named `pixmov`. Suggested crates to evaluate and pin in `Cargo.lock` are `clap`, `serde`, `toml`, `walkdir`, `chrono`, `blake3`, `rusqlite` with bundled SQLite (as in Pixierge), `tempfile`, `thiserror`, an advisory locking crate, and a Ctrl+C handler. The metadata adapter is initially an ExifTool subprocess. The first capability probe determines its actual supported version, output shape, date semantics, and representative invocation. No dependency is currently installed or selected at a verified version.

The core should represent import options, a run summary, and per-item results as ordinary Rust types. A metadata-reader boundary permits a fixture provider for tests and replacement by an in-process adapter in the future. Keep paths as filesystem-native Rust path types, with a reversible escaped representation where possible in text logs; do not require UTF-8 source filenames solely for traversal. Keep the core independent of stdout, shell parsing, Tauri and Pixierge storage. The internal Rust interfaces are implementation details within this contract.

Use a single sequential transfer loop for the spike. One active writing pixmov invocation per destination root is supported; acquire a filesystem-backed advisory lock before inventory, release on process termination. A dry run reads without acquiring a write lock. Document and test the lock location and behavior. Between-run external changes are supported through reconciliation. Concurrent external changes during a run and concurrent ancestor/descendant destination runs are outside the supported consistency model; publication remains no-clobber. No long-running service is required.

For each unique file, inspect source identity, length and modification time before and after reading, including metadata extraction. Detect a changed source or changed destination duplicate candidate, discard stale decisions and fail or re-evaluate safely. Create parent directories as needed; copy in a bounded streaming buffer to a uniquely named temporary file on the destination filesystem. Verify bytes/length using streaming content digest, preserve source modification time on the copy, flush and sync the staging file, then publish with an atomic no-replace operation. The local probe supports same-directory hard-link publication followed by staged-name removal; if a filesystem refuses the operation, fail safely and report the unsupported operation. Sync destination directory where supported. On handled failures and cancellation remove the staging file. A forced kill may leave a clearly identifiable non-media temporary artifact; subsequent runs must never treat it as completed media or delete ambiguous files. A retry after successful publication should find the existing exact duplicate and skip it.

Preserve original media bytes and embedded metadata. File permissions, birthtime, ACLs, xattrs, hard-link topology, and empty directory mirroring are outside the spike contract. No transcoding or metadata rewriting. Sources are assumed quiescent and destination paths under user control; hostile concurrent directory swaps are outside the spike threat model. Unreadable or unsafe paths must produce actionable errors without overwriting files.

## 7. Reporting contract

Progress and summary follow rsync's idea of an itemized run with transferred and skipped counts. A user-requested report includes run mode, selected log level, start/end time, source and destination, permitted file outcomes with relative paths and reasons, date provenance on logged imported items, and complete terminal counters. Escape line breaks and control characters in paths. Do not log arbitrary metadata or file contents. The user may choose to store the report for later troubleshooting.

Configure the itemized report filter with `log_level` in `pixmov.conf` or `--log-level` on the CLI. The CLI overrides the file. The level controls the optional report file only; `--verbose` independently controls terminal output, and errors are still printed to the terminal regardless of report level.

| Log level | Successful transfers / dry-run plans | Skipped files | File errors / run errors |
| --- | --- | --- | --- |
| `info` (default) | Yes | Yes | Yes |
| `skipped` | No | Yes | No |
| `error` | No | No | Yes |
| `issues` | No | Yes | Yes |

Skipped files include duplicates, unsupported formats, missing capture dates and special entries. Run-level errors include incomplete inventory, index failures, and other operational failures. The report header, complete run summary and index diagnostic counters are always written when a report is requested, even if zero item records match the filter. The filter affects which records are written, with no change to transfer decisions, counter accounting or exit status. Stream selected item records as outcomes occur; avoid collecting them all in memory. A single invalid `log_level` value is a setup error (exit 2), irrespective of whether `--log-file` is present.

```sh
pixmov ./camera-card /Volumes/Photos/Events --log-file ./all.log --log-level info
pixmov ./camera-card /Volumes/Photos/Events --log-file ./skipped.log --log-level skipped
pixmov ./camera-card /Volumes/Photos/Events --log-file ./errors.log --log-level error
pixmov ./camera-card /Volumes/Photos/Events --log-file ./issues.log --log-level issues
```

The report remains opt-in via `--log-file`; selecting a level in config alone does not create a report. For the seven-entry successful scenario in section 8, `info` writes seven item lines, `skipped` and `issues` each write four, and `error` writes zero. The failure variant writes seven, four, five and one respectively for `info`, `skipped`, `issues` and `error`. All levels preserve the complete summary for each run.

| Counter | Meaning |
| --- | --- |
| `scanned` | Completed classifications of source non-directory entries, including skips and per-entry errors. |
| `transferred` | New files fully published (real run only). |
| `would_transfer` | New files scheduled (dry run only). |
| `duplicates` | Supported files skipped for verified matching content. |
| `unsupported` | Regular files with unlisted extensions. |
| `missing_date` | Unique media skipped because no valid date was available. |
| `special` | Symlinks and non-regular entries skipped. |
| `failed` | Individual source entries whose processing failed. |
| `run_errors` | Failures with no individual source entry, e.g. traversal of a directory or report writing. |
| `bytes_transferred` | Payload bytes of files fully published this run. |
| `bytes_planned` | Payload bytes of files scheduled by a dry run. |

`scanned = transferred + would_transfer + duplicates + unsupported + missing_date + special + failed`. `run_errors` is separate. Print duration and terminal state (completed, partial-error, interrupted). In verbose output and the optional report, include index diagnostics separately: destination media paths inspected, cached digests reused during refresh, destination digests newly computed (excluding copies and byte comparisons), source payload bytes read for preflight hashing, existing destination bytes read for duplicate hashing or strict comparison, and new copy verification bytes. Include index refresh, duplicate detection, metadata extraction, and transfer elapsed durations. Setup errors produce a concise diagnostic without a run summary. A handled interruption counts no unclassified items; already published files remain in the summary. A hard kill may prevent final output; a missing terminal report record indicates an incomplete log. Logs are create-only and do not overwrite prior reports.

## 8. Worked scenario — camera card import

Greenfield baseline has no executable and no existing processing behavior. Proposed example uses synthetic fixture data; sizes below are illustrative and are not measured.

Source (`card/`):

| Relative source path | Capture metadata | Bytes | Content identity |
| --- | --- | ---: | --- |
| `a/IMG_0001.JPG` | 2012-09-09 07:36:11 | 3000 | A |
| `b/IMG_0001-copy.jpg` | same | 3000 | A |
| `b/IMG_0002.jpg` | 2012-09-09 07:36:11 | 4000 | B |
| `b/old.mp4` | absent | 8000 | C |
| `b/clip.MOV` | 2012-09-09 07:36:11 +08:00 | 10000 | D |
| `notes.txt` | n/a | 20 | E |
| `unknown.png` | absent | 1200 | F |

Destination already contains `Events/misc/archived.mp4` with content C. Default naming and missing-date policy are configured.

```sh
pixmov ./card ./Events --verbose --log-file ./run.log
```

With the default `info` level, each result is expected to appear in source order. Example report body (start/end timestamps, root paths and elapsed duration are also emitted):

```text
COPY a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]
SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
COPY b/IMG_0002.jpg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg [exif-original]
COPY b/clip.MOV -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov [quicktime-keys]
SKIP b/old.mp4 [duplicate] -> misc/archived.mp4
SKIP notes.txt [unsupported]
SKIP unknown.png [missing-date]

Status: completed
Scanned: 7  Transferred: 3  Would transfer: 0
Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0
Failed: 0  Run errors: 0
Bytes transferred: 17000  Bytes planned: 0
```

Exit `0`. Three new media files appear, and every existing source/destination file retains its original bytes. Running exactly the same transfer again with a new log path produces five duplicates, one unsupported, one missing-date, zero transfers and exit `0`. Running dry-run against the original destination yields three would-transfer and 17,000 planned bytes, with identical duplicate and skip decisions and no new destination items.

For the failure variant, inject an I/O failure before publishing `b/IMG_0002.jpg`. Expected terminal counts are two transfers (13,000 bytes), two duplicates, one unsupported, one missing-date, one failed, zero run errors and status partial-error. Exit `1`. No partial B image is visible. A retry with a new log path after resolving the issue imports B once; the other known contents skip as duplicates. On Ctrl+C the completed prefix is reported, with status interrupted and exit `130`.

## 9. Implementation tasks and acceptance criteria

PM-01A is **ready**; the remaining tasks are blocked by their listed prerequisites and become ready as those prerequisites are satisfied. Update the task sections, table, and diagram together during implementation. No implementation revision, branch, tests or recording exists yet. Screenshots are unnecessary for the CLI; use terminal transcripts and automated tests. Recording is not required; terminal transcripts and repeatable tests are the agreed evidence. Keep test logs private and use synthetic fixtures.

| Task | Outcome | Prerequisites | Status |
| --- | --- | --- | --- |
| PM-01A | [Real-runtime feasibility and baseline](#pm-01a--real-runtime-feasibility) | Finalized PM-01 rev 1 | Done (revision `d08b635`) |
| PM-01B | [CLI, traversal and core scaffolding](#pm-01b--cli-traversal-and-core-scaffolding) | PM-01A | Done (revision `d08b635`) |
| PM-01C | [Date extraction and naming](#pm-01c--date-extraction-and-naming) | PM-01A, PM-01B | Done (revision `d08b635`) |
| PM-01D | [Exact duplicate detection and publication](#pm-01d--duplicate-detection-and-publication) | PM-01B, PM-01C | Done (revision `d08b635`) |
| PM-01E | [Reports and end-to-end validation](#pm-01e--reports-and-end-to-end-validation) | PM-01D | Done (revision `d08b635`) |

```mermaid
flowchart LR
    A[PM-01A · Runtime probe · Done] --> B[PM-01B · Scan and CLI · Done]
    A --> C[PM-01C · Capture time and naming · Done]
    B --> C
    B --> D[PM-01D · Deduplicate and publish · Done]
    C --> D
    D --> E[PM-01E · Report and validate · Done]
```

Legend — solid arrows are blocking prerequisites. The table links to each authoritative task section. This diagram covers the standalone import feature only.

### PM-01A — Real-runtime feasibility

**Status:** Done at implementation revision `d08b635`. Evidence: `evidence/pm-01a/` (versions, ExifTool matrix, timezone checks, immutability, filesystem probe, FINDINGS.md), `probe/fixtures/`, and the validated unit-only coverage gate in `evidence/pm-01e/coverage-gate.txt`.

Set up a local Rust workspace compatible with Pixierge's Rust 2021 edition. Record the version and available components. Install or locate ExifTool in the implementation environment and establish a reproducible real-format fixture matrix. Generate synthetic JPEG, PNG, HEIC/HEIF, TIFF and DNG candidates using appropriate tools or clearly licensed test fixtures; generate short real MOV/MP4/M4V videos with controllable metadata. Use verified containers, not renamed extensions. Run ExifTool against each with embedded capture time, absent date, one malformed value and representative offset/timezone cases. Verify actual tags and JSON; separately check JPEG vs JPEG alias and TIFF extension aliases. Confirm source files remain byte-identical after reads.

- A1 — Record parser versions, commands, tags, date provenance, exact extracted values and limits for every proposed extension. Test an explicit offset and unzoned QuickTime fixture under two host timezone settings. If any contract changes are required, obtain owner approval before implementing the changed behavior.
- A2 — Verify staging/publish no-clobber and case-sensitivity behavior on the actual target filesystem, including existing target and cancelled stage cleanup. Document the supported filesystem and observed behavior.
- A3 — Initialize the workspace, record source baseline and dependency decisions, and retain the probe output. Provision the coverage tooling (`cargo-llvm-cov` and matching LLVM tools), record its version, and validate the unit-only coverage invocation. Keep throwaway experiments out of shipping files. Use a local branch/worktree as applicable under project rules; commit/push decisions remain separate.

Demo: terminal output showing each tag and computed path for one real photo and one real video, along with provider version and filesystem publication probe. No production transfer claimed at this checkpoint.

### PM-01B — CLI, traversal and core scaffolding

**Status:** Done at implementation revision `d08b635`. Evidence: `config.rs`, `scan.rs`, `engine.rs`, `main.rs` unit tests; `tests/cli_contract.rs`; `evidence/pm-01e/gates.txt` and `smoke-transcript.txt`.

Implement the command and config validation from section 3. Centralize the extension classification and recursive discovery without following symlinks. Build the reusable engine skeleton.

- B1 — `pixmov --help` and `-h` document all listed CLI options, defaults, format placeholders, accepted configuration values and practical command examples, and `--version` returns the package version. All three must work without inspecting folders, creating state, or requiring ExifTool. Invalid flags/config return exit 2.
- B2 — Recursive traversal of a fixture with nested folders, uppercase extensions, unsupported files and a symlink loop returns expected classifications without escaping the source.
- B3 — Same root, ancestor/descendant roots, invalid destination and bad log path fail without media writes. A valid real run creates a missing destination and its missing parent directories, even with an empty source; generated dated folders and explicitly requested log parent directories are created as needed. A dry run creates none of these folders; a requested report may be written in a pre-existing safe directory. Reject a missing source with exit 2.
- B4 — CLI options override explicit configuration values, and defaults apply otherwise. Test folder-only, filename-only, both overrides, and rejection of either combined with `--template`. Config and filename handling support spaces and Unicode.

Demo: command help, one invalid root, and nested dry traversal with fixture file count; automated CLI and unit tests.

### PM-01C — Date extraction and naming

**Status:** Done at implementation revision `d08b635`. Evidence: `metadata.rs` and `template.rs` unit tests; `tests/real_formats.rs`; `tests/real_timezone.rs`; `probe/fixtures/`.

Implement the verified metadata adapter and capture-date selection rules in section 4. Implement strict template parsing and safe path generation.

- C1 — The runtime probe's date fixtures produce exact expected filenames, offset behavior, and provenance for photos and videos. Unzoned inputs produce identical paths under different host timezones.
- C2 — Missing metadata uses the configured skip or UTC mtime policy. An explicit metadata parse/read failure is an item error.
- C3 — Default, combined custom, and independent folder/filename patterns produce exact valid paths, including `--folder-format .`. Reject filename separators, invalid templates and escape attempts before creating directories.

Demo: one date-bearing JPEG, video with offset, and missing-date photo run with both policies. Automated unit tests plus real adapter integration tests.

### PM-01D — Duplicate detection and publication

**Status:** Done at implementation revision `d08b635`. Evidence: `index.rs`, `duplicate.rs`, `transfer.rs`, `engine.rs` tests; `tests/section8_flow.rs`, `tests/section8_failure.rs`, `tests/cli_lock_recovery.rs`, `tests/cli_interrupt.rs`; `evidence/pm-01e/benchmark.txt` and `REPORT.md`.

Implement the persistent SQLite index and schema, single-pass inventory reconciliation, lazy fingerprints, default digest matching, and optional strict byte comparison. Implement collision handling, source-change detection, staged copy, integrity verification, no-replace publication, locking and cancellation.

- D1 — The worked scenario detects content already stored under a different destination folder and same-run duplicates regardless of filename. Metadata-less duplicates skip before date parsing. A warm default lookup performs zero payload reads from unchanged cached destination files; strict mode byte-compares a matching candidate.
- D2 — Same-size different bytes remain unique; same-second unique media receive deterministic suffixes; existing target bytes and source bytes remain intact. Verify case-insensitive collisions on the supported macOS target.
- D3 — Dry run uses the same decisions and creates no destination tree; repeat real runs are idempotent. Large synthetic video copies use bounded memory independent of file length. Verify the database and any SQLite sidecars remain unchanged during a dry run.
- D4 — Inject source mutation, duplicate candidate mutation, unreadable files, existing target/destination symlinks, a failed publish and interruption. Each outcome preserves published files, leaves no handled partial media, and permits a safe retry. Test the destination lock with two pixmov invocations.
- D5 — Seed an existing destination and verify unchanged digests remain cached across process restarts. Test external add, delete, rename, same-size replacement, and preserved-mtime edits; stale entries cannot cause false duplicate skips. Inspect query plans to confirm use of the composite index for both candidate queries. Simulate interrupted inventory, corrupt database, interrupted index update after file publication, and `--rebuild-index`; demonstrate recovery without removing media. Verify the 10,000-file warm-cache scenario with instrumentation. For a 100% cached candidate set, assert zero existing destination payload bytes read in default mode and bounded reads of matched files only in strict mode. Verify cold lookup stops hashing additional same-size candidates after a valid match. Record scan, digest, comparison and payload byte counts.

Demo: same-second collision and duplicate across folders; interrupt a staged transfer and rerun to demonstrate recovery. Automated integrity and failure-injection tests plus real filesystem check.

### PM-01E — Reports and end-to-end validation

**Status:** Done at implementation revision `d08b635`. Evidence: `report.rs` and CLI sink tests; `tests/section8_levels.rs`; `evidence/pm-01e/gates.txt`, `coverage-gate.txt`, `coverage-summary.txt`, `benchmark.txt`, `smoke-transcript.txt`, `REPORT.md`; repository `README.md` and compiled `pixmov --help`.

Implement reporting and final CLI wiring. Supply comprehensive `--help` and a repository `README.md`, and complete the private evidence record.

- E1 — Section 8 works through the actual CLI, including exact counter arithmetic, path outputs, exit status, all source byte checks, and rerun behavior.
- E2 — Automated tests cover report creation, escaped filenames, log failure, missing date, dry run, partial error and Ctrl+C. No report file is created unless requested. Test all four log levels against the success and failure fixtures, including CLI override of configuration, invalid level handling, skipped reasons, and preservation of full totals and exit status under every filter. A requested dry-run report contains planned outcomes when using `info`; other levels filter them out.
- E3 — Benchmark a synthetic nested collection of at least 100,000 indexed destination media entries and a large test video. Use a smaller physical media fixture if storage is constrained; distinguish the SQL-only scalability test from actual media throughput. Record cold vs warm invocation elapsed time, files/sec, peak memory, bytes copied, index size, destination signatures inspected, digests reused/computed, source and destination hashing read bytes, strict comparison bytes, copy verification bytes, and environment. No arbitrary throughput promise is part of this spike. Confirm hashing and copying are streaming and the index scales with file count.
- E4 — Run and retain complete output from `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --workspace --release` and `cargo run -p pixmov-cli -- --help`. Smoke-test the compiled release binary through the worked scenario. Inspect results and resolve failures before handoff.
- E5 — At least 90% workspace line coverage from unit tests alone, measured and enforced with the commands below. Provide the per-file and per-crate coverage breakdown, uncovered-line review, test counts and full successful coverage-gate output. All negative, boundary, interrupted and recovery scenarios in the matrix pass, with evidence from appropriate test layers.
- E6 — Deliver a complete repository `README.md` usage guide and self-contained `pixmov --help`. Verify all documented flags, configuration examples and representative commands against the compiled executable, including help in the absence of ExifTool or source/destination paths. No manual-page deliverable is required.


Demo: print the exact commands, before/after directory tree, report, exit codes, and proof of no new files on rerun; retain a terminal transcript with synthetic paths. Owner-facing acceptance is the observed CLI behavior, with automated results and any unresolved limitations identified separately.

### Unit coverage and test strategy (required deliverables)

Treat coverage as a release gate from the first implementation task. The required metric is at least **90.0% of executable production Rust lines covered by unit tests alone** across `pixmov-core` and `pixmov-cli` on the supported macOS target. Include production modules and the CLI entry point in the report; do not exclude error handling or other production source merely to reach the threshold. Use separate integration and end-to-end suites to verify real system behavior. Their coverage must not contribute to the unit-only threshold. Inspect per-file and per-crate breakdowns to locate gaps hidden by the aggregate. Tests must contain meaningful assertions on outputs, side effects, state, and errors.

Use Rust's normal in-module unit tests for pure and stateful logic, isolated temporary directories and SQLite test databases where appropriate, and narrowly scoped injected faults for hard-to-reproduce I/O failures. The metadata-reader boundary permits deterministic unit fixtures, and real-provider integration tests verify the actual supported formats. Test the core directly in unit tests and the CLI parser/dispatch in binary unit tests. Use fixture files generated for testing or licensed for redistribution. The actual built CLI is exercised separately in integration/system tests.

| Scenario family | Required cases and assertions |
| --- | --- |
| Config/CLI | Defaults, overrides, malformed/unknown values, conflicting format flags, invalid roots, non-directory source, empty source, missing destination; exact errors/exit statuses and no unexpected writes. |
| Traversal | Deep nested tree, mixed extension case, unsupported/special files, symlink loops and unreadable directories, non-UTF-8/Unicode/spaces in paths; correct counts and no path escapes. |
| Metadata and names | Date priority, missing/invalid/placeholder dates, timezone and leap-day boundaries, unsupported tokens, malicious path traversal, `mtime` fallback, malformed provider output or process failure; exact path and provenance or appropriate item error. |
| Dedup and SQLite | Same bytes under different names, same size with differing bytes, same-run duplicates, no-size-candidate fast path, digest cache hit/miss, strict verification mismatch, externally changed and deleted paths, SQLite busy/corrupt/unsupported schema, failed reconciliation/commit and rebuild; correct lookup decisions and database recovery. |
| Copy and collision | Existing files/directories, case-insensitive collisions, source mutation, permission failures, short reads/writes, disk-full-style injected failures, digest mismatch, cancellation, concurrent lock contention, interrupted publication and restart; verify original bytes, no overwritten files and no handled partial media. |
| Dry run | Existing/missing cache and destination, virtual same-run duplicates and reservations, report filtering; same planned outcomes as the equivalent real run, unchanged destination and cache. |
| Reporting | All log levels, no matching records, missing dates, partial errors, interruption, log collisions/write failures and escaped paths; complete arithmetic, accurate status, and no misleading success output. |
| CLI end to end | Actual release binary with real photo and video fixtures: initial import, repeat import, changed archive, dry run, partial failure, cache recovery, help output and configuration examples. |

Coverage gate using LLVM source-based coverage via [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov):

```sh
cargo llvm-cov clean --workspace
cargo llvm-cov --workspace --lib --bins --fail-under-lines 90
cargo llvm-cov report --html
cargo test --workspace
```

The `--lib --bins` target selection measures unit test targets; retain the command output and ensure no integration or earlier profile data is included. Generate a detailed HTML report from the same unit-only profiles, and retain the numerical report and source revision as private validation evidence. Record toolchain, platform and coverage-tool versions. Subsequent full-suite tests must run separately from the unit-only coverage profile. The coverage command must fail CI/local validation below 90%; if appropriate, provide a repeatable local script and wire into any existing CI. No task is complete with failing tests, a failed coverage gate, or unresolved integrity/recovery tests. Coverage has not been measured yet because the implementation and Rust tooling do not exist in the current workspace.

### User documentation (required deliverables)

Provide a repository-root `README.md` as the companion Markdown user guide. `pixmov --help` is the built-in reference, readable without source paths or runtime metadata dependencies. The CLI parser's definitions are the authority for option names and accepted values. Include in both references, with enough detail to use Pixmov without consulting the spike plan:

- What the tool does, copy-by-default behavior, recursive discovery, automatic folder creation, and invocation syntax.
- Every supported argument and its default, configuration precedence, supported media types, date extraction and missing-date rules.
- Naming token table, example `pixmov.conf`, folder-format and filename-format overrides with quoted examples.
- Dry run, metadata-date organization example, duplicate checking and `--verify-duplicates`, SQLite cache location and `--rebuild-index` recovery behavior.
- Log-file creation, log-level filtering, final counter meanings, error messages and exit statuses.
- In `README.md`, installation/build prerequisites and commands, format/platform support and limits, how to run unit coverage and the broader test suite, and troubleshooting common failures.

Example help commands to demonstrate in validation:

```sh
pixmov --help
pixmov -h
pixmov ./Camera ./Events --dry-run --verbose
pixmov ./Camera ./Events --config ./pixmov.conf --log-file ./import.log --log-level issues
pixmov ./Camera ./Events --folder-format '{YYYY}/{MM}_{MMM}' --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'
pixmov ./Camera ./Events --rebuild-index
```

Test help output for all public flags, configuration values, and representative examples. Check the README examples against the executable using fixtures and shell-safe paths. Keep the documentation synchronized with the final, approved CLI behavior.

## 10. Finalized decisions

| Decision | Agreed spike behavior |
| --- | --- |
| Copy or move by default | Copy originals. Future explicit move mode requires a verified destination followed by source removal. |
| Duplicate definition | Full-file BLAKE3-256 plus size and current file signature by default; optional `--verify-duplicates` requires exact byte equality. This is the performance-first default. |
| Duplicate index | Per-destination SQLite fingerprint cache, automatic incremental refresh, explicit rebuild. |
| Folder creation | Automatically create destination root, missing parents, and generated dated folders during a real run. |
| Missing capture date | Skip by default, opt-in UTC mtime fallback. |
| Name collision | Append numeric suffix before extension. |
| Metadata dependency | ExifTool behind a Rust adapter initially; evaluate native parsing after the spike. |
| Configuration | Explicit `pixmov.conf` file, whole-path CLI override, or independent `--folder-format` and `--file-format`; DIM-style date tokens with braces. |
| Logging | Summary every run, optional itemized text log filtered by `log_level` or `--log-level` (`info`, `skipped`, `error`, `issues`), and independent verbose console output. |
| Initial target and formats | macOS arm64 and the measured narrow allowlist. |
| Testing | Required unit-only production line coverage of at least 90%, with success, failure, boundary and recovery scenario tests. |
| User documentation | Comprehensive `pixmov --help` and repository-root `README.md`. |

Deferred items include fuzzy deduplication, continuous filesystem monitoring, persistent source digest caching, sampled fingerprint filtering, sidecar grouping, pairing Live Photos, additional camera formats and filesystems, native metadata backend, interactive UI, parallel execution, and Pixierge integration. For later Pixierge integration, reuse the engine via library calls and propose separate app-facing options, progress, cancellation, security-scoped filesystem access and catalog refresh contracts.

## 11. Handoff prompt for the implementation agent

> Implement Pixmov from `PIXMOV-SPIKE-PLAN.md` (PM-01) in the approved workspace using finalized revision 1 as the scope authorization. Start with PM-01A and keep evidence of the real format, timestamp and filesystem probes. Follow PM-01B through PM-01E and the acceptance criteria. Use Rust with a reusable core and thin CLI binary. Preserve source originals; make dry run, persistent SQLite-backed full-content digest duplicate detection with optional strict verification, automatic destination folder creation, collision handling and report counters work end to end. Surface any required contract changes to the owner with probe evidence, and continue other authorized work. Provide full validation logs, passing unit-only line coverage of at least 90%, per-file coverage and scenario test evidence, implementation revision, reproducible CLI examples, comprehensive `--help`, and a repository-root `README.md`. Do not push without explicit permission. Keep private plan and test evidence outside public commits.

**Owner-approved extension (2026-12-23):** After PM-01 validation the owner
requested CLI burst/similar-photo handling and verbose-by-default output.
Implemented at revision `d40f838`: explicit burst IDs (Apple BurstUUID, Google
BurstID, GCreations CameraBurstID) plus inferred camera/time-window/perceptual
dHash clustering with fixed-anchor anti-transitive clusters and best-quality
frame selection; `[burst]`/`[similar]` outcomes and `Bursts`/`Similar`
counters; `skip_bursts` (default true), `burst_window_seconds` (default 2),
`burst_threshold` (default 12) config keys and matching CLI flags; SQLite
schema v2 with automatic v1 migration and persisted perceptual/quality/burst
relation columns; verbose item output by default with `-q/--quiet`. Evidence:
`evidence/pm-01e/REPORT.md` (extension section), `probe/burst/`, and
`tests/burst_detection.rs`. Thresholds are configurable; calibration on a large
labelled real-world burst corpus remains a documented limitation.

Owner follow-up (burst idempotency, schema v3): repeated imports of the same
source copied fewer-but-still-nonzero frames because existing destination burst
representatives were excluded as duplicates before grouping, letting the
remaining burst frames form a new group and copy. SQLite schema v3 persists
burst anchor metadata (`capture_time`, `camera_make`, `camera_model`,
`camera_serial`) alongside the visual/relation columns; legacy rows are
backfilled from destination files on the next run, and `group_photo_plans`
matches new photos against existing destination anchors (explicit-ID and
inferred burst/similar) before new clustering. Regression tests verify run 2
and run 3 are idempotent (0 transfers, unchanged destination).

Owner follow-up (cluster anchor hash, schema v4): remaining copies came from
inferred clusters whose skipped members were similar to the fixed cluster
anchor but not to the kept frame (which is chosen by quality). Schema v4 adds
`anchor_hash` on kept rows so rerun matching uses the original cluster
anchor's dHash, generalizing to arbitrary cluster sizes (3, 10, more).
Regression tests cover the 3-frame chain and a 10-frame cluster across reruns.
TUI filter follow-up: `SKIPPED` now shows all skip categories (duplicates,
bursts, similars, generic skips) and the empty filtered state reads
`No activity matches this filter`.

Owner-approved presentation extension at revision `d2cf88d`: add `--output
tui|plain|json` (TUI default on interactive terminals, plain fallback when
stdout is not a TTY or with `--quiet`; JSON emits NDJSON events plus summary).
The TUI provides phase/progress/ETA, live statistics, rolling 60 s throughput,
bounded colour-coded activity log, filters/scroll/freeze/details/help, safe
q/Ctrl+C cancellation and terminal restoration, with final summary in
scrollback. Engine changes are additive EventSink progress/phase events only;
dedup/burst/copy behavior is unchanged. Follow-up TUI polish at revision
`3f369fb`: small inline pixel-art PIXMOV logo, activity rows show source and
destination, explicit Filter/Follow labels, and visual ANSI completion box.
Evidence: `evidence/pm-01e/tui-smoke.txt`, `tui-benchmark.txt`, `tui-sample.png`,
`REPORT.md`.

Further owner follow-ups at revisions `e079479`, `f2faf03`, `98f9e3e`: the
missing-date fallback is enabled by default and `missing_date = "mtime"` now
uses local wall time for `FileModifyDate` (matching Finder/ExifTool display,
provenance `mtime-local`), so undated screenshots are named with the displayed
local time (e.g. `16.10.51` for `16:10:51+11:00`). `missing_date = "mtime-utc"`
preserves UTC wall-time naming (`mtime-utc`); `missing_date = "skip"` /
`--missing-date skip` restores skipping. A filename-based screenshot time
fallback was considered and explicitly rejected. Evidence:
`evidence/pm-01e/REPORT.md` and `tests/default_mtime.rs`.

**Owner-approved best-shot extension (2026-12-24):** the owner approved local
best-shot selection for burst groups with basic mode on by default, automatic
kept-frame selection, logging for review, destination-wins reruns, no
`--keep-best N` / no separate `burst scan`, and all smart assets bundled in
the release (no model manager or runtime download). Implemented:

- **Basic mode (default):** pure-Rust technical ranking in `bestshot.rs`
  (Laplacian-variance sharpness, Tenengrad, directional balance, exposure with
  highlight/shadow clipping, flat-region noise, resolution), deterministic
  tie-breaking and stored-quality fallback. `--best-shot off` restores the
  legacy quality heuristic; `--best-shot basic|smart`,
  `--best-shot-profile auto|portrait|group`, and matching config keys.
- **Smart mode (bundled, opt-in):** embedded YuNet (MIT) + MediaPipe Face Mesh
  (Apache-2.0) models with statically linked ONNX Runtime (MIT, telemetry
  disabled). Face detection, 468 landmarks, EAR/MAR/expression geometry, head
  orientation, facial sharpness, visibility and exposure scoring; group
  profile aggregates average/worst primary face with technical floor;
  no-face/failed-analysis falls back to basic with reasons. Analysis is local
  and offline; models/license hashes are recorded in `THIRD_PARTY_NOTICES.md`.
- **Reporting:** additive `BEST-SHOT` plain lines, `best_shot` NDJSON events,
  log-file lines at info level, and a green TUI `BEST-SHOT` activity row with
  mode/profile/model/score/confidence/reasons; lower-ranked frames remain
  burst/similar skips.
- **Clean-source-duplicates follow-up:** `--clean-source-duplicates` (config
  `clean_source_duplicates = false`) removes only verified duplicate source
  files after fresh execution-time duplicate/source revalidation; burst/similar/
  unsupported/missing/error sources never removed; dry-run reports
  `WouldRemoveDuplicate`; statuses `REMOVE-DUPLICATE`/`PLAN REMOVE-DUPLICATE`,
  JSON `duplicate_removed`/`would_remove_duplicate`, counters
  `duplicates_removed`/`would_remove_duplicate`, TUI `REMOVE-DUP`/`PLAN REM-DUP`,
  summary line when nonzero; source delete failure emits `Duplicate` + run
  error and exits 1. Tests include `tests/clean_duplicates.rs` and rerun after
  copy with `--mode move --clean-source-duplicates`.
- **Scoring follow-up (`smart-face-v2`):** real group-photo validation found a
  sharper center face could outweigh a subject looking away (orientation weight
  was 5%) and global exposure masked subject lighting. v2 uses per-face
  landmark-bounded crop exposure, orientation/gaze weight 15%, sharpness 20%,
  eye 25%, mouth 20%, visibility 10%, a `-8 × away_fraction` group-gaze penalty
  for multi-face frames, and per-face breakdowns in plain/log (`faces=[...]`)
  and JSON (`faces` array). Replayed on the same 3-face group, the preferred
  frame with all subjects facing the camera now wins (75.95 vs 72.43).
- **Evidence:** unit/engine/CLI integration tests, public-domain/CC0 probe
  samples (`probe/bestshot/`), 10-frame 11.25 MP benchmark
  (`bestshot-benchmark.txt`: basic median 1.76 s, smart median 2.66 s, smart
  peak RSS ~188 MB), and evidence in `REPORT.md`. Known limitations: no
  persistent analysis cache across runs and no cross-frame subject identity
  tracking yet; smart performance is measured on macOS arm64 only.

**Owner-approved move extension (2026-12-25):** `--mode copy|move` (config
`mode`, default copy); distinct `MOVE`/`PLAN MOVE` statuses, JSON `move`/
`would_move`, `moved`/`would_move` counters and shared bytes; per-file delete
only after verified publish + destination sync + source signature recheck +
unlink + source parent sync; skipped/failed sources and directories untouched;
delete failure/source change report `Moved` + run error and exit 1; dry-run
never deletes; TUI header/stats/completion and README/help updated. Evidence:
`evidence/pm-01e/REPORT.md`, `gates.txt`, `move_mode.rs` integration tests.

**Plan status:** Finalized revision 1; PM-01A through PM-01E implemented and validated at source revision `d08b635` (2026-12-23), with the owner-approved burst/similar-photo extension at revision `d40f838`, presentation/TUI extensions, schema v4 idempotency follow-ups, and the best-shot extension above. Evidence index: `evidence/pm-01a/FINDINGS.md` and `evidence/pm-01e/REPORT.md` with raw logs `gates.txt`, `coverage-gate.txt`, `coverage-summary.txt`, `benchmark.txt`, `bestshot-benchmark.txt`, and `smoke-transcript.txt`. Recording is not required for this CLI feature.
