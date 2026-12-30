# Scope and limitations

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Platform support

- Continuous integration validates macOS arm64 (`macos-15`), Linux x86-64
  (`ubuntu-24.04`) and Windows x86-64 (`windows-2022`) with Rust 1.100.1 and
  ExifTool.
- Windows is validated for NTFS paths and case-insensitive behavior via a
  filesystem probe. FAT, exFAT, ReFS and network shares are not validated;
  publication falls back or fails closed with `PUBLISH_UNSUPPORTED` on
  unsupported volumes. File identity uses volume serial number plus file index,
  and creation time is an identity hint rather than ctime change detection;
  same-size/same-mtime changes rely on digest verification. On Windows,
  verified deletion also re-hashes the source (and the existing destination
  copy for duplicate cleanup) immediately before removal, so same-size/same-mtime
  source changes are refused instead of deleted. Reusing an index across
  platforms is refused with `INDEX_PLATFORM_MISMATCH`.
- Windows has no PTY-based equivalent of `scripts/tui_smoke.py`; native
  Ctrl-Break cancellation and TestBackend render-loop tests are used instead.
  Symlink tests require the runner to hold symlink privilege, and test
  permission failures use icacls ACLs and file handles. Windows packaging and
  code signing are out of scope.

## Deletion and destinations

- Copy mode (default) never deletes sources. Opt-in move mode (`--mode move`)
  and duplicate-source cleanup (`--clean-source-duplicates`) remove only
  verified sources after the safe copy pipeline.
- There is no destination synchronization or general destination deletion.

## Performance

- Case-insensitive collision behavior is detected from the destination
  filesystem; NTFS behavior is validated on Windows, while FAT/exFAT/ReFS,
  network shares and packaging/signing are not validated.
- Single sequential walker/transfer loop; no parallel hashing or copying.
- One writer per destination (`DESTINATION/.pixmov/lock`). External changes
  between runs are reconciled; concurrent external changes during a run and
  concurrent ancestor/descendant destination runs are outside the supported
  consistency model, though publication remains no-clobber.

## Media and metadata

- Bounded, explicitly listed formats and the ExifTool subprocess metadata
  provider; no native metadata parser yet.
- No perceptual/fuzzy deduplication, persistent source digest caching, sampled
  fingerprints, sidecar grouping, Live Photo pairing or extra RAW formats.
- File permissions, birthtime, ACLs, xattrs, hard-link topology and empty
  directory mirroring are not preserved.

## Out of scope

- Pixierge application integration is intentionally out of scope for this
  standalone tool.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
