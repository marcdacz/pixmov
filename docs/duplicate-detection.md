# Duplicate detection, collisions and the SQLite cache

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

A duplicate is a regular supported media file with identical content, regardless
of its name, folder or metadata-derived target. Identity is based on bytes, not
filenames or source device paths.

![Synthetic example of a duplicate skip and a filename collision suffix](assets/pixmov-duplicates.png)

*Synthetic example: identical bytes are skipped; a filename collision gets the next suffix `__2`.*

## Matching process

1. **Size probe** — if no destination file has the same size, the source is not
   hashed until its copy streams to disk.
2. **Hash candidates** — the source is hashed once with BLAKE3-256. Cached
   matching digests are checked first; on a miss, only uncached (`NULL`)
   destination candidates of that size are hashed and cached. Hashes stop at the
   first valid match.
3. **New copies** — hashed while streaming, then verified again from the staged
   file.

| Mode | Check |
| --- | --- |
| Default | Equal size + full 256-bit BLAKE3 digest after revalidating file signatures; warm lookups read zero unchanged destination payload bytes |
| `--verify-duplicates` | Also streams a byte-for-byte comparison and revalidates both signatures after reading; hash collisions are never reported as duplicates |

## Index and caching

| Aspect | Behavior |
| --- | --- |
| Location and schema | `<DESTINATION>/.pixmov/index.sqlite3`, SQLite rollback journal, `user_version = 4`; `media_files` table keyed by native relative-path bytes, with a `media_files_size_hash` index on `(size_bytes, blake3)` |
| Scan and reconcile | One recursive destination metadata scan per run; unchanged signatures (device, inode, size, mtime, ctime) reuse cached digests, changed signatures invalidate them, new files start with `NULL` digests, and stale paths are removed only after a complete scan |
| Interrupted scan | Aborts before any transfer; rollback keeps the previous committed index state |
| Dry runs | Read-only in-memory snapshot plus virtual entries for files planned in this run; never create or modify `.pixmov`, journals or sidecars. If the cache cannot be read consistently (for example a pending journal), build a temporary in-memory index from the destination filesystem |
| Reserved paths | The top-level `.pixmov` directory is excluded from media discovery |

## Collisions and suffixes

- If a target filename is occupied by different content or any directory entry
  (including directories, symlinks and case variants on case-insensitive
  filesystems), the smallest available suffix `__2`, `__3`, … is inserted before
  the extension.
- Publication uses a hard link and never replaces an existing entry. If a path
  becomes occupied mid-publish, Pixmov checks whether the new occupant is itself
  a duplicate before retrying with the next suffix.

## Rebuilding and corruption

- `--rebuild-index` clears cached rows and reinserts them from destination
  contents in one transaction; no media is removed.
- On a corrupt SQLite index, a normal run fails with `INDEX_CORRUPT` and a retry
  hint. A real `--rebuild-index` run moves the corrupt database and journal (if
  present) to a unique `.pixmov/index.sqlite3.corrupt.<timestamp>` backup and
  creates a fresh index.
- Unknown or newer schema versions are refused and never modified, even with
  `--rebuild-index`.

## Diagnostics

Verbose output and reports include destination paths inspected, cached digests
reused, newly computed destination digests, source bytes read for preflight
hashing, destination bytes read for duplicate hashing, strict comparison bytes,
copy verification bytes, and timings for index refresh, duplicate detection,
metadata extraction and transfer.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
