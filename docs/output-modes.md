# Output modes and interactive dashboard

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

`--output` selects presentation without changing processing, deduplication or
report-file semantics.

## Output modes

| Mode | Behavior |
| --- | --- |
| `tui` (default) | Live interactive dashboard when stdout is a terminal and `--quiet` is not set; falls back to `plain` when piped or non-interactive |
| `plain` | Line-by-line output; verbose per-item lines by default, `--quiet` hides them; non-TTY fallback |
| `json` | Newline-delimited JSON (NDJSON) events on stdout ending with a `summary` object; works when piped; setup errors still go to stderr with exit 2 |

`--log-file` writes its filtered UTF-8 report in every mode; `--log-level`
controls only that report. See [Reporting and log levels](reporting.md).

## Interactive TUI

![Pixmov terminal dashboard showing import progress, statistics, throughput chart and live activity (sample data)](assets/pixmov-dashboard.png)

*Synthetic example of the live dashboard.*

### What the dashboard shows

- Header with pixel-art PIXMOV logo, version, operation (`COPY`/`MOVE`), mode,
  status, active phase and source/destination roots.
- Phase-aware overall progress with percentage, item counts, ETA and elapsed
  time.
- Live statistics: copied/would copy, duplicates, bursts, similars,
  unsupported, missing date, errors, bytes copied/planned and skipped bytes.
- Rolling 60-second throughput chart with files/s, MB/s, average rate, elapsed
  time and ETA.
- Scrollable colour-coded activity log: `COPY`/`PLAN` green, `DUPLICATE`
  yellow, `BURST` magenta, `SIMILAR` cyan, `BEST-SHOT` green, skipped grey,
  `ERROR`/`RUN ERROR` red. Each row shows source and destination (or skip
  reason / kept path); `D` reveals entry sizes.
- Completion box in terminal scrollback with status headline, compact results
  grid, bytes, elapsed time, throughput and a pointer to index diagnostics.

### Filters, retention and follow mode

- Activity title shows `Filter: <filter>` and `Follow: ON` or
  `Follow: PAUSED (Space to resume)`. Pausing freezes auto-scroll only;
  processing continues. While paused, the visible rows stay anchored as new
  events append below; resuming follow trims retained history back to the
  configured capacity and snaps to the newest rows.
- `Skipped` is an umbrella filter for duplicates, bursts, similars, unsupported,
  missing date and special entries; it matches the `Skipped` statistics.
- Each filter keeps its own most recent 2,000 matching entries, independent of
  the combined 2,000-entry log, so earlier errors/skips are not evicted by other
  activity. The optional log file remains complete. Dropped UI events are
  reported in the footer.
- When a filter matches no entries while activity exists, the log shows
  `No activity matches this filter`.

### Keyboard shortcuts

| Key | Action |
| --- | --- |
| Up / Down | Scroll activity by one line (auto-follow pauses) |
| Page Up / Page Down | Scroll by a page |
| Home / End | Jump to oldest / newest entry (End resumes follow) |
| F | Cycle activity filter (All, Copied, Duplicates, Bursts, Similars, Skipped, Errors) |
| E | Toggle errors-only activity |
| Space | Freeze/resume auto-follow scrolling (processing continues) |
| D | Toggle detailed entry information (target/provenance/message and size) |
| ? | Show/hide keyboard shortcut overlay |
| Q | While running: request cancellation; when finished: exit |
| Ctrl+C | Graceful cancellation (same safe path as Q) |
| Esc | Close help overlay |

### Cancellation and rendering

- The engine runs on a worker thread with a bounded event channel; terminal
  redraws are throttled to about 10 fps.
- The terminal is restored on completion, cancellation, errors and panics.
- Cancellation lets the current item or staged copy finish cleanly, removes
  uncommitted staging files, prints the interrupted summary and exits `130`.

## JSON (NDJSON) events

Each stdout line is a JSON object with a `type` field:

```text
{"type":"start","version":"0.1.0","mode":"real","log_level":"info","source":"...","destination":"...","started_at":"..."}
{"type":"phase","phase":"Initialising"}
{"type":"source_scanned","total_entries":7,"photo_entries":4}
{"type":"planning_progress","done":2,"total":4}
{"type":"item","source":"a/IMG_0001.JPG","status":"copy","size_bytes":3000,"target":"2012/...","provenance":"exif-original"}
{"type":"run_error","code":"INDEX_CORRUPT","message":"..."}
{"type":"summary","status":"completed","exit_code":0,"dry_run":false,"counters":{...},"diagnostics":{...},"timings":{...},"started_at":"...","finished_at":"..."}
```

Item `status` values: `copy`, `plan`, `duplicate`, `burst`, `similar`,
`unsupported`, `missing-date`, `special`, `error`. Paths use the same escaped
form as reports. The final `summary` includes complete counters, index
diagnostics and timing durations in seconds. Exit codes are unchanged.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
