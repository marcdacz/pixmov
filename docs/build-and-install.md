# Build and install

[Documentation index](README.md) · [Pixmov](../README.md)

## Homebrew

```sh
brew tap marcdacz/tap
brew trust marcdacz/tap   # Homebrew 7+ only, once per machine
brew install pixmov
```

The formula installs ExifTool as a dependency. Homebrew 7+ requires trusting
third-party taps once before their formulae can be loaded.

## Requirements

- macOS on Apple Silicon (validated on APFS, case-insensitive, macOS 27.3.1
  arm64)
- Rust 2021 toolchain (`rustc`/`cargo`; developed with Rust 1.100.1)
- [ExifTool](https://exiftool.org/) on `PATH` (validated with 13.68) — needed
  for real imports and dry runs; `--help` and `--version` work without it
- Build-time network access for the pinned ONNX Runtime static library
  downloaded by `ort-sys`; runtime analysis is offline
- Optional, only for regenerating fixtures: `ffmpeg`/`ffprobe`, macOS `sips`,
  Python 3

## Build

```sh
source "$HOME/.cargo/env"          # if rustup is not already on PATH
cargo build --workspace --release
./target/release/pixmov --help
```

## Run from source

```sh
cargo run -p pixmov-cli -- <SOURCE> <DESTINATION> [OPTIONS]
```

---
[Documentation index](README.md) · [Pixmov](../README.md)
