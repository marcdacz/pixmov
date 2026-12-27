# Pixmov project guide

Pixmov imports photos and videos from cards, libraries, or backups into
date-organized folders. It skips duplicates, can select best shots and detect
bursts, and keeps source originals intact by default.

This file holds generic project-specific guidance for coding agents: layout,
build and test commands, documentation conventions, and release steps. It does
not replace the session's loaded DevLoop or local instructions. Session-specific
state and pending decisions belong in a local handoff under `.plans/`, not here.
Keep personal routing, credentials, and local model bindings out of this
repository.

Some features may still be on unmerged feature branches; check the current
branch and recent history before assuming a feature-specific file or behavior
exists on `main`.

## Repository layout

- `Cargo.toml`: workspace manifest, shared dependency versions, package
  metadata (version `0.1.0`, edition 2021, MIT).
- `crates/pixmov-core/`: reusable library.
  - `engine.rs`: run orchestration, phases, planning, transfer loop and worker
    events.
  - `scan.rs`: recursive source discovery and special-file handling.
  - `metadata.rs`: ExifTool provider, extension classification, media-format
    validation/reclassification, capture-date selection and provenance.
  - `config.rs`, `template.rs`: config parsing and folder/file naming tokens.
  - `duplicate.rs`, `index.rs`: destination SQLite index
    (`.pixmov/index.sqlite3`), BLAKE3 deduplication, collisions.
  - `transfer.rs`: staged copy, verification, atomic publication, move and
    duplicate-source cleanup primitives.
  - `burst.rs`, `bestshot.rs`, `smartshot.rs`: burst/similar grouping, basic
    image scoring, smart face models via bundled ONNX Runtime resources.
  - `report.rs`: report lines, statuses, counters and log filtering.
  - `models/`: bundled ONNX models; license/hash details live in
    `THIRD_PARTY_NOTICES.md`.
- `crates/pixmov-cli/`: binary crate producing `pixmov`.
  - `src/main.rs`: clap CLI, argument/config validation, help text and
    integration wiring.
  - `src/json.rs`: NDJSON output sink.
  - `src/tui/`: ratatui dashboard split into `model.rs` (state reducer and key
    handling), `render.rs` (drawing) and `run.rs` (terminal/worker loop).
  - `tests/`: integration tests invoking the compiled binary; suites cover
    real formats, reclassification, bursts, best shot, move, cleanup, CLI
    contract, locking, interruption and worked-import flows.
- `fixtures/`: small checked-in test data.
  - `formats/`: synthetic capture-date and legacy format matrix.
  - `bursts/`: explicit and inferred burst/similar fixtures.
  - `worked_import/`: end-to-end card/destination scenario.
  - `bestshot/`: CC0 best-shot sample photographs with sources in
    `SOURCES.md`.
  - `raw/subset/`: small committed CC0 camera RAW subset (NEF, CR2, CR3,
    ARW, RAF) with checksums in `SHA256SUMS.txt`.
  - `raw/`: large optional CC0 RAW spike samples are git-ignored here; see
    `fixtures/raw/README.md` and `scripts/fetch_raw_samples.sh`.
- `docs/`: user-facing documentation and screenshots.
- `scripts/`: optional benchmarks, smoke checks and best-shot evaluation.
- `THIRD_PARTY_NOTICES.md`: third-party component and sample-image notices.

## Platform status and requirements

Cross-platform support is a project goal. The currently validated environment
is macOS on Apple Silicon with APFS (case-insensitive, macOS 27.3.1 arm64).
That line describes current test coverage, not a permanent product restriction.

Known portability gaps to address for other targets:

- Core modules import Unix-specific APIs (`std::os::unix::ffi`, `MetadataExt`,
  `PermissionsExt`, Unix symlink helpers). Windows builds are not currently
  expected to compile until these are guarded or replaced.
- Transfer locking, atomic no-clobber publication, symlink handling and
  case-sensitivity probing use Unix semantics and need cross-platform review.
- Checked-in fixtures keep tests independent of generators, but regenerating
  fixtures uses macOS `sips` (alongside `ffmpeg` and `exiftool`).
- Linux and Windows behavior, packaging and path handling have not been
  validated yet.

Build and runtime requirements for the validated environment:

- Rust 2021 toolchain (developed with Rust 1.100.1)
- ExifTool on `PATH` for real imports, dry runs and integration tests
  (`--help` and `--version` work without it)
- Build-time network access for the pinned ONNX Runtime static library fetched
  by `ort-sys`; runtime analysis is offline
- Optional, only for fixture regeneration: `ffmpeg`/`ffprobe`, macOS `sips`,
  Python 3
- `cargo-llvm-cov` and matching LLVM tools (`rustup component add
  llvm-tools-preview`) for the coverage gate

## Build and run

```sh
source "$HOME/.cargo/env"          # if rustup is not already on PATH
cargo build --workspace
cargo build --workspace --release
./target/release/pixmov --help
```

Run from source without installing:

```sh
cargo run -p pixmov-cli -- <SOURCE> <DESTINATION> [OPTIONS]
```

Common quick checks:

```sh
cargo run -p pixmov-cli -- ./camera-card /tmp/events --dry-run --verbose
cargo run -p pixmov-cli -- --help
cargo run -p pixmov-cli -- --version
```

## Tests and validation

Required checks before handing off code changes:

