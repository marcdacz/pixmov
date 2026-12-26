# Safe transfers and locking

[Documentation index](README.md) · [Pixmov](../README.md)

- One writing invocation per destination root is coordinated with an advisory
  lock at `<DESTINATION>/.pixmov/lock`. A second writer fails with
  `DESTINATION_LOCKED` (exit 1). Dry runs take no lock. Locks release on process
  termination. Unsafe `.pixmov` state (symlinks, non-directory entries,
  unexpected files) is rejected.
- Each unique file is copied into a uniquely named
  `.pixmov-stage-*.tmp` file in its target directory using a bounded streaming
  buffer, hashed with BLAKE3 while copying, checked against the source signature
  before and after reads (and against any preflight digest), assigned the source
  mtime, flushed and fsynced, then re-read to verify its digest and length.
- Publication is `link(staged, target)` (atomic no-replace) followed by removing
  the staged name and syncing the target directory. If hard-link publication is
  unsupported the item fails safely. Handled failures and cancellation remove
  the staged file; a forced kill may leave a clearly identifiable non-media
  `.pixmov-stage-*.tmp` artifact that is never treated as completed media or
  deleted ambiguously. A retry skips already published duplicates.
- Generated target parents are created one component at a time; any existing
  symlink or non-directory target parent is rejected as `UNSAFE_TARGET_PARENT`.
  Source mutation during duplicate checking, metadata extraction or copying
  fails the item with `SOURCE_CHANGED`; changed duplicate candidates fail or are
  recomputed before acceptance.
- File permissions, birthtime, ACLs, xattrs, hard-link topology and empty source
  directories are outside the copy contract. No transcoding or metadata
  rewriting occurs.

---
[Documentation index](README.md) · [Pixmov](../README.md)
