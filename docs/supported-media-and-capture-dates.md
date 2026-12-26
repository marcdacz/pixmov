# Supported media and capture dates

[Documentation index](README.md) · [Pixmov](../README.md)

Extensions are matched case-insensitively on the final extension:

- **Photos:** `jpg`, `jpeg`, `png`, `heic`, `heif`, `tif`, `tiff`, `dng`, `gif`
- **Videos:** `mov`, `mp4`, `m4v`, `avi`, `3gp`, `3g2`, `mpg`, `mpeg`, `wmv`, `flv`, `mkv`

Other files (including XMP sidecars) are reported as unsupported. Live Photo
pairs are treated as independent files. A file selected by extension that
ExifTool identifies as a different/invalid media type is a per-file error.

Capture date precedence and reported provenance:

| Media | First | Second | Third |
| --- | --- | --- | --- |
| Photo | EXIF `DateTimeOriginal` (+ `OffsetTimeOriginal`) → `exif-original` | XMP `DateTimeOriginal` → `xmp-original` | EXIF `CreateDate` → `exif-createdate` |
| Video | QuickTime `Keys:CreationDate` → `quicktime-keys` | `UserData:DateTimeOriginal` → `quicktime-userdata` | Movie header `QuickTime:CreateDate` → `quicktime-unzoned` (also used by 3GP/3G2) |
| Video legacy fallbacks | AVI `RIFF:DateCreated` → `riff-datecreated` | WMV `ASF:CreationDate` → `asf-creationdate` | MKV `Info:DateTimeOriginal` → `matroska-datetimeoriginal` |

MPEG-PS/MPEG (`.mpg`, `.mpeg`) and FLV files usually have no embedded capture
date in ExifTool, so they use the configured `missing_date` policy (`mtime`
local wall time by default). GIF photos use the same policy when they carry no
EXIF/XMP date; `image` decoding for burst/best-shot analysis includes GIF.

- Dates with an explicit offset keep the recorded local date/time when naming.
- QuickTime dates without a zone are preserved as wall time and reported as
  `quicktime-unzoned`; host timezone conversion is not applied.
- Missing, zero (`0000:00:00 00:00:00`), invalid and placeholder dates
  (year 0, `1970-01-01 00:00:00`, `1904-01-01 00:00:00`) are excluded and the
  next field is tried. Fractions of seconds are truncated by the default
  template.
- If every field is absent/invalid: `missing_date = "mtime"` (the default)
  uses the source filesystem modification time converted to the host's local
  wall clock (matching Finder and ExifTool `FileModifyDate` display) and
  reports `mtime-local` — this imports screenshots and other undated files
  without relying on filenames. `missing_date = "mtime-utc"` uses UTC wall time
  (`mtime-utc`) for timezone-independent naming; `missing_date = "skip"` (or
  `--missing-date skip`) skips the file and counts it under `missing_date`. No
  current timestamp or filename-derived time is substituted.
- Provider failures (missing ExifTool, unreadable file, malformed JSON, invalid
  media) are operational per-item failures, not missing dates.

## Burst and similar-photo detection

Burst frames are often written with the same or nearby capture time while
still being distinct photos (different bytes). With `skip_bursts = true` (the
default), Pixmov groups photos in two stages:

1. **Explicit burst identifiers** — verified provider fields take priority:
   Apple `BurstUUID` (`Apple:BurstUUID`), Google Camera
   `XMP-GCamera:BurstID`, and `XMP-GCreations:CameraBurstID`. Photos sharing a
   non-empty identifier (and camera identity) are grouped regardless of time
   or visual difference.
2. **Inferred bursts** — photos without an explicit identifier are grouped
   only when they share the same camera identity (trimmed Make, Model and
   Serial), their capture timestamps (including `SubSecTimeOriginal`) fall
   within `burst_window_seconds`, and their 64-bit perceptual dHash values
   differ by at most `burst_threshold` Hamming distance. Candidate discovery
   is indexed by camera + time and only temporal neighbours are decoded.
   Leader/representative clustering compares each candidate to a fixed cluster
   anchor, preventing transitive chains of unrelated photos.

For every group of two or more frames, Pixmov chooses the **best-quality**
frame using a heuristic from the thumbnail (Laplacian-variance sharpness,
exposure and pixel resolution; ties break to stable source path order), keeps
that frame, and skips the other frames. Skipped frames are reported as
`SKIP <source> [burst] -> <kept target>` and counted in the `Bursts` counter.

