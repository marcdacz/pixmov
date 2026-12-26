# Naming templates

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

Templates are relative to `DESTINATION`. Braces mark tokens; literal text,
spaces and separators are preserved.

## Tokens

| Token | Value for a September 9, 2012 07:36:11 capture |
| --- | --- |
| `{YYYY}` | `2012` |
| `{MM}` | `09` (month) |
| `{MMM}` | `Sep` (fixed English abbreviations `Jan`..`Dec`) |
| `{DD}` | `09` |
| `{HH}` | `07` (24-hour) |
| `{mm}` | `36` (minute) |
| `{ss}` | `11` |
| `{ext}` | Lowercase original extension, e.g. `jpg` |

## Examples

Default template for a September 9, 2012 07:36:11 capture:

```text
/Events/2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
```

Custom folder and filename patterns:

```sh
pixmov ./camera-card /Events \
  --folder-format '{YYYY}/{MM}_{MMM}' \
  --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'
```

Result: `/Events/2012/09_Sep/2012-09-09 07.36.11.jpg`.

## Rules

- The complete template (or config `template`) is split at its final `/` into
  folder and filename patterns; a template without `/` uses the destination
  root.
- `--folder-format` and `--file-format` replace the corresponding pattern
  independently; both are mutually exclusive with `--template`.
- Folder patterns may contain `/` separators. Filename patterns must be a
  single filename without separators and must end in `.{ext}`.
- `--folder-format .` places files directly in the destination root.
- Rejected: absolute paths, empty segments, `.`/`..` traversal segments, unknown
  tokens, unbalanced braces, control characters, the reserved top-level
  `.pixmov` directory, and over-long components/paths. Rendered targets with
  invalid names are reported as item errors.
- Missing dates follow the configured `missing_date` policy ([Missing dates](supported-media-and-capture-dates.md#missing-dates)).
  No current timestamp is substituted.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
