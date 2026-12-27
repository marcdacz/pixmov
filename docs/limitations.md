# Scope and limitations

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Deletion and destinations

- Copy mode (default) never deletes sources. Opt-in move mode (`--mode move`)
  and duplicate-source cleanup (`--clean-source-duplicates`) remove only
  verified sources after the safe copy pipeline.
- There is no destination synchronization or general destination deletion.

## Performance

- Case-insensitive collision behavior is detected from the destination
  filesystem; other filesystems and packaging are not validated yet.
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
