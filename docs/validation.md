# Tests, coverage and validation

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Full checks

```sh
source "$HOME/.cargo/env"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

## Coverage

The raw LLVM summary below includes inline test code. It is useful for
experimenting with the annotated HTML report but is not the production gate.

```sh
cargo llvm-cov clean --workspace
cargo llvm-cov --workspace --lib --bins --fail-under-lines 90
cargo llvm-cov report --html
```

Production line coverage excludes inline test items (`#[cfg(test)]` and
`#[test]` items found from Rust source item boundaries) and reports per-file
and overall counts, toolchain versions and branch instrumentation state. The
script cross-checks every LCOV line against LLVM's annotated text report; it
fails if profile data is missing, production counts are empty or the annotated
lines disagree. Repeatable commands:

```sh
cargo llvm-cov clean --workspace
python3 scripts/coverage_production.py --mode unit --fail-under-lines 90
python3 scripts/coverage_production.py --mode workspace
python3 -m unittest discover -s scripts/tests
```

With the COV-10 through COV-14 refactoring work completed on top of COV-17
and COV-18, the 90% production unit gate passes: unit production coverage is
7,335 / 8,118 lines (90.35%), and the unit gate command exits 0, printing
`Production line gate (90.00%): PASS`. Full workspace coverage is 7,374 /
8,118 (90.84%) and also passes the 90% gate. The raw LLVM summary including
inline tests is 22,286 / 23,400 (95.24%) unit and 22,325 / 23,400 (95.41%)
workspace. The workspace annotated LLVM cross-check verified all 23,059
instrumented lines. The Python script tests under `scripts/tests` pass (14
tests). Pass `--branch` on a nightly toolchain to print experimental branch
outcomes (informational only, not gated); the bundled `cargo-llvm-cov`
rejects `--branch` on stable. The coverage commands require `cargo-llvm-cov`
and matching LLVM tools (`rustup component add llvm-tools-preview`).

- Unit tests live inside the core/CLI modules and run deterministically without
  ExifTool. They cover the TUI reducer/model (counters, progress/ETA, throughput
  buckets, filters, scrolling, keys, cancellation, bounded activity), the
  JSON/NDJSON sink, ratatui rendering via `TestBackend` including small terminal
  sizes and help overlay, output-mode selection, non-TTY fallback and invalid
  mode handling.
- Integration tests under `crates/pixmov-cli/tests/` invoke the compiled binary
  and require ExifTool plus the checked-in fixtures under `fixtures/formats/`,
  `fixtures/bursts/`, and `fixtures/worked_import/`. `reclassify.rs` covers
  mislabeled/unknown extensions, cross-kind formats, AppleDouble sidecars, and
  `--no-reclassify` strict behavior; AppleDouble and other obvious OS
  sidecar/junk source names (`._*`, `.DS_Store`, `Thumbs.db`, `desktop.ini`,
  `.localized`) are ignored during scans and never become import items. RAW
  support is covered by metadata and preview-tag unit tests.
  `raw_formats.rs` validates a committed representative
  subset of real CC0 samples (NEF, CR2, CR3, ARW, RAF) under
  `fixtures/raw/subset/`, plus any additional CC0 samples present in the
  git-ignored `fixtures/raw/` directory; fetch the full set with
  `scripts/fetch_raw_samples.sh` (about 340 MB). FAT32 and exFAT behavior is
  additionally validated end to end on real mounted volumes by
  `scripts/validate_filesystems.py` (see Filesystem validation below).

## Continuous integration

`.github/workflows/ci.yml` defines a `CI` workflow with top-level
`permissions: contents: read` and no secrets. It triggers on pull
requests, pushes to `main` and manual `workflow_dispatch` runs, and has
three jobs:

- **format** on `ubuntu-24.04` (15 minute timeout): Rust 1.100.1 with
  `rustfmt`, then `cargo fmt --all -- --check`.