Visual features come from ExifTool embedded previews/thumbnails when present,
falling back to the Rust `image` decoder for JPEG/PNG/TIFF/GIF; photos without
decodeable pixels simply cannot participate in inferred grouping (explicit
IDs still work). If a photo has no reliable capture timestamp (`mtime`
fallback), visually matching frames are classified as **similar**, not burst:
they are reported as `SKIP <source> [similar] -> <kept target>` and counted in
the `Similar` counter.

Only photos participate; videos are unaffected, and files skipped by
`missing_date = "skip"` do not enter grouping.
Content duplicates still take precedence over burst/similar grouping, and
existing destination files are never deleted. If the kept frame fails, later
frames can still be processed. Disable grouping per run with `--keep-bursts`
or persistently with `skip_bursts = false` in `pixmov.conf`; tune inference
with `--burst-window`/`--burst-threshold` or the matching config keys.
Perceptual hashes, quality metrics, explicit burst IDs, relation markers
(`burst`/`similar`), burst anchor metadata (capture time and camera
Make/Model/Serial) and the original inferred cluster anchor's dHash
(`anchor_hash`) are persisted on kept destination files in the schema-v4
index (`user_version = 4`; v1/v2/v3 indexes are migrated automatically, and
legacy `burst`/`similar` rows missing anchor metadata are backfilled from the
destination file on the next run). Existing destination burst/similar
representatives act as anchors during planning, using the recorded cluster
anchor hash (falling back to the kept frame's hash for legacy rows), so every
frame in an inferred group — regardless of group size — stays classified as
burst/similar on every rerun instead of being regrouped and copied. Repeated
identical imports are idempotent.

## Best-shot selection

For every burst/similar group, the best-shot selector chooses which frame is
kept. It is **on by default in `basic` mode**, deterministic, and never
modifies the burst grouping itself.

- **`basic` (default)** — pure Rust technical analysis: Laplacian-variance
  sharpness, Tenengrad gradient energy, directional balance (motion-blur
  indicator), exposure mean with highlight/shadow clipping, noise estimate on
  flat regions and resolution. When the image cannot be decoded, it falls back
  to the existing stored visual quality score.
- **`smart`** — `smart-face-v2` runs bundled local models on the decoded image:
  YuNet face detection (MIT) and MediaPipe Face Mesh 468 landmarks (Apache-2.0)
  via statically linked ONNX Runtime (MIT, telemetry disabled). Per-face score
  weights are 20% facial-crop sharpness, 25% eye openness (EAR), 20%
  mouth/expression geometry, 10% visibility/confidence, 10% per-face crop
  exposure (landmark-bounded luma with highlight/shadow clipping) and 15%
  head/gaze orientation (roll + yaw-away). In multi-face group frames, each
  fraction of primary faces looking away applies an additional `-8` point
  group-gaze penalty. Images without confident faces (or if smart analysis
  cannot run) fall back to basic technical scoring with an explicit reason. No
  network calls occur during analysis.
- **`off`** — restores the legacy sharpness/exposure/resolution quality
  heuristic and emits no best-shot record.
- **Profiles** — `auto` (technical/face fallback, group aggregation when
  multiple faces are present), `portrait` (single-primary-face focus) and
  `group` (50% average primary-face quality, 35% worst primary face, 15%
  technical score). Primary faces are filtered so tiny background faces do not
  dominate.

Each group emits a `BEST-SHOT` record with mode, profile, model version,
selected frame/target, score, confidence and the ranked frames with reasons.
Smart analyses also include per-face breakdowns (left-to-right score, confidence,
sharpness, eyes, mouth, exposure, orientation, visibility, looking-away bool and
reasons) in the plain/log `faces=[...]` segment and in the JSON `faces` array
for every ranked frame. It is printed in plain output (unless `--quiet`),
written to `--log-file` at `info` level, emitted as a `best_shot` NDJSON event
in `--output json`, and shown as a green `BEST-SHOT` row in the TUI. The chosen kept frame is copied
and logged by the normal `COPY`/`PLAN` event; lower-ranked frames remain
`[burst]`/`[similar]` skips (never exact duplicates).

**Known limitations of this first release:** smart analysis is per-image; it
does not persist an inference cache across runs (each burst group is analyzed
once per run) and does not maintain cross-frame identity tracks for subject
association. A destination file that the user manually replaces is reconciled
into the index by signature/content change, but its burst metadata is cleared
until recomputed. The full license texts and model hashes are in
`THIRD_PARTY_NOTICES.md` and `crates/pixmov-core/models/`.

---
[Documentation index](README.md) · [Pixmov](../README.md)
