# Burst and similar-photo detection

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

Burst frames usually share a capture time but are distinct photos (different
bytes). With `skip_bursts = true` (the default), Pixmov groups photos and keeps
one frame from each group.

![Synthetic example of burst and similar grouping showing kept and skipped frames](assets/pixmov-bursts.png)

*Synthetic example: one frame is kept from each burst/similar group; the rest are skipped.*

## How groups are found

1. **Explicit burst identifiers**: Apple `BurstUUID`
   (`Apple:BurstUUID`), Google Camera `XMP-GCamera:BurstID`, and
   `XMP-GCreations:CameraBurstID`. Photos sharing a non-empty identifier and
   camera identity are grouped regardless of time or visual difference.
2. **Inferred bursts**: photos without an explicit identifier are grouped when
   they share camera identity (trimmed Make, Model and Serial), their capture
   timestamps (including `SubSecTimeOriginal`) fall within
   `burst_window_seconds`, and their 64-bit perceptual dHash values differ by at
   most `burst_threshold` Hamming distance. Candidate discovery is indexed by
   camera and time, and leader/representative clustering compares each candidate
   to a fixed cluster anchor to avoid transitive chains of unrelated photos.

## Kept and skipped frames

For each group of two or more frames, the best-quality frame is kept and the
others are skipped as `SKIP <source> [burst] -> <kept target>` and counted under
`Bursts`. See [Best-shot selection](best-shot.md) for how the kept frame is chosen.

- Visual features come from ExifTool previews/thumbnails when present
  (including `JpgFromRaw`, `PreviewImage`, `JpgFromRaw2` and `ThumbnailImage`
  for camera RAW formats), falling back to the Rust `image` decoder for
  JPEG/PNG/TIFF/GIF/BMP. Photos without decodeable pixels cannot participate in
  inferred grouping (explicit IDs still work).
- If a photo has no reliable capture timestamp (`mtime` fallback), visually
  matching frames are classified as **similar**, not burst: reported as
  `SKIP <source> [similar] -> <kept target>` and counted under `Similar`.
- Only photos participate; videos are unaffected, and files skipped by
  `missing_date = "skip"` do not enter grouping.
- Content duplicates take precedence over burst/similar grouping. Existing
  destination files are never deleted. If the kept frame fails, later frames can
  still be processed.
- Disable grouping with `--keep-bursts` or `skip_bursts = false`. Tune inference
  with `--burst-window` / `--burst-threshold` or the matching config keys.

## Reruns and stored metadata

Perceptual hashes, quality metrics, explicit burst IDs, relation markers
(`burst`/`similar`), burst anchor metadata (capture time and camera
Make/Model/Serial) and the original inferred cluster anchor's dHash
(`anchor_hash`) are stored on kept destination files in the schema-v5 index
(`user_version = 5`).

- v1-v4 indexes migrate automatically on Unix; a Windows build refuses legacy
  v1-v4 indexes and any index whose platform marker differs from the running
  platform with the stable code `INDEX_PLATFORM_MISMATCH`. Legacy
  `burst`/`similar` rows missing anchor metadata are backfilled from the
  destination file on the next run.
- Existing destination burst/similar representatives act as anchors during
  planning, using the recorded cluster anchor hash (or the kept frame's hash for
  legacy rows). Frames in an inferred group stay classified as burst/similar on
  reruns instead of being regrouped and copied. Repeated identical imports are
  idempotent.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)

