# Tests, coverage and validation

[Documentation index](README.md) · [Pixmov](../README.md)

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
the synthetic fixtures under `fixtures/formats/`, `fixtures/bursts/`, and
`fixtures/worked_import/` (regenerate them with `python3 fixtures/generate_formats.py`,
`python3 fixtures/generate_bursts.py` and `python3 fixtures/generate_worked_import.py`;
requires `ffmpeg`, macOS `sips` and `exiftool`). The smart best-shot sample tests
also read the public-domain/CC0 photographs under `fixtures/bestshot/`.

Optional benchmarks and smoke checks print their results to stdout:

```sh
# 100,000-file destination index + 64 MiB video benchmark (add --output PATH to save)
python3 scripts/benchmark.py

# Plain vs TUI presentation overhead in a real PTY
python3 scripts/benchmark_tui.py

# TUI rendering, terminal restoration and q cancellation under a PTY
python3 scripts/tui_smoke.py

# Two consecutive real imports; the second must transfer nothing
python3 scripts/idempotency_smoke.py

# Basic vs smart best-shot timing/RSS on a 10-frame 11.25 MP burst
python3 scripts/bestshot/benchmark_bestshot.py

# Self-contained best-shot evaluation with logs (dry-run default; TUI if TTY,
# otherwise JSON). Logs go to DESTINATION/pixmov-logs unless LOG_DIR is given.
scripts/bestshot/run_eval.sh /path/to/source /path/to/destination
# Real import variant: scripts/bestshot/run_eval.sh --real SOURCE DESTINATION
```

Unit tests cover the TUI event reducer/model (counters, progress/ETA,
throughput buckets, filters, scrolling, keys, cancellation, bounded activity),
the JSON/NDJSON sink, and ratatui rendering via `TestBackend` including small
terminal sizes and the help overlay; the CLI tests cover output-mode selection,
non-TTY TUI fallback and invalid mode handling.

---
[Documentation index](README.md) · [Pixmov](../README.md)
