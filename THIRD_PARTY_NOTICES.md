# Third-party notices

Pixmov's optional smart best-shot mode bundles the models and runtime below.
Full license texts are shipped in `crates/pixmov-core/models/`.

## ONNX Runtime

- **Component:** ONNX Runtime (CPU build linked into Pixmov release binaries via
  the `ort` / `ort-sys` crates)
- **License:** MIT — `crates/pixmov-core/models/LICENSE-ONNX-Runtime.txt`
- **Rust bindings:** `ort` 2.0.0-rc.15 (MIT OR Apache-2.0) — license texts
  `LICENSE-ort-MIT.txt`, `LICENSE-ort-APACHE.txt`, `LICENSE-ort-sys-MIT.txt`
- **Upstream:** https://github.com/microsoft/onnxruntime
- **Notes:** The `ort-sys` build downloads a pinned ONNX Runtime distribution at
  compile time and statically links it for release builds. Runtime inference is
  fully local; telemetry is disabled in the ONNX Runtime environment.

## YuNet face detector

- **File:** `crates/pixmov-core/models/face_detection_yunet_2023mar.onnx`
- **SHA-256:** `8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4`
- **License:** MIT — `crates/pixmov-core/models/LICENSE-YuNet.txt`
- **Upstream:** https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet
- **Purpose:** face detection and 5 facial keypoints for smart best-shot
  analysis.

## MediaPipe Face Mesh (ONNX export)

- **File:** `crates/pixmov-core/models/face_mesh_Nx3x192x192.onnx`
- **SHA-256:** `3ca77cf59c18e4da0eccb46695bf604683fa564253e3385892981a5c274fb10f`
- **License:** Apache-2.0 — `crates/pixmov-core/models/LICENSE-MediaPipe-FaceMesh-ONNX.txt`
- **Upstream:** https://github.com/yakhyo/mediapipe-face-mesh-onnx
  (release tag `weights`)
- **Upstream model:** Google MediaPipe Face Mesh (Apache-2.0), weights sourced
  through PINTO0309's Apache-2.0 ONNX conversion as documented by the upstream
  exporter. The exporter builds the ONNX graph from MediaPipe `.tflite` weights
  and applies no quantization.
- **Purpose:** 468 dense face landmarks for eye openness, mouth/expression
  geometry, head orientation and facial sharpness scoring.

## Sample photographs (probe artifacts)

`probe/bestshot/samples/` contains public-domain / CC0 photographs used only for
local validation and screenshots; see `probe/bestshot/samples/SOURCES.md` for
attribution and licenses. They are not bundled into the Pixmov binary.
