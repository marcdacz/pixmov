# Pixmov project guide

Pixmov imports photos and videos from cards, libraries, or backups into
date-organized folders. It skips duplicates, can select best shots and detect
bursts, and keeps source originals intact by default.

This file holds project-specific context for coding agents. Development
workflow rules come from the session's loaded DevLoop and local instructions;
this file does not replace them. Keep personal routing, credentials, and local
model bindings out of this repository.

## Layout

- `crates/pixmov-core`: engine, metadata provider (ExifTool), media
  classification and reclassification, burst/best-shot analysis, duplicate
  index (SQLite), reporting, and transfer logic.
- `crates/pixmov-cli`: clap CLI, configuration, output modes, logging, and the
  ratatui TUI.
- `fixtures/`: checked-in synthetic fixtures plus a small committed CC0 camera
  RAW subset in `fixtures/raw/subset/`.
- `fixtures/raw/`: large optional CC0 RAW spike samples are git-ignored here.
  Fetch and verify them with `scripts/fetch_raw_samples.sh` or point
  `PIXMOV_RAW_SAMPLES` at another directory. See `fixtures/raw/README.md`.
- `docs/`: user-facing documentation and screenshots.
- `scripts/`: benchmarks, smoke tests, best-shot evaluation, and fixture
  helpers.

## Validation commands

```sh
source "$HOME/.cargo/env"          # if rustup is not already on PATH
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Coverage gate (unit-test-only, production lines, 90% minimum):

```sh
cargo llvm-cov clean --workspace
cargo llvm-cov --workspace --lib --bins --fail-under-lines 90
cargo llvm-cov report --html
```

Integration tests invoke the compiled binary and require `exiftool` on `PATH`
plus the checked-in fixtures. The real RAW sample test always validates
`fixtures/raw/subset/` and additionally validates any RAW files present in
`fixtures/raw/` or `PIXMOV_RAW_SAMPLES` when available.

## Project constraints and behavior

- Default operation is copy; source files stay untouched unless move or
  clean-duplicates mode is explicitly requested.
- Media reclassification is on by default. ExifTool detects actual file types
  and canonical destination extensions; recognized RAW containers map to their
  canonical extensions. Corrupt or empty files fail as `METADATA_FAILED`; do not
  add automatic corruption repair without approval.
- Supported media, capture-date precedence, and fallbacks are documented in
  `docs/supported-media-and-capture-dates.md`. Update that document and
  `docs/validation.md` when adding formats or fallback behavior.
- Camera RAW files are copied byte-for-byte. Metadata/dates come from ExifTool,
  and burst/best-shot analysis uses embedded previews (`JpgFromRaw`,
  `PreviewImage`, `JpgFromRaw2`, `ThumbnailImage`). Full RAW sensor development
  is intentionally out of scope unless separately approved.
- TUI activity rows show action, a fixed-width human-readable file size, source
  path, and destination/skip info. Keep TUI model, rendering, key bindings,
  help text, and `docs/output-modes.md` consistent.
- Duplicate detection uses the destination SQLite index under
  `<destination>/.pixmov/index.sqlite3`; preserve digest/index compatibility
  and test migration or cache behavior when touching it.
- README and `docs/` avoid em dashes. Keep the README documentation outline
  grouped and ensure relative links and anchors remain valid.
- Checked-in fixtures stay small. Do not commit large camera RAW files; the
  committed RAW subset is intentionally limited to representative formats
  (currently NEF, CR2, CR3, ARW, RAF). Generated fixtures come from scripts
  under `fixtures/` as described in `docs/validation.md`.
- Homebrew distribution uses the separate `marcdacz/tap` repository
  (`marcdacz/homebrew-tap`). Its stable formula points at a tagged release
  (currently `v0.1.0`), so source changes after that tag are not installed by
  `brew install pixmov` until a new release/formula update is published.
