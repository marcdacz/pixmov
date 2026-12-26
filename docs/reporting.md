# Reporting and log levels

[Documentation index](README.md) · [Pixmov](../README.md)

Report files and plain terminal output are independent of the report level.
In plain mode per-item output is **on by default**: one line per item plus
summary and diagnostics. `-q`/`--quiet` hides per-item lines but keeps failures
and the summary (the `-v`/`--verbose` flag is still accepted for compatibility
and conflicts with `--quiet`). Error lines are always printed to stderr. The
summary is printed even for partial failures and handled interruptions:

```text
Status: completed
Scanned: 7  Transferred: 3  Would transfer: 0
Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0
Bursts: 0
Similar: 0
Failed: 0  Run errors: 0
Bytes transferred: 17000  Bytes planned: 0
Elapsed: 0.012s
```

| Counter | Meaning |
| --- | --- |
| `scanned` | Completed classifications of source non-directory entries, including skips and per-entry errors. |
| `transferred` | New files fully published (real run only). |
| `would_transfer` | New files scheduled (dry run only). |
| `duplicates` | Supported files skipped for verified matching content. |
| `bursts` | Photo frames skipped in a detected burst group (explicit ID or inferred camera/time/visual match); the best-quality frame is kept. |
| `similars` | Photo frames skipped after a visually similar frame when reliable capture timestamps are unavailable (`mtime` fallback); not counted as bursts. |
| `unsupported` | Regular files with unlisted extensions. |
| `missing_date` | Unique media skipped because no valid date was available. |
| `special` | Symlinks and non-regular entries skipped. |
| `failed` | Individual source entries whose processing failed. |
| `run_errors` | Failures without an individual source entry (traversal, incomplete inventory, index, lock, report writing). |
| `bytes_transferred` | Payload bytes of files fully published this run. |
| `bytes_planned` | Payload bytes of files scheduled by a dry run. |

`scanned = transferred + would_transfer + duplicates + bursts + similars +
unsupported + missing_date + special + failed`. `run_errors` is separate. Status is
`completed`, `partial-error`, or `interrupted`; exit codes are `0`, `1`, `130`.

Item lines (console and reports):

```text
COPY a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]
PLAN a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]
SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
SKIP b/IMG_0002.jpg [burst] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
SKIP b/IMG_0003.jpg [similar] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
SKIP notes.txt [unsupported]
SKIP unknown.png [missing-date]
SKIP link [special]
ERROR b/IMG_0002.jpg [METADATA_FAILED] <message>
RUN ERROR [INDEX_CORRUPT] <message>
```

`PLAN` is the dry-run counterpart of `COPY`. Paths and messages escape
backslashes, line breaks, tabs and control characters (`\n`, `\t`, `\xNN`);
invalid UTF-8 bytes in paths are escaped byte-by-byte.

`--log-file <PATH>` creates a new file (never overwrites) and streams report
records as outcomes occur. The header records mode (`real`/`dry-run`), log
level, start time and roots; the footer records end time, complete summary and
index diagnostics regardless of filter. The report is filtered only by
`log_level`/`--log-level`:

| Level | Transfers / plans | Skips (duplicates, bursts, similars, unsupported, missing-date, special) | File and run errors |
| --- | --- | --- | --- |
| `info` (default) | Yes | Yes | Yes |
| `skipped` | No | Yes | No |
| `error` | No | No | Yes |
| `issues` | No | Yes | Yes |

A log path must lie outside the source, point to a previously nonexistent file,
and must not be inside the destination with a supported media extension or
anywhere under the destination's reserved `.pixmov` directory. A real run
creates missing log parent directories; a dry run requires the parent to exist
and creates no directories. A report write failure stops processing and exits
with status `1`; the partial report is not a completed log.

---
[Documentation index](README.md) · [Pixmov](../README.md)
