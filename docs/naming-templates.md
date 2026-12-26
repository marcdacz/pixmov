# Naming templates

[Documentation index](README.md) · [Pixmov](../README.md)

Templates are always relative to `DESTINATION`. Braces identify tokens; literal
text, spaces and separators are preserved.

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

The default template renders that capture as:

```text
/Events/2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
```

A simple custom example:
`--folder-format '{YYYY}/{MM}_{MMM}' --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'`
yields `/Events/2012/09_Sep/2012-09-09 07.36.11.jpg`.

Rules and validation:

- The complete template (or config `template`) is split at its final `/` into
  folder and filename patterns; a template without `/` uses the destination
  root.
- `--folder-format` and `--file-format` independently replace the corresponding
  pattern; both are mutually exclusive with `--template`.
- Folder patterns may contain `/` separators. Filename patterns must be a
  single filename without separators and must end in `.{ext}`. No format
  conversion occurs.
- `--folder-format .` normalizes to the destination root.
- Absolute paths, empty segments, `.`/`..` traversal segments, unknown tokens,
  unbalanced braces, control characters, the reserved top-level `.pixmov`
  directory and over-long components/paths are rejected or reported as item
  errors for rendered targets.
- Missing dates use the configured policy below; no current timestamp is ever
  substituted.

---
[Documentation index](README.md) · [Pixmov](../README.md)
