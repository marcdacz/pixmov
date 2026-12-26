# Pixmov PM-01 implementation evidence

Implementation revision: `d08b635` for the original PM-01 scope; `d40f838`
for the owner-approved burst-detection extension (explicit IDs, perceptual
grouping, quality selection, schema v2, verbose default + `--quiet`); and
`e079479` which made the file-modification-time missing-date fallback the
default, and `f2faf03` / `98f9e3e` which use **local wall time** for
`missing_date = "mtime"` (matching Finder/ExifTool display, provenance
`mtime-local`), add explicit `missing_date = "mtime-utc"` (`mtime-utc`) for
deterministic UTC naming, and keep `skip` as the opt-out. No filename-based
date fallback was added. Presentation extension at revision `d2cf88d`: interactive
TUI dashboard (default on interactive terminals with plain fallback when stdout
is not a TTY or with `--quiet`), NDJSON `--output json` mode, additive engine
phase/source-scanned/planning-progress events, and TUI/JSON/runtime tests.
TUI polish at revision `3f369fb`: small 3x23 inline pixel-art PIXMOV logo in the
header (no extra vertical space), activity rows always show source and
destination/skip info (details adds sizes), explicit `Filter:`/`Follow:` labels
with `PAUSED (Space to resume)`, and an ANSI visual completion box (status
headline, compact results grid, bytes/elapsed/throughput and diagnostics
pointer) in scrollback. Follow-up layout polish: full-layout statistics are
compact (3 lines, no blank gaps), throughput is shorter and the reclaimed rows
go to live activity; the completion box drops the redundant 100% bar, Status
line and duplicated index line, grouping results visually and leaving full
index diagnostics below. Evidence: `evidence/pm-01e/tui-completion-sample.png`.
Follow-up filter fix: the `SKIPPED` activity filter now matches all skip
categories (duplicates, bursts, similars, unsupported, missing date, special),
matching the `Skipped` stats including bytes, and an empty filtered view shows
`No activity matches this filter` instead of `No activity yet`.
Plan revision: PM-01 revision 1, finalized 2026-12-22. Validation date:
2026-12-23 (local time; UTC logs 2026-12-22T23:xxZ).

Environment: macOS 27.3.1 (26C91) arm64, APFS case-insensitive on
`/System/Volumes/Data`, host TZ Australia/Melbourne (AEDT +11:00); rustc
1.100.1 (20ddd0171 2026-11-25), cargo 1.100.1 (3acc79c0c 2026-11-05),
cargo-llvm-cov 0.9.4, ExifTool 13.68, ffmpeg/ffprobe 9.1, sqlite3 3.54.0,
Python 3.9.6. Full tool/version output is in `evidence/pm-01a/versions.txt`.

## Task status

| Task | Status | Primary evidence |
| --- | --- | --- |
| PM-01A Runtime feasibility | Complete | `evidence/pm-01a/` (versions, exif matrix, filesystem probe, immutability, findings), `probe/fixtures/`, coverage tooling validated |
| PM-01B CLI, traversal, scaffolding | Complete | `config.rs`, `scan.rs`, `engine.rs`, `main.rs` unit tests; `tests/cli_contract.rs`; `gates.txt` |
| PM-01C Date extraction and naming | Complete | `metadata.rs`, `template.rs` unit tests; `tests/real_formats.rs`, `tests/real_timezone.rs` |
| PM-01D Dedup, index, publication | Complete | `index.rs`, `duplicate.rs`, `transfer.rs`, `engine.rs` tests; `tests/section8_*`, `tests/cli_lock_recovery.rs`, `tests/cli_interrupt.rs`, `benchmark.txt` |
| PM-01E Reports and validation | Complete | `report.rs`, CLI sink tests; `tests/section8_levels.rs`; `gates.txt`, `coverage-*.txt`, `benchmark.txt`, `smoke-transcript.txt`, `README.md`, `--help` |

## Acceptance criteria mapping

- **A1** All 11 allowlisted extensions are real containers verified by ExifTool
  13.68; exact tag keys, date precedence, offsets, unzoned QuickTime stability
  across four host timezones, malformed/zero values and source immutability are
  recorded in `evidence/pm-01a/FINDINGS.md` and `exif-matrix.json.txt`. No
  contract deviation was required.
- **A2** Actual APFS target: hard-link publish, EEXIST no-clobber refusal,
  case-insensitive collision (`EEXIST` for case variant), cancelled stage
  cleanup, directory fsync supported (`evidence/pm-01a/filesystem-probe.txt`).
- **A3** Rust 2021 workspace with pinned `Cargo.lock`, dependency decisions in
  `Cargo.toml`; cargo-llvm-cov 0.9.4 + matching `llvm-tools-preview` installed
  and the unit-only gate validated (`evidence/pm-01e/coverage-gate.txt`).
- **B1** `--help`/`-h`/`--version`/`-V` work without ExifTool or paths, document
  all options, defaults, config values, tokens and examples; invalid flags/config
  exit 2 before writes (`tests_help_options`, `tests/cli_contract.rs`).
