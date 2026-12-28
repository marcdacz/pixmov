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

With the COV-02 through COV-09 work implemented, unit production coverage is
6,637 / 7,710 lines (86.08%), 302 covered production lines short of the 90%
gate (3.92 percentage points). Full workspace coverage is 6,709 / 7,710
(87.02%), 230 lines short (2.98 percentage points). The largest unit gaps are
`engine.rs` (592 uncovered), `tui/run.rs` (127), `main.rs` (49),
`smartshot.rs` (48) and `duplicate.rs` (41). The 90% production unit gate
still fails: the unit gate command exits 1 and reports the exact 302-line
deficit pending further cases. Pass `--branch` on a nightly toolchain to
print experimental branch outcomes (informational only, not gated); the
bundled `cargo-llvm-cov` rejects `--branch` on stable. The coverage commands
require `cargo-llvm-cov` and matching LLVM tools (`rustup component add
llvm-tools-preview`).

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
