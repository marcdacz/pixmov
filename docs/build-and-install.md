# Build and install

[Documentation index](README.md) · [Pixmov](../README.md)

Target platform: macOS on Apple Silicon (the filesystem behavior was validated
on APFS, case-insensitive, macOS 27.3.1 arm64).

Prerequisites:

- Rust 2021 toolchain (`rustc`/`cargo`; developed with Rust 1.100.1).
- [ExifTool](https://exiftool.org/) on `PATH` (validated with 13.68). Required
  for real imports and dry runs; `--help` and `--version` do not require it.
- Build-time network access for the pinned ONNX Runtime static library
  downloaded by `ort-sys` (runtime analysis itself is fully offline).
- Optional for regenerating/probing fixtures: `ffmpeg`/`ffprobe`, macOS
  `sips`, Python 3.

```sh
source "$HOME/.cargo/env"          # if rustup is not already on PATH
cargo build --workspace --release
./target/release/pixmov --help
```

Run directly with `cargo run -p pixmov-cli -- <SOURCE> <DESTINATION> [OPTIONS]`.

---
[Documentation index](README.md) · [Pixmov](../README.md)