- **B2** Recursive traversal: nested folders, mixed case extensions,
  unsupported/special entries, symlink loops, unreadable directories,
  Unicode/non-UTF-8 paths (`scan.rs` tests, engine tests, real fixtures).
- **B3** Identical/nested roots, invalid destination, missing source, bad log
  paths exit 2 without media writes; real runs create destination and parents
  even for empty sources; dry runs create none; log parent creation rules; lock
  file and stage cleanup tested.
- **B4** Precedence CLI > config > defaults; folder-only, filename-only, both,
  `--folder-format .`, `--template` conflict; spaces/Unicode handled
  (`config.rs` tests, `tests_help_options`, `tests/cli_contract.rs`).
- **C1** Real ExifTool fixtures produce exact filenames, offsets and provenance
  for all formats; unzoned and offset videos are identical under multiple TZ
  settings (`tests/real_formats.rs`, `tests/real_timezone.rs`).
- **C2** Skip/mtime policies including UTC mtime fallback; provider failures and
  invalid media are item errors (`engine::tests_media_edges`, metadata tests).
- **C3** Default/combined/independent patterns and `.` root; separators,
  traversal, reserved `.pixmov`, unknown tokens, braces, length limits rejected
  before directory creation (`template.rs` tests, CLI tests).
- **D1** Worked-scenario content dedup across folders, same-run duplicates,
  metadata-less duplicates skipped before parsing; warm lookup reads zero
  destination payloads; strict mode byte-compares matched candidate
  (`tests/section8_flow.rs`, duplicate/index tests, benchmark).
- **D2** Same-size different bytes unique; same-second collision suffixes
  `__2`/`__3`; existing target/source bytes intact; APFS case-insensitive
  collisions handled (`transfer.rs`, `tests/real_formats.rs`, probes).
- **D3** Dry run identical decisions and zero destination/cache writes; repeat
  real runs idempotent; 64 MiB streaming copy with bounded memory (~33 MB RSS);
  dry-run SQLite files unchanged (`engine::tests_dry_run`, index dry-run tests,
  `tests/section8_flow.rs`, benchmark).
- **D4** Source/candidate mutation, unreadable files, target/dest symlinks,
  failed publish, report write failure, SIGINT (exit 130) and cleanup; lock
  contention between writers; safe retry after failures
  (`engine::tests_cancel_report`, `tests_media_edges`, `tests_run_errors`,
  `transfer.rs`, `tests/section8_failure.rs`, `tests/cli_interrupt.rs`,
  `tests/cli_lock_recovery.rs`).
- **D5** Persistent digest cache across restarts; external add/delete/rename/
  same-size replacement/preserved-mtime edits reconciled and stale digests
  invalidated; query plans use `media_files_size_hash`; failing reconciliation
  rolls back; SQLite busy maps to `Busy`; corrupt DB recovery requires explicit
  rebuild and preserves backup/media; interrupted index update after
  publication counts transferred + run error, keeps media, recovers on retry;
  100,000-file instrumented scenario shows warm default zero destination reads
  and strict reads only matched candidate; cold lookup stops hashing at first
  match (`index.rs` tests, duplicate tests, `engine::tests_index_update`,
  benchmark).
- **E1** Section 8 release and CLI scenarios through the actual binary:
  exact 7 item lines/order/provenance, counters 7/3/2/1/1, 17000 bytes,
  rerun 5 duplicates/0 transfers, dry run 3 planned/17000 bytes with unchanged
  destination, failure variant 2 transfers/13000 bytes + retry, all source
  bytes unchanged (`section8_flow.rs`, `section8_failure.rs`,
  `smoke-transcript.txt`).
- **E2** Reports on request only; all four log levels against success and
  failure fixtures (7/4/4/0 and 7/4/5/1 item lines), config override, invalid
  level exit 2; escaped paths; partial error; report write failure; SIGINT;
  dry-run report filtering (`tests/section8_levels.rs`, report/CLI tests).
- **E3** Benchmark: see below and `benchmark.txt`.
- **E4** `fmt --check`, `clippy --all-targets -D warnings`, `cargo test
  --workspace`, `cargo build --release`, `cargo run -p pixmov-cli -- --help`
  all exit 0 (`gates.txt`); release binary smoke transcript recorded.
- **E5** Unit-only coverage: **92.73% lines**, enforced with
  `cargo llvm-cov --workspace --lib --bins --fail-under-lines 90`; per-file and
  per-crate breakdowns below; HTML report at `target/llvm-cov/html`.
- **E6** Self-contained `pixmov --help` and repository `README.md`; help output
  verified in the absence of ExifTool/PATH and without paths; documented flags,
  config examples and representative commands exercised by CLI/integration tests
  and `readme-examples.txt`.

## Test summary

Commands: `cargo test --workspace` (all pass, 354 tests total):

