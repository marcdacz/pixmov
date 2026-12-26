# Output modes and interactive dashboard

[Documentation index](README.md) · [Pixmov](../README.md)

`--output` selects presentation without changing processing, deduplication or
report-file semantics:

- **`tui` (default)** — live interactive dashboard when stdout is a terminal
  and `--quiet` is not set. Automatically falls back to `plain` when stdout is
  redirected/piped, or in a non-interactive environment.
- **`plain`** — conventional line-by-line output (verbose items by default,
  `--quiet` hides item lines). This is also the non-TTY fallback.
- **`json`** — newline-delimited JSON (NDJSON) events on stdout, ending with a
  `summary` object; works when piped. Human-readable status lines are not
  printed in this mode. Setup errors still go to stderr with exit 2.

`--log-file` still writes its filtered UTF-8 report in every mode, and
`--log-level` still controls only that report file. See
[Reporting and log levels](reporting.md) for report files and log-level
filtering.

## Interactive TUI

The dashboard shows a compact pixel-art PIXMOV logo in the header alongside
version, mode, status, phase and roots; phase-aware overall progress with ETA
estimate; live statistics (copied/would copy, duplicates, bursts, similars,
unsupported, missing date, errors, bytes copied/planned, skipped bytes); a
rolling 60-second throughput chart with files/s, MB/s, average rate, elapsed
and active phase; and a scrollable colour-coded activity log (COPY/PLAN green,
DUPLICATE yellow, BURST magenta, SIMILAR cyan, BEST-SHOT green, skipped grey,
ERROR/RUN ERROR red). Each activity row shows **both source and destination** (or skip
reason/kept path); `D` additionally reveals entry sizes. The activity title
explicitly shows `Filter: <filter>` and `Follow: ON` or
`Follow: PAUSED (Space to resume)` — pausing only freezes auto-scroll, not
processing. The `Skipped` filter is an umbrella view of every skip category
(duplicates, bursts, similars, unsupported, missing date, special) and matches
the `Skipped` statistics; when a filter matches no entries while activity
exists, the log shows `No activity matches this filter`.

Activity history is bounded in memory: the combined log keeps the most recent
2,000 entries, and each filter retains its own 2,000 matching entries so a
filter's history is not evicted by activity in other categories. The optional
log file remains complete; dropped UI events are reported in the footer. The
engine runs on a worker thread with a bounded event channel, terminal redraws
are throttled (~10 fps), and the terminal is restored on completion,
cancellation, errors and panics. After the dashboard exits, a coloured visual
completion box is printed to normal terminal scrollback with a status headline,
a compact results grid (scanned/transferred/planned, duplicates/bursts/similars,
unsupported/missing/special, failed/run errors), copied/planned bytes, elapsed
time, throughput and a pointer to the full index diagnostics printed below.
The full layout keeps statistics compact and gives the reclaimed rows to the
live activity log.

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

Cancellation sets the existing engine cancellation flag; the current item or
staged copy finishes cleanly, uncommitted staging files are removed, the
dashboard restores the terminal, prints the interrupted summary, and exits
`130`.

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

Item `status` values are `copy`, `plan`, `duplicate`, `burst`, `similar`,
`unsupported`, `missing-date`, `special`, `error`; paths use the same escaped
form as reports. The final `summary` includes complete counters, index
diagnostics and timing durations in seconds. Exit codes are unchanged.

---
[Documentation index](README.md) · [Pixmov](../README.md)
