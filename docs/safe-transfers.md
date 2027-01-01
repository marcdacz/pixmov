# Safe transfers and locking

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Locking

- One writing invocation per destination root is coordinated with an advisory
  lock at `<DESTINATION>/.pixmov/lock`. A second writer fails with
  `DESTINATION_LOCKED` (exit 1).
- Dry runs take no lock. Locks release on process termination.
- Unsafe `.pixmov` state (symlinks, non-directory entries, unexpected files) is
  rejected.

## Copy and verification

- By default, each unique file is copied into a uniquely named
  `.pixmov-stage-*.tmp` file in its target directory using a bounded
  streaming buffer. Opt-in in-place publication skips staging; see below.
- The copy is hashed with BLAKE3 while streaming, checked against the source
  signature before and after reads (and any preflight digest), assigned the
  source mtime, flushed and fsynced, then re-read to verify digest and length.

## Publication

- Publication first tries `link(staged, target)` (atomic no-replace); the
  staged name is then removed and the target directory is synced.
- Filesystems without hard-link support (for example FAT32/exFAT volumes)
  keep the no-clobber guarantee through a fallback: on Unix an
  exclusive-create verified copy claims the target atomically, copies the
  staged bytes and re-hashes the target. The target content is visible while
  the copy runs, errors detected by Pixmov remove the partial target, and a
  crash mid-copy can leave a partial target. On Windows the fallback is a
  same-volume `MoveFileExW` move without `MOVEFILE_REPLACE_EXISTING`.
- Any other unsupported or error case fails closed without overwriting an
  existing target (Windows reports `PUBLISH_UNSUPPORTED`), so the item fails
  safely instead of risking a clobber.
- Handled failures and cancellation remove the staged file. A forced kill may
  leave a clearly identifiable non-media `.pixmov-stage-*.tmp` file; it is never
  treated as completed media or deleted ambiguously.
- A retry skips already published duplicates.

## In-place publication

- Opt-in with `--inplace` or `inplace = true` in the configuration file. It
  skips the staging temp file: Pixmov claims the final target with an atomic
  exclusive create (`create_new`, so an existing target is never overwritten)
  and copies the source bytes directly into it. This is faster on filesystems
  without hard links, such as FAT32/exFAT.
- The source signature is re-checked before and after reads, the digest is
  compared with any preflight digest, the source mtime is assigned, the target
  is flushed and fsynced, then the target is re-read to verify digest and
  length; the target parent is synced on success.
- Any error detected during the write or verify phase removes the partial
  target, so the source is untouched and no partial file remains from handled
  failures.
- A crash or forced kill mid-copy can leave a partial final target visible at
  the destination, because there is no staging file to hide behind. The
  default staged publication remains recommended where crash-atomic visibility
  matters.
- Verified deletion, source safety and the no-clobber guarantee are unchanged
  from the staged path.

## Target safety and mutation

- Generated target parents are created one component at a time. Any existing
  symlink or non-directory target parent is rejected as
  `UNSAFE_TARGET_PARENT`.
- Source mutation during duplicate checking, metadata extraction or copying
  fails the item with `SOURCE_CHANGED`.
- Changed duplicate candidates fail or are recomputed before acceptance.

## Not preserved

File permissions, birthtime, ACLs, xattrs, hard-link topology and empty source
directories are outside the copy contract. Pixmov does not transcode media or
rewrite metadata.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
