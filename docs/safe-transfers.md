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

- Each unique file is copied into a uniquely named `.pixmov-stage-*.tmp` file in
  its target directory using a bounded streaming buffer.
- The copy is hashed with BLAKE3 while streaming, checked against the source
  signature before and after reads (and any preflight digest), assigned the
  source mtime, flushed and fsynced, then re-read to verify digest and length.

## Publication

- Publication is `link(staged, target)` (atomic no-replace), then the staged
  name is removed and the target directory is synced.
- If hard-link publication is unsupported, the item fails safely.
- Handled failures and cancellation remove the staged file. A forced kill may
  leave a clearly identifiable non-media `.pixmov-stage-*.tmp` file; it is never
  treated as completed media or deleted ambiguously.
- A retry skips already published duplicates.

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
