# Pixmov

Import photos and videos from any folder or drive (camera cards, existing libraries, or backups) into folders organized by capture date. Pixmov skips duplicates, picks the best shot from each burst and keeps your originals intact by default.

![Pixmov terminal dashboard showing import progress, statistics, throughput and live activity (sample dashboard)](docs/assets/pixmov-dashboard.png)

## Quick start

```sh
brew tap marcdacz/tap
brew trust marcdacz/tap   # Homebrew 7+ only, once per machine
brew install pixmov
```

Pass the **source** first, then the **destination**. Replace both example paths with your own.

```sh
pixmov "/Volumes/CAMERA/DCIM" "$HOME/Pictures/Events" --best-shot smart
```

Pixmov reads photos and videos from `/Volumes/CAMERA/DCIM` and copies them into `Pictures/Events` in your home folder. Smart mode picks the best shot from each burst. Smart selection is optional; omit `--best-shot smart` to use the default basic selection.

Add `--dry-run` to preview the import first.

## Build and install

The Homebrew formula installs ExifTool automatically. To build from source:

**Requirements**

- macOS on Apple Silicon (validated on APFS, case-insensitive, macOS 27.3.1 arm64)
- Rust 2021 toolchain (`rustc`/`cargo`; developed with Rust 1.100.1)
- [ExifTool](https://exiftool.org/) on `PATH` (validated with 13.68; needed for real imports and dry runs; `--help` and `--version` work without it)
- Build-time network access for the pinned ONNX Runtime static library downloaded by `ort-sys`; runtime analysis is offline
- Optional, only for regenerating fixtures: `ffmpeg`/`ffprobe`, macOS `sips`, Python 3

```sh
source "$HOME/.cargo/env"          # if rustup is not already on PATH
cargo build --workspace --release
./target/release/pixmov --help
```

Run directly with `cargo run -p pixmov-cli -- <SOURCE> <DESTINATION> [OPTIONS]`.

## Documentation

### Getting started

- [Commands and options](docs/usage.md)
- [Configuration](docs/configuration.md)

### Organizing photos

- [Folder and file names](docs/naming-templates.md)
- [Supported media and capture dates](docs/supported-media-and-capture-dates.md)
- [Burst and similar-photo detection](docs/burst-detection.md)
- [Best-shot selection](docs/best-shot.md)
- [Duplicate detection, collisions and the SQLite cache](docs/duplicate-detection.md)

### Transfers and reporting

- [Copy and move modes](docs/copy-and-move.md)
- [Cleaning duplicate source files](docs/clean-source-duplicates.md)
- [Safe transfers and locking](docs/safe-transfers.md)
- [Output modes and interactive dashboard](docs/output-modes.md)
- [Reporting and log levels](docs/reporting.md)

### Troubleshooting and development

- [Troubleshooting](docs/troubleshooting.md)
- [Scope and limitations](docs/limitations.md)
- [Tests, coverage and validation](docs/validation.md)

## License

Pixmov is [MIT licensed](LICENSE). Bundled third-party components and sample
images are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
