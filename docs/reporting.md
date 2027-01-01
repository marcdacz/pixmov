# Reporting and log levels

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Plain output

Plain mode prints one item line per entry by default, followed by the summary
and diagnostics. `-q`/`--quiet` hides per-item lines but keeps failures and the
summary; `-v`/`--verbose` is accepted for compatibility and conflicts with
`--quiet`. Errors always go to stderr. A summary is printed even for partial
failures and handled interruptions.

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

## Summary counters

| Counter | Meaning |
| --- | --- |
| `scanned` | Classified source non-directory entries, including skips and per-entry errors |
| `transferred` | New files fully published (real run only) |
| `would_transfer` | New files scheduled (dry run only) |
| `duplicates` | Supported files skipped for verified matching content |
| `bursts` | Photo frames skipped in a burst group; the kept frame is transferred |
| `similars` | Photo frames skipped after a visually similar frame when no reliable capture timestamp exists; not counted as bursts |
| `unsupported` | Regular files with unlisted extensions |
| `missing_date` | Unique media skipped because no valid date was available |
| `special` | Symlinks and non-regular entries skipped |
| `failed` | Source entries whose processing failed |
| `run_errors` | Failures not tied to a source entry (traversal, incomplete inventory, index, lock, report writing) |
| `bytes_transferred` | Payload bytes of files fully published this run |
| `bytes_planned` | Payload bytes of files scheduled by a dry run |

`scanned = transferred + would_transfer + duplicates + bursts + similars +
unsupported + missing_date + special + failed`. `run_errors` is separate.
Status is `completed`, `partial-error` or `interrupted`; exit codes are `0`, `1`
and `130`.

## Item lines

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
invalid UTF-8 bytes in paths are escaped byte-by-byte. On Windows, relative
paths in reports use forward-slash separators and lossless WTF-8 bytes;
unpaired surrogates escape byte-by-byte like invalid UTF-8.

## Log files

`--log-file <PATH>` creates a new file (never overwrites it) and streams report
records as outcomes occur. The file is filtered only by
`log_level`/`--log-level`:

| Level | Transfers / plans | Skips (duplicates, bursts, similars, unsupported, missing-date, special) | File and run errors |
| --- | --- | --- | --- |
| `info` (default) | Yes | Yes | Yes |
| `skipped` | No | Yes | No |
| `error` | No | No | Yes |
| `issues` | No | Yes | Yes |

The header records mode (`real`/`dry-run`), log level, start time and roots; the
footer records end time, complete summary and index diagnostics regardless of
level.

### Log path rules

- Must be outside the source and point to a previously nonexistent file.
- Must not be inside the destination with a supported media extension or
  anywhere under the destination's reserved `.pixmov` directory.
- A real run creates missing log parent directories; a dry run requires the
  parent to exist and creates no directories.
- A report write failure stops processing and exits with status `1`; the partial
  report is not a completed log.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
