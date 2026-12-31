# Supported media and capture dates

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

## Supported formats

Extensions are matched case-insensitively on the final extension:

| Type | Extensions |
| --- | --- |
| Photos | `jpg`, `jpeg`, `png`, `heic`, `heif`, `tif`, `tiff`, `dng`, `gif`, `bmp` |
| Camera RAW | `nef`, `nrw`, `cr2`, `cr3`, `crw`, `arw`, `sr2`, `srf`, `raf`, `orf`, `rw2`, `rwl`, `pef`, `srw`, `x3f`, `3fr`, `iiq`, `mrw` |
| Videos | `mov`, `mp4`, `m4v`, `avi`, `3gp`, `3g2`, `mpg`, `mpeg`, `wmv`, `flv`, `mkv` |

Other files (including XMP sidecars) are reported as unsupported. Live Photo
pairs are treated as independent files. A file whose extension is supported but
whose ExifTool-detected type disagrees is a per-file error.

Camera RAW support uses ExifTool for format validation, EXIF capture dates,
camera identity and embedded JPEG previews (`JpgFromRaw`, `PreviewImage`,
`JpgFromRaw2`, `ThumbnailImage`). Pixmov copies the original RAW bytes
unchanged and does not perform full RAW sensor development; burst/best-shot
analysis uses the embedded preview when available. RAW files without an
embedded preview still copy with metadata/date capture but cannot participate
in inferred burst grouping or best-shot scoring.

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

## Mislabeled media and format correction

By default, `reclassify = true` (CLI `--reclassify`) uses ExifTool's detected
media `FileType` to correct the destination extension and metadata kind:

- **Mismatched supported extensions**: TIFF data named `.jpg` is copied as
  `.tif`; PNG data named `.jpg` as `.png`; 3GP data named `.mov` as `.3gp`;
  RAW containers are corrected to their canonical extension (for example
  `NEF` → `.nef`).
- **Unknown or missing extensions**: `.bin` containing JPEG becomes `.jpg`;
  `.dat` containing 3G2 becomes `.3g2`; extensionless PNG becomes `.png`.
- **Matching aliases are preserved**: `.jpeg`, `.tiff`, and `.mpeg` keep their
  source spelling.
- **Metadata is still captured** from the source content; capture-date
  selection uses the detected kind (photo or video), and the destination
  template `{ext}` uses the corrected extension.
- **Source files are never renamed or modified**: only the destination
  filename extension changes.
- **AppleDouble/MacOS sidecar names and obvious junk names** (`.DS_Store`,
  `._*`, `Thumbs.db`, `desktop.ini`, `.localized`) are ignored and skipped
  during scanning; they are never treated as media or reported as items. The
  `MACOS` detection rule still applies to files probed during reclassification,
  so mislabeled sidecar content is reported unsupported. `.thm` and other
  non-media formats remain unsupported.
- **Corrupt or empty files** still report `METADATA_FAILED`.
- Use `--no-reclassify` (or `reclassify = false`) to require the source
  extension to agree with the detected format; mismatches then report
  `INVALID_MEDIA` and unknown extensions remain unsupported.

## Bursts and best-shot

- [Burst and similar-photo detection](burst-detection.md)
- [Best-shot selection](best-shot.md)

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)
