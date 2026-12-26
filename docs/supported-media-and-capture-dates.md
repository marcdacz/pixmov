# Supported media and capture dates

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Supported formats

Extensions are matched case-insensitively on the final extension:

| Type | Extensions |
| --- | --- |
| Photos | `jpg`, `jpeg`, `png`, `heic`, `heif`, `tif`, `tiff`, `dng`, `gif` |
| Videos | `mov`, `mp4`, `m4v`, `avi`, `3gp`, `3g2`, `mpg`, `mpeg`, `wmv`, `flv`, `mkv` |

Other files (including XMP sidecars) are reported as unsupported. Live Photo
pairs are treated as independent files. A file whose extension is supported but
whose ExifTool-detected type disagrees is a per-file error.

## Capture date lookup

Pixmov tries fields in this order and reports the matching provenance:

| Media | First | Second | Third |
| --- | --- | --- | --- |
| Photo | EXIF `DateTimeOriginal` (+ `OffsetTimeOriginal`) → `exif-original` | XMP `DateTimeOriginal` → `xmp-original` | EXIF `CreateDate` → `exif-createdate` |
| Video | QuickTime `Keys:CreationDate` → `quicktime-keys` | `UserData:DateTimeOriginal` → `quicktime-userdata` | Movie header `QuickTime:CreateDate` → `quicktime-unzoned` (also used by 3GP/3G2) |
| Video legacy fallbacks | AVI `RIFF:DateCreated` → `riff-datecreated` | WMV `ASF:CreationDate` → `asf-creationdate` | MKV `Info:DateTimeOriginal` → `matroska-datetimeoriginal` |

Date handling rules:

- Dates with an explicit offset keep their recorded local date/time when naming.
- QuickTime dates without a zone are kept as wall time and reported as
  `quicktime-unzoned`; no host timezone conversion is applied.
- Missing, zero (`0000:00:00 00:00:00`), invalid and placeholder dates (year 0,
  `1970-01-01 00:00:00`, `1904-01-01 00:00:00`) are skipped and the next field
  is tried. Sub-second fractions are truncated by the default template.
- Provider failures (missing ExifTool, unreadable file, malformed JSON, invalid
  media) are per-item operational failures, not missing dates.

## Missing dates

MPEG-PS/MPEG (`.mpg`, `.mpeg`) and FLV files usually have no embedded capture
date; GIF photos often lack one too. They use the configured `missing_date`
policy:

| Policy | Behavior |
| --- | --- |
| `mtime` (default) | Use the source file's modification time as host local wall time; provenance `mtime-local` |
| `mtime-utc` | Use the source modification time as UTC wall time; provenance `mtime-utc` |
| `skip` | Skip the file and count it under `missing_date` |

No current timestamp or filename-derived time is substituted. The default
`mtime` policy imports screenshots and other undated files.

## Bursts and best-shot

- [Burst and similar-photo detection](burst-detection.md)
- [Best-shot selection](best-shot.md)

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