- `pixmov-core` unit tests: 267
- `pixmov-cli` unit tests: 58 (CLI/output modes, JSON sink, TUI model/render/runtime)
- Integration tests against the compiled binary (real ExifTool + synthetic
  fixtures + bundled smart models): 29
  - `bestshot.rs` 3, `burst_detection.rs` 3, `clean_duplicates.rs` 3,
    `cli_contract.rs` 3, `cli_interrupt.rs` 1, `cli_lock_recovery.rs` 2,
    `default_mtime.rs` 1, `legacy_formats.rs` 1, `move_mode.rs` 5,
    `real_formats.rs` 1, `real_timezone.rs` 1, `section8_failure.rs` 1,
    `section8_flow.rs` 1, `section8_levels.rs` 3

Owner follow-up (revisions `e079479`, `f2faf03`, `98f9e3e`): undated files (for
example screenshots) are no longer skipped by default. `missing_date = "mtime"`
is the default fallback and uses the source file modification time in **local
wall time** (`FileModifyDate` as shown by Finder/ExifTool, provenance
`mtime-local`); `missing_date = "mtime-utc"` uses UTC wall time (`mtime-utc`);
`missing_date = "skip"` / `--missing-date skip` restores skipping. Worked-scenario
tests opt out explicitly to keep their original plan counters;
`default_mtime.rs` runs the compiled CLI under a deterministic
`TZ=Australia/Melbourne` and covers local default, UTC option and skip.

Presentation extension (revision `d2cf88d`, owner-approved): `--output
tui|plain|json` with TUI default on interactive terminals and plain fallback
when non-TTY or `--quiet`; JSON emits NDJSON start/phase/source_scanned/
planning_progress/item/run_error/summary events. The TUI shows phase-aware
progress/ETA, live counters, rolling 60 s throughput chart, bounded
colour-coded activity log (2,000 entries), filters/scrolling/details/help, safe
cancel (q/Ctrl+C waits for the current item and exits 130), RAII terminal
restoration plus panic hook, and prints the completion summary into normal
scrollback. Engine changes were additive EventSink defaults
(`on_phase`/`on_source_scanned`/`on_planning_progress`) with no changes to
dedup/burst/copy decisions. PTY smoke evidence: `tui-smoke.txt` (dry-run
dashboard + summary scrollback; `q` cancel during 251-photo import exit 130).
Plain-vs-TUI presentation overhead benchmark (`tui-benchmark.txt`, 250-entry
dry-run under a real PTY): plain 2.163 s / 26.62 MB RSS / 115.6 entries/s,
TUI 2.173 s / 27.02 MB RSS / 115.0 entries/s (within noise; same CPU time).

## Owner-approved burst-detection extension (revision `d40f838`)

Decisions approved by the owner on 2026-12-23: explicit burst IDs + inferred
visual grouping; ExifTool previews with Rust `image` crate fallback; starting
2 s window / Hamming distance 12 (configurable/calibrated); skip later frames
while keeping the best-quality frame; verbose output on by default with
`-q/--quiet`; SQLite schema v2 with feature/relation columns and configurable
keys/flags.

Implemented:

- **Metadata:** Apple `BurstUUID`, Google `XMP-GCamera:BurstID`,
  `XMP-GCreations:CameraBurstID`, `SubSecTimeOriginal`, orientation, serial,
  Make/Model, parsed from ExifTool JSON; human-readable provenance unchanged.
- **Visual features (`burst.rs`):** 64-bit dHash (`dhash64-v1`), quality score
  from Laplacian-variance sharpness, exposure and resolution, EXIF orientation
  handling, ExifTool `-ThumbnailImage`/`-PreviewImage` extraction with
  `image::open` fallback; sub-second effective timestamps.
- **Grouping (`engine.rs`):** two-phase photo planning; explicit IDs group
  across time/visuals; inferred candidates share camera identity (Make, Model,
  Serial) and capture timestamps within `burst_window_seconds`, use
  `SubSecTimeOriginal`, and join a fixed-anchor leader cluster only when dHash
  Hamming distance <= `burst_threshold` (prevents transitive chains); groups
  choose the highest-quality frame (ties by stable path order); mtime-fallback
  photos with missing capture timestamps are classified `[similar]`, not
  `[burst]`; content duplicates take precedence via execution-time recheck.
