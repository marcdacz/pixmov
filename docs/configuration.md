# Configuration

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

Create an optional `pixmov.conf` with `key = "value"` entries and `#` comments.
Any path passed to `--config` is accepted; the conventional name is
`pixmov.conf`.

## Example

```toml
# pixmov.conf
template = "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}"
missing_date = "mtime"            # default; use "skip" to omit undated files
log_level = "info"
skip_bursts = true
burst_window_seconds = 2
burst_threshold = 12
best_shot = "basic"               # off, basic, or smart
best_shot_profile = "auto"        # auto, portrait, or group
mode = "copy"                     # copy (default) or move
clean_source_duplicates = false   # remove verified duplicate sources (opt-in)
reclassify = true                 # correct destination extension from detected format
# Default false. True writes directly into the final target instead of
# staging: faster on FAT32/exFAT, but the target is visible while copying
# and a crash may leave a partial target. Existing targets are never
# overwritten.
inplace = false
```

## Keys

| Key | Allowed values | Default |
| --- | --- | --- |
| `template` | Complete folder + filename template | `{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}` |
| `missing_date` | `skip`, `mtime`, `mtime-utc` | `mtime` (local file modification-time wall clock) |
| `log_level` | `info`, `skipped`, `error`, `issues` | `info` |
| `skip_bursts` | boolean `true` / `false` | `true` |
| `burst_window_seconds` | finite non-negative number | `2` |
| `burst_threshold` | integer `0`–`64` | `12` |
| `best_shot` | `off`, `basic`, `smart` | `basic` |
| `best_shot_profile` | `auto`, `portrait`, `group` | `auto` |
| `mode` | `copy`, `move` | `copy` |
| `clean_source_duplicates` | boolean `true` / `false` | `false` |
| `reclassify` | boolean `true` / `false` | `true` (detect actual format and correct destination extension) |
| `inplace` | boolean `true` / `false` | `false` (staged verified publication; `true` writes directly into the final target instead of staging) |

## Validation and precedence

- Explicit CLI flags override the configuration file, which overrides built-in
  defaults. The `--inplace` and `--no-inplace` flags override the `inplace`
  key and are mutually exclusive with each other.
- Unknown keys, malformed syntax, wrong value types (except boolean
  `skip_bursts` and numeric burst keys), and invalid values fail before any
  media or log file is created.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