- **test** on a `fail-fast: false` matrix of `macos-15` (arm64),
  `ubuntu-24.04` (x86-64) and `windows-2022` (x86-64), 45 minute
  timeout: checkout, Rust 1.100.1 with `rustfmt` and `clippy`,
  `Swatinem/rust-cache@v2`, runner OS/architecture/commit logging,
  ExifTool installed per OS and verified with `exiftool -ver` (`brew
  install exiftool` on macOS; the official ExifTool 13.68 built from the
  GitHub tag archive with `make`/`perl` on Linux, because Ubuntu's apt
  12.76 fails the Matroska fixture expectations; `choco install exiftool
  -y` on Windows). Each job runs `cargo clippy --locked --workspace
  --all-targets -- -D warnings`, `cargo test --locked --workspace`,
  `cargo build --locked --workspace --release`, the TUI smoke
  `python3 scripts/tui_smoke.py --output target/tui-smoke.txt` on macOS
  and Linux, the Windows console test step `cargo test --locked -p
  pixmov-cli --bin pixmov tui::run::tests::test_backend` (TestBackend
  render loop, since the POSIX PTY smoke has no Windows equivalent), Set
  up Python via `actions/setup-python@v5` (before the filesystem validation
  steps below), then per-platform FAT32/exFAT validation on real volumes:
  macOS creates and attaches 128 MB `hdiutil` FAT32 and exFAT disk images
  and runs `python3 scripts/validate_filesystems.py`; Linux apt-installs
  `dosfstools` and `exfatprogs`, formats 128 MB `mkfs.vfat`/`mkfs.exfat`
  images, loop-mounts them with the runner uid/gid and runs
  `scripts/validate_filesystems.py --mounted-dir <MOUNT> --filesystem
  <fat32|exfat>`; Windows creates FAT32 and exFAT VHD volumes with
  `diskpart` and runs the same scenario suite via
  `scripts/validate_filesystems_windows.ps1`. Then the platform test
  inventory check `python3 scripts/check_platform_test_inventory.py`
  against the checked-in `scripts/platform_test_exclusions.json` (expected
  counts unix 502 / windows 501; 5 explicit exclusions: 3 Unix-only and 2
  Windows-only, each with a reason). Failures on every platform stay
  visible (no `continue-on-error`).
- **coverage** on `macos-15` (60 minute timeout): Rust 1.100.1 with
  `llvm-tools-preview`, `cargo-llvm-cov` pinned to 0.9.4, ExifTool via
  Homebrew, toolchain version logging, `python3 -m unittest discover -s
  scripts/tests`, `cargo llvm-cov clean --workspace`, then the unit and
  workspace production gates via `python3 scripts/coverage_production.py`
  with `--fail-under-lines 90`, saving LCOV, annotated and transcript
  reports under `target/coverage/`. Branch coverage is not enabled
  (`--branch` is informational only). The reports are uploaded with
  `actions/upload-artifact@v4` as `coverage-reports-<commit-sha>` with
  14 day retention on every run (`if: always()`).

