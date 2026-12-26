# Pixmov

Pixmov is a standalone, copy-first, rsync-inspired Rust CLI for importing photos
and videos from camera cards and folders into an organized destination library.
It recursively discovers supported media, derives destination paths from
embedded capture dates, skips content-identical duplicates using a
destination-local SQLite/BLAKE3 fingerprint index, copies unique files through
verified staging with no-clobber publication, and prints an itemized summary.

The transfer engine lives in the reusable `pixmov-core` library crate; the
`pixmov` binary (`pixmov-cli`) is a thin command-line wrapper. Source originals
are never modified, moved, or deleted.

## Build and install

Target platform: macOS on Apple Silicon (the filesystem behavior was validated
on APFS, case-insensitive, macOS 27.3.1 arm64).

Prerequisites:

- Rust 2021 toolchain (`rustc`/`cargo`; developed with Rust 1.100.1).
- [ExifTool](https://exiftool.org/) on `PATH` (validated with 13.68). Required
  for real imports and dry runs; `--help` and `--version` do not require it.
- Build-time network access for the pinned ONNX Runtime static library
  downloaded by `ort-sys` (runtime analysis itself is fully offline).
- Optional for regenerating/probing fixtures: `ffmpeg`/`ffprobe`, macOS
  `sips`, Python 3.

```sh
source "$HOME/.cargo/env"          # if rustup is not already on PATH
cargo build --workspace --release
./target/release/pixmov --help
```

Run directly with `cargo run -p pixmov-cli -- <SOURCE> <DESTINATION> [OPTIONS]`.

## Usage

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

### Options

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

### Exit status

| Code | Meaning |
| --- | --- |
| `0` | Completed, including expected skips and empty sources. |
| `1` | Operational failure: inaccessible files, invalid/corrupt media, failed copies, incomplete inventory, index/report failures. Prior committed copies remain usable. |
| `2` | Invalid arguments or configuration, invalid/overlapping roots, unsafe log path, or missing required metadata dependency (ExifTool). |
| `130` | Interrupted by Ctrl+C. Stops before the next item, discards any uncommitted staged copy, and emits a partial summary when possible. |

## Configuration

Create an optional `pixmov.conf` using simple TOML-compatible `key = "value"`
entries and `#` comments:

```toml
# pixmov.conf
template = "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}"
missing_date = "mtime"   # default; use "skip" to omit undated files
log_level = "info"
skip_bursts = true
burst_window_seconds = 2
burst_threshold = 12
best_shot = "basic"        # off, basic, or smart
best_shot_profile = "auto" # auto, portrait, or group
mode = "copy"              # copy (default) or move
clean_source_duplicates = false # remove verified duplicate sources (opt-in)
```

| Key | Allowed values | Default |
| --- | --- | --- |
| `template` | Complete folder + filename template | `{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}` |
| `missing_date` | `skip`, `mtime`, `mtime-utc` | `mtime` (local file modification-time wall clock) |
| `log_level` | `info`, `skipped`, `error`, `issues` | `info` |
| `skip_bursts` | boolean `true` / `false` | `true` |
| `burst_window_seconds` | finite non-negative number | `2` |
| `burst_threshold` | integer `0`–`64` | `12` |
| `best_shot` | `off`, `basic`, `smart` | `basic` |
| `best_shot_profile` | `auto`, `portrait`, `group` | `auto` |
| `mode` | `copy`, `move` | `copy` |
| `clean_source_duplicates` | boolean `true` / `false` | `false` |

Unknown keys, malformed syntax, wrong value types (except boolean
`skip_bursts` and numeric burst keys) and invalid values fail before any media
or log file is created. The conventional filename is
`pixmov.conf`, but `--config` accepts any path regardless of extension.

## Naming templates

Templates are always relative to `DESTINATION`. Braces identify tokens; literal
text, spaces and separators are preserved.

| Token | Value for a September 9, 2012 07:36:11 capture |
| --- | --- |
| `{YYYY}` | `2012` |
| `{MM}` | `09` (month) |
| `{MMM}` | `Sep` (fixed English abbreviations `Jan`..`Dec`) |
| `{DD}` | `09` |
| `{HH}` | `07` (24-hour) |
| `{mm}` | `36` (minute) |
| `{ss}` | `11` |
| `{ext}` | Lowercase original extension, e.g. `jpg` |

The default template renders that capture as:

```text
/Events/2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
```

A simple custom example:
`--folder-format '{YYYY}/{MM}_{MMM}' --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'`
yields `/Events/2012/09_Sep/2012-09-09 07.36.11.jpg`.

Rules and validation:

- The complete template (or config `template`) is split at its final `/` into
  folder and filename patterns; a template without `/` uses the destination
  root.
- `--folder-format` and `--file-format` independently replace the corresponding
  pattern; both are mutually exclusive with `--template`.
- Folder patterns may contain `/` separators. Filename patterns must be a
  single filename without separators and must end in `.{ext}`. No format
  conversion occurs.
- `--folder-format .` normalizes to the destination root.
- Absolute paths, empty segments, `.`/`..` traversal segments, unknown tokens,
  unbalanced braces, control characters, the reserved top-level `.pixmov`
  directory and over-long components/paths are rejected or reported as item
  errors for rendered targets.
- Missing dates use the configured policy below; no current timestamp is ever
  substituted.

## Supported media and capture dates

Extensions are matched case-insensitively on the final extension:

- **Photos:** `jpg`, `jpeg`, `png`, `heic`, `heif`, `tif`, `tiff`, `dng`, `gif`
- **Videos:** `mov`, `mp4`, `m4v`, `avi`, `3gp`, `3g2`, `mpg`, `mpeg`, `wmv`, `flv`, `mkv`

Other files (including XMP sidecars) are reported as unsupported. Live Photo
pairs are treated as independent files. A file selected by extension that
ExifTool identifies as a different/invalid media type is a per-file error.

Capture date precedence and reported provenance:

| Media | First | Second | Third |
| --- | --- | --- | --- |
| Photo | EXIF `DateTimeOriginal` (+ `OffsetTimeOriginal`) → `exif-original` | XMP `DateTimeOriginal` → `xmp-original` | EXIF `CreateDate` → `exif-createdate` |
| Video | QuickTime `Keys:CreationDate` → `quicktime-keys` | `UserData:DateTimeOriginal` → `quicktime-userdata` | Movie header `QuickTime:CreateDate` → `quicktime-unzoned` (also used by 3GP/3G2) |
| Video legacy fallbacks | AVI `RIFF:DateCreated` → `riff-datecreated` | WMV `ASF:CreationDate` → `asf-creationdate` | MKV `Info:DateTimeOriginal` → `matroska-datetimeoriginal` |

MPEG-PS/MPEG (`.mpg`, `.mpeg`) and FLV files usually have no embedded capture
date in ExifTool, so they use the configured `missing_date` policy (`mtime`
local wall time by default). GIF photos use the same policy when they carry no
EXIF/XMP date; `image` decoding for burst/best-shot analysis includes GIF.

- Dates with an explicit offset keep the recorded local date/time when naming.
- QuickTime dates without a zone are preserved as wall time and reported as
  `quicktime-unzoned`; host timezone conversion is not applied.
- Missing, zero (`0000:00:00 00:00:00`), invalid and placeholder dates
  (year 0, `1970-01-01 00:00:00`, `1904-01-01 00:00:00`) are excluded and the
  next field is tried. Fractions of seconds are truncated by the default
  template.
- If every field is absent/invalid: `missing_date = "mtime"` (the default)
  uses the source filesystem modification time converted to the host's local
  wall clock (matching Finder and ExifTool `FileModifyDate` display) and
  reports `mtime-local` — this imports screenshots and other undated files
  without relying on filenames. `missing_date = "mtime-utc"` uses UTC wall time
  (`mtime-utc`) for timezone-independent naming; `missing_date = "skip"` (or
  `--missing-date skip`) skips the file and counts it under `missing_date`. No
  current timestamp or filename-derived time is substituted.
- Provider failures (missing ExifTool, unreadable file, malformed JSON, invalid
  media) are operational per-item failures, not missing dates.

### Burst and similar-photo detection

Burst frames are often written with the same or nearby capture time while
still being distinct photos (different bytes). With `skip_bursts = true` (the
default), Pixmov groups photos in two stages:

1. **Explicit burst identifiers** — verified provider fields take priority:
   Apple `BurstUUID` (`Apple:BurstUUID`), Google Camera
   `XMP-GCamera:BurstID`, and `XMP-GCreations:CameraBurstID`. Photos sharing a
   non-empty identifier (and camera identity) are grouped regardless of time
   or visual difference.
2. **Inferred bursts** — photos without an explicit identifier are grouped
   only when they share the same camera identity (trimmed Make, Model and
   Serial), their capture timestamps (including `SubSecTimeOriginal`) fall
   within `burst_window_seconds`, and their 64-bit perceptual dHash values
   differ by at most `burst_threshold` Hamming distance. Candidate discovery
   is indexed by camera + time and only temporal neighbours are decoded.
   Leader/representative clustering compares each candidate to a fixed cluster
   anchor, preventing transitive chains of unrelated photos.

For every group of two or more frames, Pixmov chooses the **best-quality**
frame using a heuristic from the thumbnail (Laplacian-variance sharpness,
exposure and pixel resolution; ties break to stable source path order), keeps
that frame, and skips the other frames. Skipped frames are reported as
`SKIP <source> [burst] -> <kept target>` and counted in the `Bursts` counter.

Visual features come from ExifTool embedded previews/thumbnails when present,
falling back to the Rust `image` decoder for JPEG/PNG/TIFF; photos without
decodeable pixels simply cannot participate in inferred grouping (explicit
IDs still work). If a photo has no reliable capture timestamp (`mtime`
fallback), visually matching frames are classified as **similar**, not burst:
they are reported as `SKIP <source> [similar] -> <kept target>` and counted in
the `Similar` counter.

Only photos participate; videos are unaffected, and files skipped by
`missing_date = "skip"` do not enter grouping.
Content duplicates still take precedence over burst/similar grouping, and
existing destination files are never deleted. If the kept frame fails, later
frames can still be processed. Disable grouping per run with `--keep-bursts`
or persistently with `skip_bursts = false` in `pixmov.conf`; tune inference
with `--burst-window`/`--burst-threshold` or the matching config keys.
Perceptual hashes, quality metrics, explicit burst IDs, relation markers
(`burst`/`similar`), burst anchor metadata (capture time and camera
Make/Model/Serial) and the original inferred cluster anchor's dHash
(`anchor_hash`) are persisted on kept destination files in the schema-v4
index (`user_version = 4`; v1/v2/v3 indexes are migrated automatically, and
legacy `burst`/`similar` rows missing anchor metadata are backfilled from the
destination file on the next run). Existing destination burst/similar
representatives act as anchors during planning, using the recorded cluster
anchor hash (falling back to the kept frame's hash for legacy rows), so every
frame in an inferred group — regardless of group size — stays classified as
burst/similar on every rerun instead of being regrouped and copied. Repeated
identical imports are idempotent.

### Best-shot selection

For every burst/similar group, the best-shot selector chooses which frame is
kept. It is **on by default in `basic` mode**, deterministic, and never
modifies the burst grouping itself.

- **`basic` (default)** — pure Rust technical analysis: Laplacian-variance
  sharpness, Tenengrad gradient energy, directional balance (motion-blur
  indicator), exposure mean with highlight/shadow clipping, noise estimate on
  flat regions and resolution. When the image cannot be decoded, it falls back
  to the existing stored visual quality score.
- **`smart`** — `smart-face-v2` runs bundled local models on the decoded image:
  YuNet face detection (MIT) and MediaPipe Face Mesh 468 landmarks (Apache-2.0)
  via statically linked ONNX Runtime (MIT, telemetry disabled). Per-face score
  weights are 20% facial-crop sharpness, 25% eye openness (EAR), 20%
  mouth/expression geometry, 10% visibility/confidence, 10% per-face crop
  exposure (landmark-bounded luma with highlight/shadow clipping) and 15%
  head/gaze orientation (roll + yaw-away). In multi-face group frames, each
  fraction of primary faces looking away applies an additional `-8` point
  group-gaze penalty. Images without confident faces (or if smart analysis
  cannot run) fall back to basic technical scoring with an explicit reason. No
  network calls occur during analysis.
- **`off`** — restores the legacy sharpness/exposure/resolution quality
  heuristic and emits no best-shot record.
- **Profiles** — `auto` (technical/face fallback, group aggregation when
  multiple faces are present), `portrait` (single-primary-face focus) and
  `group` (50% average primary-face quality, 35% worst primary face, 15%
  technical score). Primary faces are filtered so tiny background faces do not
  dominate.

Each group emits a `BEST-SHOT` record with mode, profile, model version,
selected frame/target, score, confidence and the ranked frames with reasons.
Smart analyses also include per-face breakdowns (left-to-right score, confidence,
sharpness, eyes, mouth, exposure, orientation, visibility, looking-away bool and
reasons) in the plain/log `faces=[...]` segment and in the JSON `faces` array
for every ranked frame. It is printed in plain output (unless `--quiet`),
written to `--log-file` at `info` level, emitted as a `best_shot` NDJSON event
in `--output json`, and shown as a green `BEST-SHOT` row in the TUI. The chosen kept frame is copied
and logged by the normal `COPY`/`PLAN` event; lower-ranked frames remain
`[burst]`/`[similar]` skips (never exact duplicates).

**Known limitations of this first release:** smart analysis is per-image; it
does not persist an inference cache across runs (each burst group is analyzed
once per run) and does not maintain cross-frame identity tracks for subject
association. A destination file that the user manually replaces is reconciled
into the index by signature/content change, but its burst metadata is cleared
until recomputed. The full license texts and model hashes are in
`THIRD_PARTY_NOTICES.md` and `crates/pixmov-core/models/`.

## Duplicate detection, collisions and the SQLite cache

A duplicate is any regular supported media file with identical content,
regardless of its name, folder or metadata-derived target. Identity ignores
source device paths and is not filename-based.

- The index lives at `<DESTINATION>/.pixmov/index.sqlite3` (SQLite rollback
  journal mode, `user_version = 4`) with one `media_files` table keyed by native
  relative-path bytes and a composite `media_files_size_hash` index on
  `(size_bytes, blake3)`. The reserved `.pixmov` directory is excluded from
  media discovery.
- Each invocation performs one recursive destination metadata scan. Unchanged
  file signatures (device, inode, size, mtime, ctime) reuse cached digests;
  changed signatures invalidate cached digests; newly seen files are inserted
  with `NULL` digests; stale paths are removed only after a complete scan. An
  incomplete destination scan aborts before any transfer; rollback keeps the
  previous committed index state.
- Duplicate lookup starts with a size-only probe. If no same-size destination
  row exists, the source is not hashed until its copy streams to disk. If a
  same-size row exists, the source is hashed once and cached matching digests
  are checked first. On a digest miss, only previously uncached (`NULL`)
  destination candidates of that size are hashed and cached; known different
  digests are never rehashed. Hashing stops at the first valid match. New copies
  are hashed while streaming and verified again from the staged file.
- Default matching trusts equal size + full 256-bit BLAKE3 digest after
  revalidating current file signatures, so warm duplicate lookups read zero
  unchanged destination payload bytes. `--verify-duplicates` additionally
  streams a byte-for-byte comparison of matching candidates and revalidates
  both signatures after reading. Hash collisions are never reported as
  duplicates in strict mode.
- Dry runs use a read-only snapshot of cached rows copied into an in-memory
  index plus virtual entries for files planned in this run. They never create
  or modify `.pixmov`, the SQLite database, journals or sidecars. If the cache
  cannot be read consistently (for example a pending journal), a temporary
  in-memory index is built from the destination filesystem.
- Collisions: when a desired filename is already occupied by different content
  or any directory entry (including directories/symlinks, and case variants on
  case-insensitive filesystems), the smallest available suffix `__2`, `__3`, …
  is inserted immediately before the extension. Publication uses a hard link
  and never replaces an existing entry; if a path becomes occupied mid-publish,
  Pixmov checks whether the new occupant is itself a duplicate before retrying
  with the next suffix.
- `--rebuild-index` clears cached rows and reinserts them from destination
  contents in one transaction; no media is removed. For a corrupt SQLite index,
  a normal run fails with `INDEX_CORRUPT` and the retry hint; a real
  `--rebuild-index` run moves the corrupt database (and journal, if present) to
  a unique `.pixmov/index.sqlite3.corrupt.<timestamp>` backup and creates a
  fresh index. Unknown/newer schema versions are refused and never modified,
  even with `--rebuild-index`.

Expected diagnostics available in verbose output and reports: destination paths
inspected, cached digests reused, destination digests newly computed, source
bytes read for preflight hashing, destination bytes read for duplicate hashing,
strict comparison bytes, copy verification bytes, and timings for index refresh,
duplicate detection, metadata extraction and transfer.

## Copy and move modes

`--mode copy` (the default) leaves source files untouched. `--mode move` moves
each successfully transferred source file using the same safe copy pipeline:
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

### Cleaning duplicate source files (`--clean-source-duplicates`)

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

## Safe transfers and locking

- One writing invocation per destination root is coordinated with an advisory
  lock at `<DESTINATION>/.pixmov/lock`. A second writer fails with
  `DESTINATION_LOCKED` (exit 1). Dry runs take no lock. Locks release on process
  termination. Unsafe `.pixmov` state (symlinks, non-directory entries,
  unexpected files) is rejected.
- Each unique file is copied into a uniquely named
  `.pixmov-stage-*.tmp` file in its target directory using a bounded streaming
  buffer, hashed with BLAKE3 while copying, checked against the source signature
  before and after reads (and against any preflight digest), assigned the source
  mtime, flushed and fsynced, then re-read to verify its digest and length.
- Publication is `link(staged, target)` (atomic no-replace) followed by removing
  the staged name and syncing the target directory. If hard-link publication is
  unsupported the item fails safely. Handled failures and cancellation remove
  the staged file; a forced kill may leave a clearly identifiable non-media
  `.pixmov-stage-*.tmp` artifact that is never treated as completed media or
  deleted ambiguously. A retry skips already published duplicates.
- Generated target parents are created one component at a time; any existing
  symlink or non-directory target parent is rejected as `UNSAFE_TARGET_PARENT`.
  Source mutation during duplicate checking, metadata extraction or copying
  fails the item with `SOURCE_CHANGED`; changed duplicate candidates fail or are
  recomputed before acceptance.
- File permissions, birthtime, ACLs, xattrs, hard-link topology and empty source
  directories are outside the copy contract. No transcoding or metadata
  rewriting occurs.

## Output modes and interactive dashboard

`--output` selects presentation without changing processing, deduplication or
report-file semantics:

- **`tui` (default)** — live interactive dashboard when stdout is a terminal
  and `--quiet` is not set. Automatically falls back to `plain` when stdout is
  redirected/piped, or in a non-interactive environment.
- **`plain`** — conventional line-by-line output (verbose items by default,
  `--quiet` hides item lines). This is also the non-TTY fallback.
- **`json`** — newline-delimited JSON (NDJSON) events on stdout, ending with a
  `summary` object; works when piped. Human-readable status lines are not
  printed in this mode. Setup errors still go to stderr with exit 2.

`--log-file` still writes its filtered UTF-8 report in every mode, and
`--log-level` still controls only that report file.

### Interactive TUI

The dashboard shows a compact pixel-art PIXMOV logo in the header alongside
version, mode, status, phase and roots; phase-aware overall progress with ETA
estimate; live statistics (copied/would copy, duplicates, bursts, similars,
unsupported, missing date, errors, bytes copied/planned, skipped bytes); a
rolling 60-second throughput chart with files/s, MB/s, average rate, elapsed
and active phase; and a scrollable colour-coded activity log (COPY/PLAN green,
DUPLICATE yellow, BURST magenta, SIMILAR cyan, BEST-SHOT green, skipped grey,
ERROR/RUN ERROR red). Each activity row shows **both source and destination** (or skip
reason/kept path); `D` additionally reveals entry sizes. The activity title
explicitly shows `Filter: <filter>` and `Follow: ON` or
`Follow: PAUSED (Space to resume)` — pausing only freezes auto-scroll, not
processing. The `Skipped` filter is an umbrella view of every skip category
(duplicates, bursts, similars, unsupported, missing date, special) and matches
the `Skipped` statistics; when a filter matches no entries while activity
exists, the log shows `No activity matches this filter`.

Activity history is bounded in memory (2,000 entries) while the optional log
file remains complete; dropped UI events are reported in the footer. The
engine runs on a worker thread with a bounded event channel, terminal redraws
are throttled (~10 fps), and the terminal is restored on completion,
cancellation, errors and panics. After the dashboard exits, a coloured visual
completion box is printed to normal terminal scrollback with a status headline,
a compact results grid (scanned/transferred/planned, duplicates/bursts/similars,
unsupported/missing/special, failed/run errors), copied/planned bytes, elapsed
time, throughput and a pointer to the full index diagnostics printed below.
The full layout keeps statistics compact and gives the reclaimed rows to the
live activity log.

| Key | Action |
| --- | --- |
| Up / Down | Scroll activity by one line (auto-follow pauses) |
| Page Up / Page Down | Scroll by a page |
| Home / End | Jump to oldest / newest entry (End resumes follow) |
| F | Cycle activity filter (All, Copied, Duplicates, Bursts, Similars, Skipped, Errors) |
| E | Toggle errors-only activity |
| Space | Freeze/resume auto-follow scrolling (processing continues) |
| D | Toggle detailed entry information (target/provenance/message and size) |
| ? | Show/hide keyboard shortcut overlay |
| Q | While running: request cancellation; when finished: exit |
| Ctrl+C | Graceful cancellation (same safe path as Q) |
| Esc | Close help overlay |

Cancellation sets the existing engine cancellation flag; the current item or
staged copy finishes cleanly, uncommitted staging files are removed, the
dashboard restores the terminal, prints the interrupted summary, and exits
`130`.

### JSON (NDJSON) events

Each stdout line is a JSON object with a `type` field:

```text
{"type":"start","version":"0.1.0","mode":"real","log_level":"info","source":"...","destination":"...","started_at":"..."}
{"type":"phase","phase":"Initialising"}
{"type":"source_scanned","total_entries":7,"photo_entries":4}
{"type":"planning_progress","done":2,"total":4}
{"type":"item","source":"a/IMG_0001.JPG","status":"copy","size_bytes":3000,"target":"2012/...","provenance":"exif-original"}
{"type":"run_error","code":"INDEX_CORRUPT","message":"..."}
{"type":"summary","status":"completed","exit_code":0,"dry_run":false,"counters":{...},"diagnostics":{...},"timings":{...},"started_at":"...","finished_at":"..."}
```

Item `status` values are `copy`, `plan`, `duplicate`, `burst`, `similar`,
`unsupported`, `missing-date`, `special`, `error`; paths use the same escaped
form as reports. The final `summary` includes complete counters, index
diagnostics and timing durations in seconds. Exit codes are unchanged.

## Reporting and log levels

Report files and plain terminal output are independent of the report level.
In plain mode per-item output is **on by default**: one line per item plus
summary and diagnostics. `-q`/`--quiet` hides per-item lines but keeps failures
and the summary (the `-v`/`--verbose` flag is still accepted for compatibility
and conflicts with `--quiet`). Error lines are always printed to stderr. The
summary is printed even for partial failures and handled interruptions:

```text
Status: completed
Scanned: 7  Transferred: 3  Would transfer: 0
Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0
Bursts: 0
Similar: 0
Failed: 0  Run errors: 0
Bytes transferred: 17000  Bytes planned: 0
Elapsed: 0.012s
```

| Counter | Meaning |
| --- | --- |
| `scanned` | Completed classifications of source non-directory entries, including skips and per-entry errors. |
| `transferred` | New files fully published (real run only). |
| `would_transfer` | New files scheduled (dry run only). |
| `duplicates` | Supported files skipped for verified matching content. |
| `bursts` | Photo frames skipped in a detected burst group (explicit ID or inferred camera/time/visual match); the best-quality frame is kept. |
| `similars` | Photo frames skipped after a visually similar frame when reliable capture timestamps are unavailable (`mtime` fallback); not counted as bursts. |
| `unsupported` | Regular files with unlisted extensions. |
| `missing_date` | Unique media skipped because no valid date was available. |
| `special` | Symlinks and non-regular entries skipped. |
| `failed` | Individual source entries whose processing failed. |
| `run_errors` | Failures without an individual source entry (traversal, incomplete inventory, index, lock, report writing). |
| `bytes_transferred` | Payload bytes of files fully published this run. |
| `bytes_planned` | Payload bytes of files scheduled by a dry run. |

`scanned = transferred + would_transfer + duplicates + bursts + similars +
unsupported + missing_date + special + failed`. `run_errors` is separate. Status is
`completed`, `partial-error`, or `interrupted`; exit codes are `0`, `1`, `130`.

Item lines (console and reports):

```text
COPY a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]
PLAN a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]
SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
SKIP b/IMG_0002.jpg [burst] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
SKIP b/IMG_0003.jpg [similar] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
SKIP notes.txt [unsupported]
SKIP unknown.png [missing-date]
SKIP link [special]
ERROR b/IMG_0002.jpg [METADATA_FAILED] <message>
RUN ERROR [INDEX_CORRUPT] <message>
```

`PLAN` is the dry-run counterpart of `COPY`. Paths and messages escape
backslashes, line breaks, tabs and control characters (`\n`, `\t`, `\xNN`);
invalid UTF-8 bytes in paths are escaped byte-by-byte.

`--log-file <PATH>` creates a new file (never overwrites) and streams report
records as outcomes occur. The header records mode (`real`/`dry-run`), log
level, start time and roots; the footer records end time, complete summary and
index diagnostics regardless of filter. The report is filtered only by
`log_level`/`--log-level`:

| Level | Transfers / plans | Skips (duplicates, bursts, similars, unsupported, missing-date, special) | File and run errors |
| --- | --- | --- | --- |
| `info` (default) | Yes | Yes | Yes |
| `skipped` | No | Yes | No |
| `error` | No | No | Yes |
| `issues` | No | Yes | Yes |

A log path must lie outside the source, point to a previously nonexistent file,
and must not be inside the destination with a supported media extension or
anywhere under the destination's reserved `.pixmov` directory. A real run
creates missing log parent directories; a dry run requires the parent to exist
and creates no directories. A report write failure stops processing and exits
with status `1`; the partial report is not a completed log.

## Tests, coverage and validation

```sh
source "$HOME/.cargo/env"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release

# Unit-test-only coverage gate (production lines; excludes integration tests)
cargo llvm-cov clean --workspace
cargo llvm-cov --workspace --lib --bins --fail-under-lines 90
cargo llvm-cov report --html
```

The coverage gate requires `cargo-llvm-cov` and matching LLVM tools
(`rustup component add llvm-tools-preview`). Unit tests live inside the core/CLI
modules and run deterministically without ExifTool. Integration tests under
`crates/pixmov-cli/tests/` invoke the compiled binary and require ExifTool plus
the synthetic fixtures under `probe/fixtures/` and `probe/section8/` (regenerate
them with `python3 probe/generate_fixtures.py`,
`python3 probe/generate_section8.py` and `python3 probe/generate_burst_fixtures.py`;
requires `ffmpeg`, macOS `sips` and `exiftool`).

The large-collection benchmark (`python3 probe/benchmark.py`) builds a 100,000
file nested destination, exercises cold/warm index reconciliation, digest cache
population, warm default duplicate lookup (zero destination payload reads) and
strict duplicate verification with a 64 MiB synthetic video, and writes
evidence to `evidence/pm-01e/benchmark.txt`. Presentation overhead is measured
by `python3 probe/benchmark_tui.py` (plain vs TUI in a real PTY, wall/CPU/RSS),
and `python3 probe/tui_smoke.py` validates TUI rendering, terminal restoration
and `q` cancellation under a PTY.

Additional repeatable checks:

```sh
# Verify REPORT test totals/coverage tables match gates/coverage output
python3 probe/update_evidence.py --check

# Run two consecutive real imports and assert the second transfers nothing
python3 probe/idempotency_smoke.py

# Self-contained best-shot evaluation with logs (dry-run default; TUI if TTY,
# otherwise JSON) and logs under DESTINATION/pixmov-logs
probe/bestshot/run_eval.sh /path/to/source /path/to/destination
# Real import variant: probe/bestshot/run_eval.sh --real SOURCE DESTINATION
```

Unit tests cover the TUI event reducer/model (counters, progress/ETA,
throughput buckets, filters, scrolling, keys, cancellation, bounded activity),
the JSON/NDJSON sink, and ratatui rendering via `TestBackend` including small
terminal sizes and the help overlay; the CLI tests cover output-mode selection,
non-TTY TUI fallback and invalid mode handling.

## Troubleshooting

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

## Scope and limitations

- Copy-only: no source deletion, move mode, destination synchronization or
  deletion.
- Single sequential walker/transfer loop; no parallel hashing/copying.
- macOS Apple Silicon / APFS validated. Case-insensitive collision behavior is
  detected from the destination filesystem; other filesystems and cross-platform
  packaging are not part of this release.
- Bounded, explicitly listed formats and the ExifTool subprocess metadata
  provider; no native metadata parser yet.
- No perceptual/fuzzy deduplication, persistent source digest caching, sampled
  fingerprints, sidecar grouping, Live Photo pairing or extra RAW formats.
- One writer per destination (`DESTINATION/.pixmov/lock`). External changes
  between runs are reconciled; concurrent external changes during a run and
  concurrent ancestor/descendant destination runs are outside the supported
  consistency model, though publication remains no-clobber.
- File permissions, birthtime, ACLs, xattrs, hard-link topology and empty
  directory mirroring are not preserved.
- Pixierge application integration is intentionally out of scope for this
  standalone tool.
