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
6,988 / 7,727 lines (90.44%), and the unit gate command exits 0, printing
`Production line gate (90.00%): PASS`. Full workspace coverage is 7,027 /
7,727 (90.94%) and also passes the 90% gate. The raw LLVM summary including
inline tests is 21,157 / 22,135 (95.58%) unit and 21,196 / 22,135 (95.76%)
workspace. The annotated LLVM cross-check verified all 21,805 instrumented
lines. Pass `--branch` on a nightly toolchain to print experimental branch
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
  `--no-reclassify` strict behavior. RAW support is covered by metadata and
  preview-tag unit tests. `raw_formats.rs` validates a committed representative
  subset of real CC0 samples (NEF, CR2, CR3, ARW, RAF) under
  `fixtures/raw/subset/`, plus any additional CC0 samples present in the
  git-ignored `fixtures/raw/` directory; fetch the full set with
  `scripts/fetch_raw_samples.sh` (about 340 MB).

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
  ExifTool installed per OS (`brew install exiftool` on macOS,
  `sudo apt-get install -y libimage-exiftool-perl` on Ubuntu,
  `choco install exiftool -y` on Windows) and verified with
  `exiftool -ver`. Each job runs `cargo clippy --locked --workspace
  --all-targets -- -D warnings`, `cargo test --locked --workspace`,
  `cargo build --locked --workspace --release`, a non-empty test
  inventory check via `cargo test --locked --workspace -- --list`, and
  `python3 scripts/tui_smoke.py --output target/tui-smoke.txt` on
  macOS and Linux. Windows failures stay visible (no `continue-on-error`).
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
python3 scripts/tui_smoke.py
```

Notes:

- The Windows job is expected to fail until the COV-16 portability work
  lands. `scripts/tui_smoke.py` drives a real PTY and has no Windows
  equivalent yet; the workflow does not fake console behavior there.
- COV-15 completion is not achieved by adding this workflow alone. It
  still requires pushing the branch or opening a pull request so GitHub
  runs the workflow, three passing native jobs (macOS, Ubuntu,
  Windows), and a demonstration of a failing check. Those steps need
  separate authorization.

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
| `python3 scripts/bestshot/benchmark_bestshot.py` | Basic vs smart best-shot timing/RSS on a 10-frame 11.25 MP burst |
| `scripts/bestshot/run_eval.sh /path/to/source /path/to/destination` | Self-contained best-shot evaluation with logs under `DESTINATION/pixmov-logs`; add `--real` for a real import |

All scripts except `run_eval.sh` default to stdout output.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