Local equivalents of the CI checks:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
cargo llvm-cov clean --workspace
python3 scripts/coverage_production.py --mode unit --fail-under-lines 90
python3 scripts/coverage_production.py --mode workspace
python3 -m unittest discover -s scripts/tests
python3 scripts/check_platform_test_inventory.py
python3 scripts/tui_smoke.py
python3 scripts/validate_filesystems.py --binary target/release/pixmov
```

On Windows, run the filesystem validation with
`pwsh -NoProfile -File scripts/validate_filesystems_windows.ps1 -Binary target/release/pixmov`
instead of the `validate_filesystems.py` line above.

Notes:

- Windows portability is implemented and validated by the Windows job.
  `scripts/tui_smoke.py` drives a POSIX PTY, so the PTY smoke remains
  Unix-only; Windows instead exercises native Ctrl-Break cancellation and
  the TestBackend render-loop tests. The workflow does not fake PTY
  behavior there. FAT32/exFAT filesystem validation runs on all three
  operating systems (macOS disk images, Linux loop-mounted images and
  Windows VHD volumes).
- COV-15 requires a pull request run with three passing native jobs (macOS,
  Ubuntu, Windows) plus the coverage job, and a demonstration of a
  disposable failing check. Current state: this has been demonstrated; a PR
  run with three passing native jobs plus coverage and the disposable
  failing check was observed. Record the run links and evidence separately.

## Filesystem validation

`scripts/validate_filesystems.py` validates the FAT32 and exFAT support work
end to end against a real mounted FAT32 or exFAT filesystem. On macOS it
creates two 128 MB `hdiutil` UDIF disk images (FAT32 and exFAT), attaches
them at private mount points, runs all 10 scenarios on both and always detaches
them again. The scenarios copy the `fixtures/worked_import/` card fixture to
the mounted destination, rerun duplicate detection, run a dry run that must
not create the destination, run move mode, import a source that lives on the
mounted filesystem with an AppleDouble-style `._*` sidecar, recover from a
corrupt index with `--rebuild-index`, resolve a case-insensitive collision in
favor of the preexisting file, run `--clean-source-duplicates`, import a
photo with a Unicode nested folder template while preserving mtime within
FAT32's 2-second timestamp granularity, and run in-place copy and move
publication (`--inplace`: target bytes match the source, copy mode preserves
the source while move mode removes it after verified publication, and no
`.pixmov-stage-*` leftovers remain). Every scenario also asserts that
preexisting files are never clobbered, published content stays byte-equal to
the source, and no `.pixmov-stage-*` staging files are left behind.

Commands:

```sh
# macOS: create and attach temporary FAT32 and exFAT disk images
python3 scripts/validate_filesystems.py --binary target/release/pixmov

# Mounted directory (Linux CI mounts mkfs.vfat/mkfs.exfat loop images with
# the runner uid/gid)
python3 scripts/validate_filesystems.py --binary target/release/pixmov \
  --mounted-dir <MOUNT> --filesystem <fat32|exfat>
```

On Windows the same scenario suite runs against `diskpart` VHD volumes via
`scripts/validate_filesystems_windows.ps1`:

```powershell
pwsh -NoProfile -File scripts/validate_filesystems_windows.ps1 -Binary target/release/pixmov
```

## Regenerating fixtures

```sh
python3 fixtures/generate_formats.py
python3 fixtures/generate_bursts.py
python3 fixtures/generate_worked_import.py
```

Generation requires `ffmpeg`, `sips` and `exiftool`. The smart best-shot
sample tests also read the public-domain/CC0 photographs under
`fixtures/bestshot/` (`fixtures/bestshot/SOURCES.md`).

## Optional benchmarks and smoke checks

| Command | Checks |
| --- | --- |
| `python3 scripts/benchmark.py` | 100,000-file destination index plus 64 MiB video; add `--output PATH` to save the report |
| `python3 scripts/benchmark_tui.py` | Plain vs TUI presentation overhead in a real PTY |
| `python3 scripts/tui_smoke.py` | TUI rendering, terminal restoration and `q` cancellation under a PTY; optional `--output PATH` |
| `python3 scripts/idempotency_smoke.py` | Two consecutive real imports; the second must transfer nothing |
| `python3 scripts/validate_filesystems.py` | FAT32/exFAT end-to-end validation on a mounted volume; macOS creates temporary disk images, other platforms need `--mounted-dir` and `--filesystem` |
| `pwsh -NoProfile -File scripts/validate_filesystems_windows.ps1 -Binary target/release/pixmov` | Windows diskpart VHD FAT32/exFAT volumes running the same scenario suite |
| `python3 scripts/bestshot/benchmark_bestshot.py` | Basic vs smart best-shot timing/RSS on a 10-frame 11.25 MP burst |
| `scripts/bestshot/run_eval.sh /path/to/source /path/to/destination` | Self-contained best-shot evaluation with logs under `DESTINATION/pixmov-logs`; add `--real` for a real import |

All scripts except `run_eval.sh` default to stdout output.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
