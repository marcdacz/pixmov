# Pixmov PM-01 implementation evidence

Implementation revision: `d08b635` (code, tests, docs and validation tooling).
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

Commands: `cargo test --workspace` (all pass, 187 tests total):

- `pixmov-core` unit tests: 166
- `pixmov-cli` unit tests: 8
- Integration tests against the compiled binary (real ExifTool + synthetic
  fixtures): 13
  - `cli_contract.rs` 3, `cli_interrupt.rs` 1, `cli_lock_recovery.rs` 2,
    `real_formats.rs` 1, `real_timezone.rs` 1, `section8_failure.rs` 1,
    `section8_flow.rs` 1, `section8_levels.rs` 3

## Unit-only coverage breakdown

Command: `cargo llvm-cov clean --workspace && cargo llvm-cov --workspace --lib
--bins --fail-under-lines 90` (exit 0; full output `coverage-gate.txt`,
summary `coverage-summary.txt`). Integration tests do not contribute.

| File | Lines covered / total | Line % | Region % | Function % |
| --- | ---: | ---: | ---: | ---: |
| pixmov-cli/src/main.rs | 726 / 771 | 94.16% | 91.97% | 86.84% |
| pixmov-core/src/config.rs | 468 / 469 | 99.79% | 99.82% | 100.00% |
| pixmov-core/src/duplicate.rs | 574 / 619 | 92.73% | 90.39% | 83.87% |
| pixmov-core/src/engine.rs | 1499 / 1846 | 81.20% | 86.48% | 83.65% |
| pixmov-core/src/index.rs | 1311 / 1344 | 97.54% | 91.65% | 97.03% |
| pixmov-core/src/lib.rs | 7 / 7 | 100.00% | 100.00% | 100.00% |
| pixmov-core/src/metadata.rs | 738 / 764 | 96.60% | 96.18% | 94.44% |
| pixmov-core/src/report.rs | 449 / 449 | 100.00% | 100.00% | 100.00% |
| pixmov-core/src/scan.rs | 248 / 253 | 98.02% | 97.44% | 91.30% |
| pixmov-core/src/template.rs | 287 / 294 | 97.62% | 98.44% | 100.00% |
| pixmov-core/src/transfer.rs | 504 / 529 | 95.27% | 95.02% | 95.12% |
| **Core crate total** | **6085 / 6574** | **92.56%** | **92.51%** | **93.22%** |
| **CLI crate total** | **726 / 771** | **94.16%** | **91.97%** | **86.84%** |
| **Workspace total** | **6811 / 7345** | **92.73%** | **92.46%** | **92.76%** |

No production file is excluded. Uncovered-line review: `engine.rs` is the
lowest at 81.20%; its remaining uncovered lines are defensive error/race arcs
(setup failure combinations, sink failures after specific branches, rare
publish-collision/candidate-change combinations, template/provider failure
variants). Other modules are 92.7–100% line-covered, and the aggregate exceeds
the 90% gate by 2.73 points. Full per-line data is in the HTML report.

## E3 benchmark summary (`benchmark.txt`)

Synthetic setup: 100,000 nested destination media files (468 bytes each,
unique bytes) plus a 64 MiB (67,108,864-byte) valid MP4 video with QuickTime
capture metadata; 100 seeds/1000 files per folder. Physical media throughput is
represented by the 64 MiB video; the 100k-file phases isolate scan/index/SQL
scalability. Peak RSS measured with `/usr/bin/time -l`; all invariants PASS.

| Phase | Elapsed | Peak RSS | Dest. paths inspected | Digest reuse / computed | Dest. hash bytes | Source preflight bytes | Strict bytes | Copy verify bytes | Copied bytes | Index bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold (fresh 100k scan, no index) | 0.446s | 31.50 MB | 100,000 | 0 / 0 | 0 | 0 | 0 | 67,108,864 | 67,108,864 | 12,439,552 |
| Populate digests (match size 468) | 5.859s | 33.52 MB | 100,001 | 1 / 100,000 | 46,800,000 | 468 | 0 | 468 | 468 | 20,410,368 |
| Warm default duplicate | 0.303s | 27.48 MB | 100,002 | 100,002 / 0 | 0 | 67,108,864 | 0 | 0 | 0 | 20,410,368 |
| Warm strict duplicate | 0.307s | 27.53 MB | 100,002 | 100,002 / 0 | 0 | 67,108,864 | 67,108,864 | 0 | 0 | 20,410,368 |

Destination scan throughput: ~224,000 files/s cold, ~330,000 files/s warm.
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