- **Persistence:** SQLite `user_version = 2` adds `perceptual_hash`,
  `perceptual_algo`, `quality_score`, `quality_sharpness`, `quality_exposure`,
  `quality_pixels`, `burst_id`, `relation`, `related_path`; `user_version = 3`
  (follow-up) adds `capture_time`, `camera_make`, `camera_model`,
  `camera_serial`; `user_version = 4` (follow-up) adds `anchor_hash` (the
  original inferred cluster anchor's dHash); v1/v2/v3 databases migrate
  atomically on open; changed signatures/digest rewrites clear feature/anchor
  columns; dry-run snapshots preserve features read-only.
- **Rerun idempotency (schema v3/v4 follow-ups):** discovered on the owner's
  real collection — a second/third identical import copied a few hundred /
  fewer frames because already-copied burst representatives were excluded as
  duplicates before grouping, so remaining burst frames regrouped and became
  "kept". Fix: `Index::burst_anchors()` loads destination rows with a relation,
  legacy rows missing capture time/camera metadata are backfilled from the
  destination file, and `group_photo_plans` resolves new photos against
  existing destination anchors (explicit-ID key or inferred camera/time/dHash
  match) before new clustering. A second follow-up addressed remaining copies
  after a fresh copy: cluster membership is checked against the fixed cluster
  anchor, but only the kept frame's hash was persisted, so a member similar to
  the anchor but not the kept frame failed rerun matching. Schema v4 persists
  `anchor_hash` and anchor matching prefers it (falling back to
  `perceptual_hash` for legacy rows), which generalizes to arbitrary cluster
  sizes. Added regression tests for inferred burst reruns (runs 2–3),
  explicit-ID legacy backfill + similar mtime reruns, a 3-frame hash chain, and
  a 10-frame cluster; destination and counters are stable and 0 files transfer
  on reruns.
- **Reporting/CLI/config:** `[burst]`/`[similar]` skip lines, `Bursts:` and
  `Similar:` summary counters, skip-level report filtering; `skip_bursts`
  (boolean, default true), `burst_window_seconds` (default 2), `burst_threshold`
  (default 12) config keys; `--skip-bursts`/`--keep-bursts`, `--burst-window`,
  `--burst-threshold`; verbose on by default, `-q/--quiet`, `-v/--verbose`
  retained (conflicts with `--quiet`).
- **Fixtures/tests:** `probe/burst/` (real ExifTool/ffmpeg fixtures for
  explicit-ID, inferred-similar, dissimilar, far-time, mtime-similar),
  generated by `probe/generate_burst_fixtures.py`; textured section-8
  fixtures for perceptual separation. Unit tests cover explicit ID priority,
  camera/window/similarity/leader clustering, quality selection, similar
  classification, duplicate precedence, skip-bursts disable, persisted
  features and schema migration. Real-CLI integration tests: 3 in
  `tests/burst_detection.rs` plus the updated `real_formats` (`--keep-bursts`)
  and section-8 suites.
- **Calibration scope (limitation):** synthetic checks confirm the chosen
  starting values (`similar_a` vs `similar_b` dHash distance 0; `dissimilar`
  distance 22 > 12; `far_time` outside the 2 s window; a 3-hop chain rejected
  at distance 13). No large labelled real-world burst corpus was available to
  derive precision/recall curves; thresholds remain configurable and should be
  calibrated on real collections. HEIC/HEIF/DNG visual inference depends on
  ExifTool exposing an embedded preview/thumbnail; without one those files can
  still group by explicit burst ID or exact content duplicate.

## Best-shot selection extension (2026-12-24)

Owner decisions: no separate `burst scan`; **basic mode on by default**
(`--best-shot off` restores the legacy quality heuristic); best shot
automatically changes the kept frame and logs ranking/reasons for later review;
existing destination anchors win on reruns (manual destination replacements
are reconciled into the index); no `--keep-best N`; smart assets are bundled in
the release with no model manager or runtime download; only minimal
redistributable modules are bundled.

Implemented:

- **Basic engine (`bestshot.rs`):** deterministic pure-Rust analysis of decoded
  images (max 512 px luma): Laplacian sharpness, Tenengrad gradient energy,
  directional balance, exposure with highlight/shadow clipping, flat-region
  noise and resolution; monotonic fallback to stored visual quality when no
  image is available. Profiles `auto`/`portrait`/`group`; config keys
  `best_shot`/`best_shot_profile` and flags `--best-shot`/`--best-shot-profile`
  (off/basic/smart and auto/portrait/group), with invalid values failing exit 2.
- **Smart engine (`smartshot.rs`):** embedded YuNet face detector (MIT,
  `face_detection_yunet_2023mar.onnx`), embedded MediaPipe Face Mesh 468
  landmarks (Apache-2.0, `face_mesh_Nx3x192x192.onnx`) and statically linked
  ONNX Runtime (MIT, telemetry disabled) via `ort` 2.0.0-rc.15. YuNet detects
  faces (640×640 letterbox, BGR 0..255, NMS); Face Mesh runs on a rotated
  1.5× square crop to produce EAR eye openness, MAR/mouth-width expression
  geometry, roll/yaw orientation, visibility confidence, crop Laplacian
  sharpness and per-face landmark-bounded exposure. Primary faces filter tiny
  background faces; `group` uses 50% average + 35% worst primary face + 15%
  technical score, single-face uses 85% face + 15% technical. **v2 follow-up**
  (real 3-face group UAT): face weights are 20% sharpness, 25% eyes, 20% mouth,
  10% visibility, 10% per-face exposure, 15% orientation; multi-face frames
  apply `-8 × (away primary faces / primary faces)` group-gaze penalty; plain/log
  line appends selected-frame `faces=[...]` and JSON ranked entries include a
  `faces` array of per-face breakdowns. Replay on the UAT group now selects the
  all-facing-camera frame 75.95 over 72.43 (previously 76.1 vs 77.9).
  No confident face or analysis error falls back to basic with an explicit
  reason.
- **Engine/CLI/reporting:** selection happens during burst group marking before
  copy; lower-ranked frames stay `[burst]`/`[similar]` (never duplicates). New
  additive `EventSink::on_best_shot` emits a `BEST-SHOT` plain line (suppressed
  by `--quiet`), NDJSON `best_shot` event (mode/profile/model/selected/target/
  ranked scores/confidence/reasons), log-file line at info level and TUI green
  `BEST-SHOT` activity row.
- **Bundled size:** release binary grew from ~6.2 MB to ~35 MB (≈29 MB
  increase, under the 75 MB target); models + licenses live in
  `crates/pixmov-core/models/`; `THIRD_PARTY_NOTICES.md` records sources,
  hashes and licenses. Build-time `ort-sys` downloads the pinned ONNX Runtime
  static library; runtime analysis makes zero network calls (telemetry off).
- **Tests:** 9 `bestshot` unit tests, 10 `smartshot` tests (including embedded
  model load/blank fallback, real public-domain portrait face detection, and
  the NASA group photo multiple-face path), engine default-basic vs off and
  smart fallback tests, CLI unit tests for flags/config/reporting, and 3
  compiled-binary integration tests in `tests/bestshot.rs`. Public-domain/CC0
  samples and attribution are under `probe/bestshot/samples/`.
- **Demo evidence (real public-domain portrait, 3-frame burst with
  sharp/blur/overexposed variants):**
  `BEST-SHOT mode=smart profile=auto model=smart-face-v1 selected=sharp.jpg
  target=2017/08_Aug/2017-08-22/2017-08-22 10.00.00.jpg score=81.6
  confidence=0.46 ranking=[sharp.jpg=81.6, bright.jpg=77.0, blur.jpg=60.8]
  reasons=[face analysis: 1 face(s); smiling; top-ranked of 3 frame(s) in
  group]`
  Group photo (NASA Group 21): 8 faces detected, sharp frame selected at 76.2
  vs 61.8/56.4 with reason `group score balances average and worst primary
  subject`.
- **Benchmark (`bestshot-benchmark.txt`, `probe/bestshot/benchmark_bestshot.py`):**
  10-frame single burst, 11.25 MP JPEGs (3000×3750), 5 runs each on the local
  Mac mini (Apple Silicon macos 27.3.1): basic median **1.76 s** (p95 1.87 s,
  peak RSS 90.8 MB); smart median **2.66 s** (p95 2.78 s, peak RSS 187.7 MB)
  with 1 face detected and correct sharp frame selection. Targets: <3 s median,
  <6 s p95, <500 MB extra memory — met on this hardware.
- **Known limitations:** no persisted inference cache across runs (the <100 ms
  cached-analysis target is not yet implemented); no cross-frame subject
  identity tracking yet (per-image primary-face aggregation); smart mode was
  benchmarked/validated on macOS arm64 only; expression/eye thresholds are
  starting heuristics not calibrated on a labelled real-world expression
  corpus. License/redistribution evidence is recorded in
  `THIRD_PARTY_NOTICES.md`; public-domain sample photographs are attribution-
  tracked in `probe/bestshot/samples/SOURCES.md`.

## Move mode extension (2026-12-25)

Owner-approved contract: `--mode copy|move` / config `mode` (default `copy`);
distinct `MOVE`/`PLAN MOVE` reporting and `moved`/`would_move` counters; delete
each source only after verified publish and destination directory sync; leave
all skipped/failed sources and directories untouched; source delete failure or
source-changed-before-delete reports `Moved` + a run error and exits 1; dry run
reports `WouldMove` and deletes nothing; TUI header/stats/completion show move
mode.

Implemented:

- **Core (`engine.rs`, `config.rs`, `report.rs`):** `OperationMode`
  Copy/Move configuration and CLI plumbing; `ItemStatus::Moved`/`WouldMove`
  with `MOVE`/`PLAN MOVE` lines, JSON statuses `move`/`would_move`, and
  transfer-level filtering; `moved`/`would_move` counters with arithmetic and
  shared bytes (`bytes_transferred`/`bytes_planned`); `RunSummary.operation`
  and a move-only `<Moved: N  Would move: N>` summary line while copy output is
  byte-identical to previous releases.
- **Safe move path:** after the existing staged copy, digest verification,
  no-clobber publish and destination directory sync, `verify_and_remove_source`
  rechecks the source signature, removes only the exact source file, and syncs
  the source parent directory. Failure codes: `SOURCE_DELETE_FAILED`,
  `SOURCE_CHANGED_BEFORE_DELETE`, `SOURCE_SYNC_FAILED`; the verified
  destination copy is kept and source remains when deletion is refused/changed.
  Move never uses rename and never removes directories.
- **Skipped items:** duplicates, bursts/similars, unsupported, missing-date,
  special and failed items retain source files and existing logs. Move composes
  with best-shot so only the kept transferred frame is moved.
- **Reporting/TUI:** JSON start/summary `operation` plus moved/would_move
  counters; plain summary move line; TUI header `COPY`/`MOVE`, stats card
  `Moved`/`Would move` (and `Bytes moved`), activity `MOVE`/`PLAN MOVE`, and
  completion grid moved/would-move counts.
- **Tests (adds 25 tests):** 6 engine move tests (success, dry-run,
  duplicate/burst skip retention, delete failure exit 1 with run error, changed
  source helper), report/config/CLI/JSON/TUI unit tests for statuses, counters,
  operation, headers/stats/completion, and 5 compiled-binary integration tests
  in `tests/move_mode.rs` (real move, dry-run spellings, JSON contract, config +
  invalid mode, read-only parent delete failure). Integration test read-only
  failure restores permissions before cleanup. Evidence: `gates.txt`,
  `coverage-gate.txt`, `coverage-summary.txt`, `tui-smoke.txt`,
  `idempotency-smoke.txt`, and the plain dry-run/real demo output/screenshot
  `move-demo.txt`/`move-demo.png` showing `PLAN MOVE`/`MOVE`, burst-skipped
  source retained, moved source removed and move summary counters.

## Clean-source-duplicates follow-up (2026-12-25)

Owner-requested opt-in flag `--clean-source-duplicates` (config
`clean_source_duplicates = false`) for the case where sources were copied in a
previous run and a subsequent move run skips them as duplicates (normal skipped
duplicates remain in source by contract).

- **Core:** duplicate source cleanup uses fresh duplicate revalidation at
  execution time (including duplicates originally found in photo planning via
  fresh signature + `check_duplicate`), then `verify_and_remove_source`
  (signature recheck, exact source unlink, source parent sync). Only verified
  duplicates are removed; burst/similar/unsupported/missing-date/special/failed
  sources stay untouched. Delete/revalidation failures keep source, emit normal
  `Duplicate` plus `RUN ERROR [SOURCE_DELETE_FAILED]` /
  `[SOURCE_CHANGED_BEFORE_DELETE]` / `[SOURCE_SYNC_FAILED]`, exit 1.
- **Reporting:** `DuplicateRemoved` / `WouldRemoveDuplicate` statuses with
  `REMOVE-DUPLICATE` / `PLAN REMOVE-DUPLICATE` lines, JSON `duplicate_removed` /
  `would_remove_duplicate`, TUI `REMOVE-DUP` / `PLAN REM-DUP` (Duplicate
  category), counters `duplicates_removed` / `would_remove_duplicate` as
  subcounters of `duplicates`; plain summary adds
  `Duplicates removed: N  Would remove: M` only when nonzero. Dry-run reports
  `WouldRemoveDuplicate` and deletes nothing.
- **Tests:** 5 engine tests (within-run cleanup, keep-bursts/process_media path,
  dry-run, burst-skip retention, unix delete-failure), config/CLI/JSON/TUI unit
  tests, and 3 compiled-binary integration tests in `tests/clean_duplicates.rs`
  (same-run duplicate cleanup, rerun after copy with `--mode move
  --clean-source-duplicates`, dry-run planning). Evidence: `gates.txt`,
  `coverage-summary.txt`, `tui-smoke.txt`, `idempotency-smoke.txt`.

## AVI format support follow-up (2026-12-25)

Added `.avi` as a supported video extension: classification, `AVI` file-type
validation, ExifTool `-RIFF:DateCreated` extraction, and video date precedence
fallback after QuickTime fields. RIFF dates use provenance
`riff-datecreated` (including unzoned AVI dates; no host-timezone conversion).
`probe/generate_fixtures.py` now creates `probe/fixtures/video_riff.avi`
(ffmpeg AVI with metadata date `2012-09-09T07:36:11`); `real_formats.rs`
imports it as `2012/09/2012-09-09 07.36.11.avi [riff-datecreated]` and verifies
byte-exact copies, 20 scanned/19 imported/1 missing-date, and rerun duplicate
counts. Unit tests cover classification, validation, JSON mapping,
`-RIFF:DateCreated` request, RIFF fallback/placeholder handling and engine
`raw_for` AVI wiring. README/`--help` media lists updated.

## Legacy formats and GIF follow-up (2026-12-26)

Added support for legacy phone/older video containers and GIF photos:

- **Photos:** added `gif` (image crate `gif` feature enabled for visual
  features/best-shot decoding; ExifTool FileType GIF validation; no embedded
  date falls back to `missing_date` policy).
- **Videos:** added `3gp`, `3g2`, `mpg`, `mpeg`, `wmv`, `flv`, `mkv` with
  ExifTool FileType validation (`3GP`, `3G2`, `MPEG`, `WMV`, `FLV`, `MKV`).
- **Dates:** 3GP/3G2 use existing QuickTime `CreateDate` (`quicktime-unzoned`);
  AVI RIFF `DateCreated` (`riff-datecreated`); WMV `ASF:CreationDate`
  (`asf-creationdate`); MKV `Info:DateTimeOriginal`
  (`matroska-datetimeoriginal`). MPEG-PS/MPEG and FLV have no embedded date in
  ExifTool probes and use the configured `missing_date` fallback; GIF photos
  likewise use mtime fallback when no EXIF/XMP date exists.
- **Fixtures/tests:** `generate_fixtures.py`/`probe/fixtures` add
  `photo_gif.gif`, `video_3gp.3gp`, `video_3g2.3g2`, `video_mpeg.mpg/.mpeg`,
  `video_wmv.wmv`, `video_flv.flv`, `video_mkv.mkv`. Real-format test now
  covers 28 scanned/23 transferred (5 missing-date skips) and rerun duplicate
  counts; new `legacy_formats.rs` pins mtimes and verifies MPEG/FLV/GIF copy
  via `mtime-utc` (and documents that the identical `.mpg`/`.mpeg` fixtures
  trigger duplicate detection in one run). Unit tests cover classification,
  validation, ExifTool JSON mapping/args, ASF/Matroska/RIFF precedence and
  placeholder fallback; help/README updated.

## TUI throughput chart width follow-up (2026-12-26)

The TUI throughput sparkline previously passed 60 bucket values directly to
Ratatui's `Sparkline`, which renders one bar per column, so on terminals wider
than 60 columns the 60-second series stopped mid-chart while `Now` remained at
the far right. `TuiApp::chart_values_for_width(width)` now resamples the 60
buckets to the actual chart width (repeating/interpolating on wide terminals,
max-aggregating adjacent buckets on narrow terminals; oldest left, newest
right). Added model tests and a 100×35 render test asserting bar glyphs reach
both edges of the chart.

## TUI per-filter activity retention follow-up (2026-12-26)

The TUI activity log is bounded to 2,000 entries, so entries logged earlier in
a long run were evicted by later activity even though cumulative counters
remained nonzero; filtering to a category whose entries had been evicted then
showed an empty list. Every filter (`Copied`, `Duplicates`, `Bursts`,
`Similars`, `Skipped`, `Errors`) now retains its own bounded lane
(`FILTER_CAPACITY = 2000`) that activity in other categories cannot evict;
`All` still reads the recent combined activity log, and the errors-only toggle
reads the `Errors` lane. Added model tests for eviction survival in every lane,
bounded retention, and reverse-direction survival plus render tests proving
retained errors and duplicates still display after more than 2,000 later
entries.

## Unit-only coverage breakdown

Command: `cargo llvm-cov clean --workspace && cargo llvm-cov --workspace --lib
--bins --fail-under-lines 90` (exit 0; full output `coverage-gate.txt`,
summary `coverage-summary.txt`). Integration tests do not contribute.

| File | Lines covered / total | Line % | Region % | Function % |
| --- | ---: | ---: | ---: | ---: |
| pixmov-cli/src/json.rs | 591 / 605 | 97.69% | 95.16% | 93.55% |
| pixmov-cli/src/main.rs | 1625 / 1688 | 96.27% | 94.69% | 90.16% |
| pixmov-cli/src/tui/model.rs | 1147 / 1180 | 97.20% | 97.36% | 97.56% |
| pixmov-cli/src/tui/render.rs | 1236 / 1287 | 96.04% | 95.79% | 100.00% |
| pixmov-cli/src/tui/run.rs | 268 / 435 | 61.61% | 64.89% | 45.00% |
| pixmov-core/src/bestshot.rs | 343 / 351 | 97.72% | 98.60% | 100.00% |
| pixmov-core/src/burst.rs | 340 / 350 | 97.14% | 98.06% | 100.00% |
| pixmov-core/src/config.rs | 1039 / 1040 | 99.90% | 99.92% | 100.00% |
| pixmov-core/src/duplicate.rs | 574 / 619 | 92.73% | 90.39% | 83.87% |
| pixmov-core/src/engine.rs | 3726 / 4380 | 85.07% | 88.96% | 90.87% |
| pixmov-core/src/index.rs | 2050 / 2092 | 97.99% | 91.31% | 97.12% |
| pixmov-core/src/lib.rs | 7 / 7 | 100.00% | 100.00% | 100.00% |
| pixmov-core/src/metadata.rs | 1215 / 1257 | 96.66% | 96.81% | 92.78% |
| pixmov-core/src/report.rs | 898 / 898 | 100.00% | 100.00% | 100.00% |
| pixmov-core/src/scan.rs | 248 / 253 | 98.02% | 97.44% | 91.30% |
| pixmov-core/src/smartshot.rs | 724 / 827 | 87.55% | 91.07% | 69.66% |
| pixmov-core/src/template.rs | 287 / 294 | 97.62% | 98.44% | 100.00% |
| pixmov-core/src/transfer.rs | 504 / 529 | 95.27% | 95.02% | 95.12% |
| **Core crate total** | **11955 / 12897** | **92.70%** | **93.04%** | **92.36%** |
| **CLI crate total** | **4867 / 5195** | **93.69%** | **93.08%** | **88.77%** |
| **Workspace total** | **16822 / 18092** | **92.98%** | **93.05%** | **91.51%** |

Presentation extension coverage note: `tui/run.rs` is 61.43% because the real
alternate-screen/PTY event loop and terminal guard paths are exercised by the
PTY smoke script rather than unit tests; the CLI crate still clears the 90%
per-crate line threshold (93.69%) and the workspace gate (92.98%).
`smartshot.rs` is 87.55% lines; remaining uncovered lines are defensive ONNX
load/error branches and geometry fallback paths, while real portrait/group
inference paths are covered by the public-domain sample tests.

No production file is excluded. Uncovered-line review: `engine.rs` is the
lowest at 85.07%; its remaining uncovered lines are defensive error/race arcs
(setup failure combinations, sink failures after specific branches, rare
publish-collision/candidate-change combinations, template/provider failure
variants, planning failure fallbacks). Other core modules are 85–100%
line-covered; workspace aggregate exceeds the 90% gate by 2.98 points. Full
per-line data is in the HTML report.

## E3 benchmark summary (`benchmark.txt`)

Synthetic setup: 100,000 nested destination media files (468 bytes each,
unique bytes) plus a 64 MiB (67,108,864-byte) valid MP4 video with QuickTime
capture metadata; 100 seeds/1000 files per folder. Physical media throughput is
represented by the 64 MiB video; the 100k-file phases isolate scan/index/SQL
scalability. Peak RSS measured with `/usr/bin/time -l`; all invariants PASS.

| Phase | Elapsed | Peak RSS | Dest. paths inspected | Digest reuse / computed | Dest. hash bytes | Source preflight bytes | Strict bytes | Copy verify bytes | Copied bytes | Index bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold (fresh 100k scan, no index) | 0.873s | 31.80 MB | 100,000 | 0 / 0 | 0 | 0 | 0 | 67,108,864 | 67,108,864 | 13,459,456 |
| Populate digests (match size 468) | 6.351s | 33.86 MB | 100,001 | 1 / 100,000 | 46,800,000 | 936 | 0 | 468 | 468 | 21,204,992 |
| Warm default duplicate | 0.291s | 27.78 MB | 100,002 | 100,002 / 0 | 0 | 67,108,864 | 0 | 0 | 0 | 21,204,992 |
| Warm strict duplicate | 0.296s | 27.78 MB | 100,002 | 100,002 / 0 | 0 | 67,108,864 | 67,108,864 | 0 | 0 | 21,204,992 |

All read-budget invariants PASS on this rerun; timings vary with host disk/CPU
load (see `benchmark.txt` for the authoritative per-run logs).
Cold lookup stops at first valid match (duplicate tests); the digest population
run hashed all 100,000 uncached same-size candidates once and cached them;
warm default duplicate lookup read zero destination payload bytes, strict mode
read only the matched 64 MiB file, and peak RSS stayed ≤33.5 MB while copying
and re-reading a 64 MiB file (64 KiB streaming buffers).

## Validation artifacts

- `evidence/pm-01a/`: versions, SHA-256 immutability checks, full ExifTool JSON
  matrix, timezone comparisons, filesystem probe, FINDINGS.md.
- `evidence/pm-01e/gates.txt`: full fmt, clippy, test, release build and help
  command output with exit codes.
- `evidence/pm-01e/smoke-transcript.txt`: release binary worked-scenario run,
  generated report, before/after tree, idempotent rerun, dry-run unchanged
  proof and help excerpt.
- `evidence/pm-01e/coverage-gate.txt`, `coverage-summary.txt`: full coverage
  gate output and per-file summary (HTML at `target/llvm-cov/html`).
- `evidence/pm-01e/benchmark.txt`: benchmark report and logs.
- `evidence/pm-01e/tui-smoke.txt`: PTY TUI dashboard dry-run, terminal
  restoration/summary scrollback and `q` cancellation (exit 130) transcript.
- `evidence/pm-01e/tui-benchmark.txt`: plain vs TUI wall/CPU/RSS/throughput
  overhead under a real PTY.
- `evidence/pm-01e/readme-examples.txt`: compiled release binary output for the
  documented `--folder-format`/`--file-format`, `pixmov.conf` + `--log-level
  issues`, `--template` and `--missing-date mtime` examples (`probe/verify_examples.sh`).
- `probe/`: reproducible fixture generators (`generate_fixtures.py`,
  `generate_section8.py`), probe runner, gate script, example verifier,
  benchmark script.
- Fixtures: `probe/fixtures/` (22 real synthetic containers, all formats and
  date edge cases) and `probe/section8/` (exact section-8 scenario).

## Known limitations / notes

- Scope is copy-only sequential macOS Apple Silicon processing as defined in
  the plan; Pixierge integration, move/delete/sync, parallelism, additional
  formats/filesystems and native metadata parsing are deliberately out of scope.
- Concurrent external changes during a run and ancestor/descendant concurrent
  destination runs are outside the supported consistency model; publication
  remains no-clobber and interrupted index updates are recovered on retry.
- Report headers emit the bare mode line `real` or `dry-run` under
  `Pixmov report` (documented in README); all counters and diagnostics are
  unchanged.
- `.DS_Store` files may appear in probe directories from Finder; tests ignore
  them and fixture copies skip them (they are git-ignored).
- The plan and evidence are tracked in the local repository per owner choice;
  nothing has been pushed.