```sh
source "$HOME/.cargo/env"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Coverage gate (unit tests only, production lines, 90% minimum):

```sh
cargo llvm-cov clean --workspace
cargo llvm-cov --workspace --lib --bins --fail-under-lines 90
cargo llvm-cov report --html
```

Focused test commands while editing:

```sh
cargo test -p pixmov-core <module_or_test_name>
cargo test -p pixmov-cli --bin pixmov tui::
cargo test -p pixmov-cli --test raw_formats
cargo test -p pixmov-cli --test reclassify
```

- Unit tests live in core/CLI modules and run without ExifTool.
- Integration tests under `crates/pixmov-cli/tests/` invoke the compiled binary
  and require `exiftool` plus checked-in fixtures.
- `raw_formats.rs` always validates the committed RAW subset under
  `fixtures/raw/subset/` and optionally validates extra RAW files under
  `fixtures/raw/` or `PIXMOV_RAW_SAMPLES`. Fetch the full CC0 set with
  `scripts/fetch_raw_samples.sh` (about 340 MB, git-ignored). Keep large RAW
  files out of committed fixtures.
- Keep tests deterministic and offline; use `tempfile` for scratch data and
  avoid writing into checked-in fixture directories.
- When changing report/status fields, output modes, TUI rendering or logs,
  update the matching docs and tests; see `docs/validation.md` for the
  optional smoke/benchmark commands and fixture regeneration steps.

## Documentation conventions

- `README.md` is the entry point and must keep the grouped documentation
  outline up to date.
- User docs live under `docs/`. Add behavior/format/config changes to the
  relevant page (for example `supported-media-and-capture-dates.md`,
  `burst-detection.md`, `output-modes.md`, `usage.md`, `configuration.md` or
  `validation.md`).
- CLI help text in `crates/pixmov-cli/src/main.rs`, config defaults and tests
  must stay consistent with `docs/usage.md` and `docs/configuration.md`.
- Do not use em dashes in README or docs. Keep relative links and heading
  anchors valid.
- Screenshots live in `docs/assets/` and are referenced from README/docs.

## Project behavior constraints

- Default operation is copy; source files stay untouched unless move or
  clean-duplicates mode is explicitly requested.
- Media reclassification is on by default. ExifTool detects actual file types
  and canonical destination extensions; recognized RAW containers map to their
  canonical extensions. Corrupt or empty files fail as `METADATA_FAILED`; do
  not add automatic corruption repair without approval.
- Supported media, capture-date precedence and fallbacks are documented in
  `docs/supported-media-and-capture-dates.md`. Update that document and
  `docs/validation.md` when adding formats or fallback behavior.
- Camera RAW files are copied byte-for-byte. Metadata/dates come from ExifTool,
  and burst/best-shot analysis uses embedded previews (`JpgFromRaw`,
  `PreviewImage`, `JpgFromRaw2`, `ThumbnailImage`). Full RAW sensor development
  is intentionally out of scope unless separately approved.
- TUI activity rows show the action, a fixed-width human-readable file size,
  source path and destination/skip info. Keep TUI model, rendering, key
  bindings, help text and `docs/output-modes.md` consistent.
- Duplicate detection uses the destination SQLite index under
  `<destination>/.pixmov/index.sqlite3`; preserve digest/index compatibility
  and test migration or cache behavior when touching it.
- Checked-in fixtures stay small. Do not commit large camera RAW files; the
  committed RAW subset is intentionally limited to representative formats.
  Generated fixtures come from scripts under `fixtures/` as described in
  `docs/validation.md`.

## Publishing to Homebrew

Distribution uses a separate personal tap repository:

- Source repository: `https://github.com/marcdacz/pixmov`
- Tap repository: `https://github.com/marcdacz/homebrew-tap`
- Formula file: `Formula/pixmov.rb` in the tap repository
- User commands:

```sh
brew tap marcdacz/tap
brew trust marcdacz/tap   # Homebrew 7+ only, once per machine
brew install pixmov
```

The formula installs ExifTool as a runtime dependency, uses Rust as a build
dependency, and runs:

```ruby
system "cargo", "install", "--locked", "--root", prefix, "--path", "crates/pixmov-cli"
```

Its stable `url` points to a GitHub tag tarball with a pinned `sha256`, and
`head` tracks `main`. The current stable formula points at `v0.1.0`; changes
pushed after that tag are not in `brew install pixmov` until a new release is
published. For unreleased `main`, `brew install --HEAD marcdacz/tap/pixmov`
builds from `head`.

Release and formula update steps:

1. Ensure the intended commits are on `main`, the worktree is clean, and the
   full validation block above passes.
2. For a new version, update the workspace version in root `Cargo.toml`
   (`workspace.package.version`, inherited by both crates), refresh
   `Cargo.lock`, and update version references/tests as needed. Commit and push
   `main` with explicit approval.
3. Create and push an annotated tag, for example `v0.2.0`:

```sh
git tag -a v0.2.0 -m "Release v0.2.0"
git push origin v0.2.0
```

4. Compute the source archive checksum and update the formula in the tap
   repository:

```sh
curl -fL "https://github.com/marcdacz/pixmov/archive/refs/tags/v0.2.0.tar.gz" \
  | shasum -a 256
```

   Set the formula `url` to that tag tarball and update `sha256`. Update the
   tap `README.md` release note if it mentions the version. Commit and push
   the tap repository with explicit approval.

5. Verify installation and formula health locally:

```sh
brew update
brew audit --strict --online marcdacz/tap/pixmov
brew reinstall marcdacz/tap/pixmov
brew test marcdacz/tap/pixmov
pixmov --version
```

`brew install pixmov` without tapping works only if the formula is later
accepted into `homebrew-core`; Pixmov currently requires the tap above.
Commit, push, tag, and tap publication are separate actions and require
explicit approval when not already granted.
