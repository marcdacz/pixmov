# Duplicate detection, collisions and the SQLite cache

[Documentation index](README.md) · [Pixmov](../README.md)

A duplicate is any regular supported media file with identical content,
regardless of its name, folder or metadata-derived target. Identity ignores
source device paths and is not filename-based.

- The index lives at `<DESTINATION>/.pixmov/index.sqlite3` (SQLite rollback
  journal mode, `user_version = 4`) with one `media_files` table keyed by native
  relative-path bytes and a composite `media_files_size_hash` index on
  `(size_bytes, blake3)`. The reserved `.pixmov` directory is excluded from
  media discovery.
- Each invocation performs one recursive destination metadata scan. Unchanged
  file signatures (device, inode, size, mtime, ctime) reuse cached digests;
  changed signatures invalidate cached digests; newly seen files are inserted
  with `NULL` digests; stale paths are removed only after a complete scan. An
  incomplete destination scan aborts before any transfer; rollback keeps the
  previous committed index state.
- Duplicate lookup starts with a size-only probe. If no same-size destination
  row exists, the source is not hashed until its copy streams to disk. If a
  same-size row exists, the source is hashed once and cached matching digests
  are checked first. On a digest miss, only previously uncached (`NULL`)
  destination candidates of that size are hashed and cached; known different
  digests are never rehashed. Hashing stops at the first valid match. New copies
  are hashed while streaming and verified again from the staged file.
- Default matching trusts equal size + full 256-bit BLAKE3 digest after
  revalidating current file signatures, so warm duplicate lookups read zero
  unchanged destination payload bytes. `--verify-duplicates` additionally
  streams a byte-for-byte comparison of matching candidates and revalidates
  both signatures after reading. Hash collisions are never reported as
  duplicates in strict mode.
- Dry runs use a read-only snapshot of cached rows copied into an in-memory
  index plus virtual entries for files planned in this run. They never create
  or modify `.pixmov`, the SQLite database, journals or sidecars. If the cache
  cannot be read consistently (for example a pending journal), a temporary
  in-memory index is built from the destination filesystem.
- Collisions: when a desired filename is already occupied by different content
  or any directory entry (including directories/symlinks, and case variants on
  case-insensitive filesystems), the smallest available suffix `__2`, `__3`, …
  is inserted immediately before the extension. Publication uses a hard link
  and never replaces an existing entry; if a path becomes occupied mid-publish,
  Pixmov checks whether the new occupant is itself a duplicate before retrying
  with the next suffix.
- `--rebuild-index` clears cached rows and reinserts them from destination
  contents in one transaction; no media is removed. For a corrupt SQLite index,
  a normal run fails with `INDEX_CORRUPT` and the retry hint; a real
  `--rebuild-index` run moves the corrupt database (and journal, if present) to
  a unique `.pixmov/index.sqlite3.corrupt.<timestamp>` backup and creates a
  fresh index. Unknown/newer schema versions are refused and never modified,
  even with `--rebuild-index`.

Expected diagnostics available in verbose output and reports: destination paths
inspected, cached digests reused, destination digests newly computed, source
bytes read for preflight hashing, destination bytes read for duplicate hashing,
strict comparison bytes, copy verification bytes, and timings for index refresh,
duplicate detection, metadata extraction and transfer.

---
[Documentation index](README.md) · [Pixmov](../README.md)
