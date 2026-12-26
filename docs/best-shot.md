# Best-shot selection

[Documentation](../README.md#documentation) · [Pixmov](../README.md)

For every [burst or similar group](burst-detection.md), the best-shot selector chooses
which frame is kept. It is **on by default in `basic` mode**, deterministic, and does not
change burst grouping.

![Synthetic example of best-shot ranking three burst frames in smart mode](assets/pixmov-bestshot.png)

*Synthetic example: smart mode ranks three burst frames and keeps the highest-scoring one.*

## Modes

| Mode | Behavior |
| --- | --- |
| `basic` (default) | Pure Rust technical analysis: Laplacian-variance sharpness, Tenengrad gradient energy, directional balance (motion-blur indicator), exposure mean with highlight/shadow clipping, noise on flat regions and resolution. Falls back to the stored visual quality score if the image cannot be decoded. |
| `smart` | `smart-face-v2` runs bundled local models on the decoded image: YuNet face detection (MIT) and MediaPipe Face Mesh 468 landmarks (Apache-2.0) via statically linked ONNX Runtime (MIT, telemetry disabled). Images without confident faces, or if analysis cannot run, fall back to basic scoring with an explicit reason. No network calls occur. |
| `off` | Restores the legacy sharpness/exposure/resolution quality heuristic and emits no best-shot record. |

## Smart scoring

Per-face score weights:

| Signal | Weight |
| --- | ---: |
| Facial-crop sharpness | 20% |
| Eye openness (EAR) | 25% |
| Mouth/expression geometry | 20% |
| Visibility/confidence | 10% |
| Per-face crop exposure | 10% |
| Head/gaze orientation (roll + yaw-away) | 15% |

In multi-face group frames, each fraction of primary faces looking away adds a
`-8` point group-gaze penalty.

## Profiles

| Profile | Behavior |
| --- | --- |
| `auto` | Technical/face fallback; group aggregation when multiple faces are present |
| `portrait` | Single-primary-face focus |
| `group` | 50% average primary-face quality, 35% worst primary face, 15% technical score |

Primary faces are filtered so tiny background faces do not dominate.

## Output and limitations

- Each group emits a `BEST-SHOT` record with mode, profile, model version,
  selected frame/target, score, confidence, ranked frames and reasons.
- Smart analyses include per-face breakdowns (score, confidence, sharpness,
  eyes, mouth, exposure, orientation, visibility, looking-away, reasons) in the
  plain/log `faces=[...]` segment and JSON `faces` array.
- Records appear in plain output (unless `--quiet`), `--log-file` at `info`
  level, NDJSON as `best_shot`, and as a green `BEST-SHOT` row in the TUI.
- The kept frame is copied and logged as normal `COPY`/`PLAN`; lower-ranked
  frames remain `[burst]`/`[similar]` skips.
- Smart analysis is per-image (no persistent inference cache across runs) and
  does not maintain cross-frame identity tracks. A destination file replaced
  manually is reconciled by signature/content, but its burst metadata is cleared
  until recomputed.
- Full license texts and model hashes are in `THIRD_PARTY_NOTICES.md` and
  `crates/pixmov-core/models/`.

---
[Documentation](../README.md#documentation) · [Pixmov](../README.md)

