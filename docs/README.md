# Documentation

[Pixmov](../README.md)

Pixmov imports photos and videos from camera cards and folders into folders
organized by capture date. It skips content duplicates, groups bursts and
similar photos, picks the best shot, and prints an itemized summary.

The transfer engine is the reusable `pixmov-core` crate; the `pixmov` binary
(`pixmov-cli`) is a thin command-line wrapper. Copy mode leaves originals
untouched by default. Move mode (`--mode move`) and duplicate cleanup
(`--clean-source-duplicates`) are opt-in and remove only verified sources after
the safe copy pipeline.

## Getting started

- [Build and install](build-and-install.md)
- [Commands and options](usage.md)
- [Configuration](configuration.md)

## Organizing photos

- [Folder and file names](naming-templates.md)
- [Supported media and capture dates](supported-media-and-capture-dates.md)
- [Burst and similar-photo detection](burst-detection.md)
- [Best-shot selection](best-shot.md)
- [Duplicate detection, collisions and the SQLite cache](duplicate-detection.md)

## Transfers and reporting

- [Copy and move modes](copy-and-move.md)
- [Cleaning duplicate source files](clean-source-duplicates.md)
- [Safe transfers and locking](safe-transfers.md)
- [Output modes and interactive dashboard](output-modes.md)
- [Reporting and log levels](reporting.md)

## Troubleshooting and development

- [Troubleshooting](troubleshooting.md)
- [Scope and limitations](limitations.md)
- [Tests, coverage and validation](validation.md)

---
[Back to Pixmov](../README.md)
