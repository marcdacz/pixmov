# Documentation

[Pixmov](../README.md)

Pixmov is a standalone, copy-first, rsync-inspired Rust CLI for importing photos
and videos from camera cards and folders into an organized destination library.
It recursively discovers supported media, derives destination paths from
embedded capture dates, skips content-identical duplicates using a
destination-local SQLite/BLAKE3 fingerprint index, copies unique files through
verified staging with no-clobber publication, and prints an itemized summary.

The transfer engine lives in the reusable `pixmov-core` library crate; the
`pixmov` binary (`pixmov-cli`) is a thin command-line wrapper. Copy mode leaves
source originals untouched by default; explicit opt-in move mode
(`--mode move`) and duplicate-source cleanup (`--clean-source-duplicates`)
remove only verified sources through the safe copy pipeline.

## Getting started

- [Build and install](build-and-install.md)
- [Commands and options](usage.md)
- [Configuration](configuration.md)

## Organizing photos

- [Folder and file names](naming-templates.md)
- [Supported media and capture dates](supported-media-and-capture-dates.md)
- [Duplicate detection, collisions and the SQLite cache](duplicate-detection.md)

## Transfers and reporting

- [Copy and move modes](copy-and-move.md)
- [Safe transfers and locking](safe-transfers.md)
- [Output modes and interactive dashboard](output-modes.md)
- [Reporting and log levels](reporting.md)

## Troubleshooting and development

- [Troubleshooting](troubleshooting.md)
- [Scope and limitations](limitations.md)
- [Tests, coverage and validation](validation.md)

---
[Back to Pixmov](../README.md)
