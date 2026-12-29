//! Smart best-shot analysis with embedded face models.
//!
//! Builds on [`crate::bestshot`]'s technical scoring: a YuNet face detector
//! locates faces in the frame, then a MediaPipe FaceMesh model measures
//! per-face quality (eye openness, mouth state, head orientation, focus and
//! visibility). Both ONNX models are embedded in the binary and run locally
//! through ONNX Runtime via `ort`; the environment is created with telemetry
//! disabled, so analysis performs no network access.

use image::{imageops::FilterType, DynamicImage, RgbImage};
use ort::{session::Session, value::Tensor};

use crate::bestshot::{BasicScore, BestShotProfile};

/// Version tag for the smart face scoring model.
pub const SMART_MODEL_VERSION: &str = "smart-face-v2";

/// Embedded YuNet face-detection model (OpenCV Zoo `face_detection_yunet_2023mar`).
const YUNET: &[u8] = include_bytes!("../models/face_detection_yunet_2023mar.onnx");
/// Embedded MediaPipe face-mesh model (`face_mesh_Nx3x192x192`).
const FACE_MESH: &[u8] = include_bytes!("../models/face_mesh_Nx3x192x192.onnx");

/// Letterbox canvas size for YuNet input.
const YUNET_CANVAS: usize = 640;
/// YuNet feature-map strides.
const YUNET_STRIDES: [(usize, &str, &str, &str, &str); 3] = [
    (8, "cls_8", "obj_8", "bbox_8", "kps_8"),
    (16, "cls_16", "obj_16", "bbox_16", "kps_16"),
    (32, "cls_32", "obj_32", "bbox_32", "kps_32"),
];
/// Minimum YuNet detection score (`sqrt(cls * obj)`).
const YUNET_SCORE_THRESHOLD: f32 = 0.6;
/// IoU threshold for YuNet non-maximum suppression.
const YUNET_NMS_IOU: f32 = 0.3;
/// Maximum number of faces kept after NMS.
const YUNET_MAX_FACES: usize = 20;
/// Face-mesh crop size in pixels.
const MESH_CROP: usize = 192;
/// Number of face-mesh landmarks.
const MESH_LANDMARK_COUNT: usize = 468;
/// Minimum face-mesh probability to trust a face's landmarks.
const MESH_MIN_PROB: f32 = 0.5;
/// Maximum number of reasons reported per analysis.
const MAX_REASONS: usize = 8;

/// Outcome of one smart best-shot evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartAnalysis {
    /// Composite score in `[0.0, 100.0]` (higher = better frame).
    pub score: f64,
    /// Confidence in the score in `[0.0, 1.0]`.
    pub confidence: f64,
    /// Short human-readable observations about the frame.
    pub reasons: Vec<String>,
    /// Number of faces used for scoring.
    pub faces: usize,
    /// Per-face detail breakdown for the primary faces, sorted left to
    /// right by face position. Empty on technical fallbacks.
    pub face_details: Vec<FaceDetail>,
}

/// Per-face scoring detail exposed for logs and JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct FaceDetail {
    /// Face score in `[0.0, 100.0]`.
    pub score: f64,
    /// Face confidence in `[0.0, 1.0]`.
    pub confidence: f64,
    /// Sharpness component in `[0.0, 100.0]`.
    pub sharpness: f64,
    /// Eye-openness component in `[0.0, 100.0]`.
    pub eyes: f64,
    /// Mouth component in `[0.0, 100.0]`.
    pub mouth: f64,
    /// Per-face exposure component in `[0.0, 100.0]`.
    pub exposure: f64,
    /// Head-orientation component in `[0.0, 100.0]`.
    pub orientation: f64,
    /// Visibility component in `[0.0, 100.0]`.
    pub visibility: f64,
    /// True when the face yaw proxy exceeds the looking-away threshold.
    pub looking_away: bool,
    /// Human-readable observations for this face.
    pub reasons: Vec<String>,
}

impl FaceDetail {
    /// Compact one-line human-readable breakdown for logs/JSON.
    pub fn format_log(&self) -> String {
        let reasons: Vec<String> = self.reasons.iter().map(|r| escape_reason(r)).collect();
        format!(
            "score={} conf={} sharp={} eyes={} mouth={} expo={} orient={} vis={} looking_away={} reasons=[{}]",
            fmt_component(self.score, 1),
            fmt_component(self.confidence, 2),
            fmt_component(self.sharpness, 1),
            fmt_component(self.eyes, 1),
            fmt_component(self.mouth, 1),
            fmt_component(self.exposure, 1),
            fmt_component(self.orientation, 1),
            fmt_component(self.visibility, 1),
            self.looking_away,
            reasons.join("; ")
        )
    }
}

/// Escape delimiters and control characters so `FaceDetail::format_log`
/// stays one compact line.
fn escape_reason(reason: &str) -> String {
    let mut out = String::with_capacity(reason.len());
    for ch in reason.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            ';' => out.push_str("\\;"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
    }
    out
}

/// Format a component value with fixed decimals; non-finite values print
/// as zero so logs stay well-formed.
fn fmt_component(value: f64, decimals: usize) -> String {
    let safe = if value.is_finite() { value } else { 0.0 };
    format!("{safe:.decimals$}")
}

/// Lazily initialized ONNX Runtime environment and model sessions.
struct SmartModels {
    _env: ort::environment::Environment,
    yunet: Session,
    facemesh: Session,
}

static MODELS: std::sync::OnceLock<Result<std::sync::Mutex<SmartModels>, String>> =
    std::sync::OnceLock::new();

/// Get the shared model sessions, loading them on first use.
fn models() -> Result<&'static std::sync::Mutex<SmartModels>, String> {
    MODELS
        .get_or_init(|| {
            let env = ort::init()
                .with_telemetry(false)
                .build()
                .map_err(|e| e.to_string())?;
            let yunet = Session::builder(&env)
                .map_err(|e| e.to_string())?
                .with_intra_threads(2)
                .map_err(|e| e.to_string())?
                .commit_from_memory(YUNET)
                .map_err(|e| e.to_string())?;
            let facemesh = Session::builder(&env)
                .map_err(|e| e.to_string())?
                .with_intra_threads(2)
                .map_err(|e| e.to_string())?
                .commit_from_memory(FACE_MESH)
                .map_err(|e| e.to_string())?;
            Ok(std::sync::Mutex::new(SmartModels {
                _env: env,
                yunet,
                facemesh,
            }))
        })
        .as_ref()
        .map_err(|e| e.clone())
}

/// A detected face with coordinates in original image pixels.
#[derive(Debug, Clone)]
struct FaceBox {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    score: f32,
    /// Five YuNet keypoints: right eye, left eye, nose tip, mouth corners.
    keypoints: [(f32, f32); 5],
}

impl FaceBox {
    fn area(&self) -> f32 {
        (self.x2 - self.x1).max(0.0) * (self.y2 - self.y1).max(0.0)
    }
}

/// A face-mesh-scored face: its box area, x-center and quality metrics.
struct ScoredFace {
    area: f32,
    /// Face-box center x in original image pixels.
    x_center: f32,
    quality: FaceQuality,
}

/// Per-face quality derived from mesh landmarks and the face crop.
#[derive(Debug, Clone)]
struct FaceQuality {
    score: f64,
    confidence: f64,
    /// Sharpness component in `[0.0, 100.0]`.
    sharpness: f64,
    /// Eye-openness component in `[0.0, 100.0]`.
    eyes: f64,
    /// Mouth component in `[0.0, 100.0]`.
    mouth: f64,
    /// Per-face exposure component in `[0.0, 100.0]`.
    exposure: f64,
    /// Head-orientation component in `[0.0, 100.0]`.
    orientation: f64,
    /// Visibility component in `[0.0, 100.0]`.
    visibility: f64,
    /// True when the yaw proxy exceeds the looking-away threshold.
    looking_away: bool,
    reasons: Vec<String>,
}

/// Letterbox target dimensions and scale for an image of the given size.
fn letterbox_size(w: u32, h: u32) -> (u32, u32, f32) {
    let scale = (YUNET_CANVAS as f32 / w as f32).min(YUNET_CANVAS as f32 / h as f32);
    let new_w = ((w as f32 * scale).round().max(1.0)) as u32;
    let new_h = ((h as f32 * scale).round().max(1.0)) as u32;
    (new_w, new_h, scale)
}

/// Face roll angle in radians from the YuNet eye keypoints (keypoint 0 is
/// the right eye, 1 the left eye). Degenerate keypoint pairs stay level.
fn face_roll_angle(face: &FaceBox) -> f32 {
    let dx = face.keypoints[1].0 - face.keypoints[0].0;
    let dy = face.keypoints[1].1 - face.keypoints[0].1;
    if dx * dx + dy * dy > 1e-6 {
        dy.atan2(dx)
    } else {
        0.0
    }
}

/// Intersection-over-union of two face boxes.
fn iou(a: &FaceBox, b: &FaceBox) -> f32 {
    let inter =
        (a.x2.min(b.x2) - a.x1.max(b.x1)).max(0.0) * (a.y2.min(b.y2) - a.y1.max(b.y1)).max(0.0);
    let union = a.area() + b.area() - inter;
    if union > 0.0 {
        inter / union
    } else {
        0.0
    }
}

/// Greedy non-maximum suppression: sort by score descending, drop boxes
/// overlapping a kept box above the IoU threshold, keep at most
/// [`YUNET_MAX_FACES`].
fn non_max_suppression(mut faces: Vec<FaceBox>) -> Vec<FaceBox> {
    faces.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<FaceBox> = Vec::new();
    for face in faces {
        if !kept.iter().any(|k| iou(k, &face) > YUNET_NMS_IOU) {
            kept.push(face);
            if kept.len() >= YUNET_MAX_FACES {
                break;
            }
        }
    }
    kept
}

/// Run YuNet face detection on a full RGB image, returning faces in original
/// image pixel coordinates.
fn detect_faces(rgb: &RgbImage) -> Result<Vec<FaceBox>, String> {
    let (img_w, img_h) = (rgb.width(), rgb.height());
    if img_w == 0 || img_h == 0 {
        return Ok(Vec::new());
    }

    // Letterbox: uniform scale into the 640x640 canvas, pasted at (0, 0).
    let (new_w, new_h, scale) = letterbox_size(img_w, img_h);
    let resized = image::imageops::resize(rgb, new_w, new_h, FilterType::Triangle);

    // CHW tensor in BGR channel order with pixel values 0..255 (unnormalized).
    let plane = YUNET_CANVAS * YUNET_CANVAS;
    let mut data = vec![0f32; 3 * plane];
    for y in 0..new_h {
        for x in 0..new_w {
            let pixel = resized.get_pixel(x, y).0;
            let dst = y as usize * YUNET_CANVAS + x as usize;
            data[dst] = f32::from(pixel[2]); // B
            data[plane + dst] = f32::from(pixel[1]); // G
            data[2 * plane + dst] = f32::from(pixel[0]); // R
        }
    }

    let input = Tensor::from_array((
        [1usize, 3, YUNET_CANVAS, YUNET_CANVAS],
        data.into_boxed_slice(),
    ))
    .map_err(|e| e.to_string())?;
    let mut guard = models()?.lock().map_err(|e| e.to_string())?;
    let outputs = guard
        .yunet
        .run(ort::inputs![input])
        .map_err(|e| e.to_string())?;

    let inv_scale = 1.0 / scale;
    let mut faces = Vec::new();
    for &(stride, cls_name, obj_name, bbox_name, kps_name) in &YUNET_STRIDES {
        let cols = YUNET_CANVAS / stride;
        let rows = YUNET_CANVAS / stride;
        let cls = outputs
            .get(cls_name)
            .ok_or_else(|| format!("missing YuNet output {cls_name}"))?
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?
            .1;
        let obj = outputs
            .get(obj_name)
            .ok_or_else(|| format!("missing YuNet output {obj_name}"))?
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?
            .1;
        let bbox = outputs
            .get(bbox_name)
            .ok_or_else(|| format!("missing YuNet output {bbox_name}"))?
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?
            .1;
        let kps = outputs
            .get(kps_name)
            .ok_or_else(|| format!("missing YuNet output {kps_name}"))?
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?
            .1;
        for r in 0..rows {
            for c in 0..cols {
                let idx = r * cols + c;
                let cls_score = cls[idx].clamp(0.0, 1.0);
                let obj_score = obj[idx].clamp(0.0, 1.0);
                let score = (cls_score * obj_score).sqrt();
                if score < YUNET_SCORE_THRESHOLD {
                    continue;
                }
                let s = stride as f32;
                let cx = (c as f32 + bbox[idx * 4]) * s;
                let cy = (r as f32 + bbox[idx * 4 + 1]) * s;
                let w = bbox[idx * 4 + 2].exp() * s;
                let h = bbox[idx * 4 + 3].exp() * s;
                let mut keypoints = [(0f32, 0f32); 5];
                for n in 0..5 {
                    keypoints[n] = (
                        (kps[idx * 10 + 2 * n] + c as f32) * s,
                        (kps[idx * 10 + 2 * n + 1] + r as f32) * s,
                    );
                }
                // Map from the padded 640 space back to original pixels.
                let x1 = ((cx - w / 2.0) * inv_scale).clamp(0.0, img_w as f32);
                let y1 = ((cy - h / 2.0) * inv_scale).clamp(0.0, img_h as f32);
                let x2 = ((cx + w / 2.0) * inv_scale).clamp(0.0, img_w as f32);
                let y2 = ((cy + h / 2.0) * inv_scale).clamp(0.0, img_h as f32);
                if x2 <= x1 || y2 <= y1 {
                    continue;
                }
                faces.push(FaceBox {
                    x1,
                    y1,
                    x2,
                    y2,
                    score,
                    keypoints: keypoints.map(|(kx, ky)| (kx * inv_scale, ky * inv_scale)),
                });
            }
        }
    }

    Ok(non_max_suppression(faces))
}

/// One bilinear tap from an interleaved RGB image; out of bounds is zero.
fn sample_at(raw: &[u8], w: u32, h: u32, x: i32, y: i32) -> [f32; 3] {
    if x < 0 || y < 0 || u32::try_from(x).is_err() || u32::try_from(y).is_err() {
        return [0.0; 3];
    }
    let x = x as u32;
    let y = y as u32;
    if x >= w || y >= h {
        return [0.0; 3];
    }
    let idx = (y as usize * w as usize + x as usize) * 3;
    [
        f32::from(raw[idx]),
        f32::from(raw[idx + 1]),
        f32::from(raw[idx + 2]),
    ]
}

/// Bilinear sample from an interleaved RGB image; out-of-bounds taps are 0.
fn bilinear_sample(raw: &[u8], w: u32, h: u32, x: f32, y: f32) -> [f32; 3] {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let p00 = sample_at(raw, w, h, x0, y0);
    let p10 = sample_at(raw, w, h, x0 + 1, y0);
    let p01 = sample_at(raw, w, h, x0, y0 + 1);
    let p11 = sample_at(raw, w, h, x0 + 1, y0 + 1);
    let mut out = [0f32; 3];
    for c in 0..3 {
        let top = p00[c] * (1.0 - fx) + p10[c] * fx;
        let bottom = p01[c] * (1.0 - fx) + p11[c] * fx;
        out[c] = top * (1.0 - fy) + bottom * fy;
    }
    out
}

/// Inverse-bilinear rotated crop of a face region as 192x192 RGB (0..255).
///
/// The crop is centered on the face box, spans 1.5x the box size, and is
/// rotated by the face roll angle so the eye line becomes horizontal.
fn crop_face(rgb: &RgbImage, face: &FaceBox) -> Vec<[f32; 3]> {
    let (img_w, img_h) = (rgb.width(), rgb.height());
    let side = 1.5 * (face.x2 - face.x1).max(face.y2 - face.y1).max(1.0);
    let cx = (face.x1 + face.x2) / 2.0;
    let cy = (face.y1 + face.y2) / 2.0;
    let angle = face_roll_angle(face);
    let scale = MESH_CROP as f32 / side;
    let cos = angle.cos();
    let sin = angle.sin();
    let center = MESH_CROP as f32 / 2.0;
    let raw = rgb.as_raw();
    let mut out = vec![[0f32; 3]; MESH_CROP * MESH_CROP];
    for v in 0..MESH_CROP {
        for u in 0..MESH_CROP {
            let dx = u as f32 - center;
            let dy = v as f32 - center;
            let src_x = cx + (cos * dx - sin * dy) / scale;
            let src_y = cy + (sin * dx + cos * dy) / scale;
            out[v * MESH_CROP + u] = bilinear_sample(raw, img_w, img_h, src_x, src_y);
        }
    }
    out
}

/// Euclidean distance between two landmark points (x, y components).
fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    (dx * dx + dy * dy).sqrt()
}

/// Eye aspect ratio from six landmarks of one eye oval.
fn ear(
    points: &[[f32; 3]],
    outer: usize,
    inner: usize,
    top1: usize,
    bottom1: usize,
    top2: usize,
    bottom2: usize,
) -> f32 {
    let vertical = dist(points[top1], points[bottom1]) + dist(points[top2], points[bottom2]);
    let horizontal = dist(points[outer], points[inner]);
    vertical / (2.0 * horizontal.max(1e-6))
}

/// Eye-openness score from the average eye aspect ratio.
fn eye_score(avg_ear: f32) -> f64 {
    let ear = f64::from(avg_ear);
    100.0 * ((ear - 0.12) / 0.16).clamp(0.0, 1.0)
}

/// Mouth openness, width ratio and neutral-expression score.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MouthMetrics {
    /// Inner-lip opening divided by mouth width.
    mar: f32,
    /// Mouth width divided by face width.
    width_ratio: f32,
    /// Mouth quality score in `[0.0, 100.0]`.
    score: f64,
}

/// Compute mouth metrics from face-mesh landmarks.
fn mouth_metrics(points: &[[f32; 3]]) -> MouthMetrics {
    let mar = dist(points[13], points[14]) / dist(points[61], points[291]).max(1.0);
    let width_ratio = dist(points[61], points[291]) / dist(points[234], points[454]).max(1.0);
    let penalty = if mar > 0.65 {
        f64::from((mar - 0.65) * 60.0)
    } else {
        0.0
    };
    let width = f64::from(width_ratio);
    let score = (70.0 + 30.0 * ((width - 0.25) / 0.25).clamp(0.0, 1.0) - penalty).clamp(0.0, 100.0);
    MouthMetrics {
        mar,
        width_ratio,
        score,
    }
}

/// Variance of the 4-neighbor Laplacian over the crop interior (luma).
fn crop_laplacian_variance(crop: &[[f32; 3]]) -> f64 {
    let n = MESH_CROP;
    let luma = |i: usize| -> f64 {
        let [r, g, b] = crop[i];
        f64::from(r) * 0.299 + f64::from(g) * 0.587 + f64::from(b) * 0.114
    };
    let (mut sum, mut sum_sq, mut count) = (0.0f64, 0.0f64, 0.0f64);
    for y in 1..n - 1 {
        for x in 1..n - 1 {
            let lap = 4.0 * luma(y * n + x)
                - luma((y - 1) * n + x)
                - luma((y + 1) * n + x)
                - luma(y * n + x - 1)
                - luma(y * n + x + 1);
            sum += lap;
            sum_sq += lap * lap;
            count += 1.0;
        }
    }
    let mean = sum / count;
    (sum_sq / count - mean * mean).max(0.0)
}

/// Per-face exposure over the landmark bounding box inside the crop.
///
/// Pixels outside the bounding box (min/max x/y of all landmarks, clamped
/// to the crop) are ignored; an empty point set falls back to the full crop.
/// Returns `(score, mean_luma, highlights_clipped, shadow_crushed)` with
/// score in `[0.0, 100.0]`, mean luma in `[0.0, 1.0]`, and the flags set
/// when more than 10% of the region is blown highlights or crushed shadows.
fn face_exposure_score(crop: &[[f32; 3]], points: &[[f32; 3]]) -> (f64, f64, bool, bool) {
    let last = MESH_CROP - 1;
    let (mut x0, mut x1, mut y0, mut y1) = (0, last, 0, last);
    if !points.is_empty() {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for p in points {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
        let lo = |v: f32| (v.floor() as i64).clamp(0, last as i64) as usize;
        let hi = |v: f32| (v.ceil() as i64).clamp(0, last as i64) as usize;
        let (nx0, nx1, ny0, ny1) = (lo(min_x), hi(max_x), lo(min_y), hi(max_y));
        if nx0 <= nx1 && ny0 <= ny1 {
            (x0, x1, y0, y1) = (nx0, nx1, ny0, ny1);
        }
    }

    let mut sum = 0.0f64;
    let mut clipped_hi = 0.0f64;
    let mut crushed_lo = 0.0f64;
    let mut count = 0.0f64;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let [r, g, b] = crop[y * MESH_CROP + x];
            let luma = (f64::from(r) * 0.299 + f64::from(g) * 0.587 + f64::from(b) * 0.114) / 255.0;
            sum += luma;
            if luma >= 250.0 / 255.0 {
                clipped_hi += 1.0;
            }
            if luma <= 5.0 / 255.0 {
                crushed_lo += 1.0;
            }
            count += 1.0;
        }
    }

    let mean = sum / count;
    let hi_frac = clipped_hi / count;
    let lo_frac = crushed_lo / count;
    let mean_score = (1.0 - (mean - 0.5).abs() * 2.0).clamp(0.0, 1.0);
    let score =
        (100.0 * mean_score * (1.0 - 0.7 * hi_frac) * (1.0 - 0.5 * lo_frac)).clamp(0.0, 100.0);
    (score, mean, hi_frac > 0.10, lo_frac > 0.10)
}

/// Group gaze penalty: each fraction of primary faces looking away costs 8
/// points, clamped to `[0.0, 100.0]`. No faces looking away leaves the
/// score unchanged.
fn group_gaze_penalty(score: f64, away_count: usize, total: usize) -> f64 {
    if total == 0 {
        return score.clamp(0.0, 100.0);
    }
    let fraction = away_count as f64 / total as f64;
    (score - 8.0 * fraction).clamp(0.0, 100.0)
}

/// Compute per-face quality from mesh landmarks, detection confidence, the
/// face crop and the frame's basic score (used for confidence).
fn score_face(
    points: &[[f32; 3]],
    face: &FaceBox,
    mesh_prob: f32,
    crop: &[[f32; 3]],
    basic: &BasicScore,
) -> FaceQuality {
    let mut reasons = Vec::new();

    // Eyes: eye aspect ratio over the classic 468-point eye ovals.
    let left_ear = ear(points, 33, 133, 159, 145, 158, 153);
    let right_ear = ear(points, 362, 263, 386, 374, 385, 373);
    let avg_ear = (left_ear + right_ear) / 2.0;
    let eye = eye_score(avg_ear);
    if avg_ear < 0.16 {
        reasons.push("possible closed eyes".to_string());
    } else if avg_ear < 0.22 {
        reasons.push("narrow/possibly squinting".to_string());
    }
    if (left_ear - right_ear).abs() > 0.08 {
        reasons.push("asymmetrical eyes".to_string());
    }

    // Mouth: openness and width relative to the face.
    let mouth = mouth_metrics(points);
    if mouth.mar > 0.25 {
        reasons.push("open mouth".to_string());
    }
    if mouth.mar > 0.9 {
        reasons.push("possible mid-expression".to_string());
    }
    if mouth.width_ratio > 0.42 && mouth.mar < 0.65 {
        reasons.push("smiling".to_string());
    }

    // Head orientation: roll from the YuNet eye line, yaw from landmark 1
    // offset against the face's horizontal extent.
    let roll_deg = f64::from(face_roll_angle(face).to_degrees().abs().min(180.0));
    let roll_score = 100.0 * (1.0 - roll_deg / 45.0).clamp(0.0, 1.0);
    let face_half_width = ((points[454][0] - points[234][0]) / 2.0).abs().max(1.0);
    let face_center_x = (points[234][0] + points[454][0]) / 2.0;
    let yaw_proxy = f64::from(((points[1][0] - face_center_x) / face_half_width).abs());
    let yaw_score = 100.0 * (1.0 - yaw_proxy * 1.5).clamp(0.0, 1.0);
    let orientation_score = 0.6 * roll_score + 0.4 * yaw_score;
    if roll_deg > 20.0 {
        reasons.push("tilted head".to_string());
    }
    let looking_away = yaw_proxy > 0.35;
    if looking_away {
        reasons.push("looking away".to_string());
    }

    // Visibility from detection and mesh confidence.
    let visibility = 100.0
        * ((f64::from(face.score) - 0.5) / 0.45).clamp(0.0, 1.0)
        * ((f64::from(mesh_prob) - 0.5) / 0.45).clamp(0.0, 1.0);

    // Facial sharpness from the crop's Laplacian variance.
    let sharp = crop_laplacian_variance(crop);
    let sharp_score = 100.0 * sharp / (sharp + 180.0);
    if sharp_score < 40.0 {
        reasons.push("soft face focus".to_string());
    }

    // Per-face exposure over the landmark bounding box (not the frame-wide
    // basic exposure), so one blown-out or dim face is scored on its own.
    let (exposure, mean_luma, highlights_clipped, _shadow_crushed) =
        face_exposure_score(crop, points);
    if highlights_clipped && !reasons.iter().any(|r| r == "face highlights clipped") {
        reasons.push("face highlights clipped".to_string());
    }
    if mean_luma < 0.25 && !reasons.iter().any(|r| r == "face underexposed") {
        reasons.push("face underexposed".to_string());
    }

    let score = (0.20 * sharp_score
        + 0.25 * eye
        + 0.20 * mouth.score
        + 0.10 * visibility
        + 0.10 * exposure
        + 0.15 * orientation_score)
        .clamp(0.0, 100.0);
    let confidence =
        (f64::from(face.score) * f64::from(mesh_prob) * basic.confidence).clamp(0.0, 1.0);

    FaceQuality {
        score,
        confidence,
        sharpness: sharp_score,
        eyes: eye,
        mouth: mouth.score,
        exposure,
        orientation: orientation_score,
        visibility,
        looking_away,
        reasons,
    }
}

/// Build a technical-fallback result: keep the basic technical score and
/// reasons, append the fallback reason, and scale confidence down by
/// `confidence_scale` (clamped to `[0.0, 1.0]`). Used whenever smart face
/// analysis cannot score any face.
fn technical_fallback(basic: &BasicScore, confidence_scale: f64, reason: &str) -> SmartAnalysis {
    let mut reasons = basic.reasons.clone();
    reasons.push(reason.to_string());
    SmartAnalysis {
        score: basic.score,
        confidence: (basic.confidence * confidence_scale).clamp(0.0, 1.0),
        reasons,
        faces: 0,
        face_details: Vec::new(),
    }
}

/// Score the detected faces of a frame through the shared face-mesh pipeline.
///
/// Each face is cropped with `crop_face` and scored by `mesh_face`, which
/// returns the mesh probability plus the landmark points; the flat landmark
/// count must match [`MESH_LANDMARK_COUNT`] points (x 3 values) or the frame
/// fails. Faces below [`MESH_MIN_PROB`] are skipped, and when no face remains
/// (or none is large enough to be a primary subject) the frame falls back to
/// the basic technical score with reduced confidence.
fn analyze_smart_faces<F>(
    rgb: &RgbImage,
    profile: BestShotProfile,
    basic: &BasicScore,
    faces: Vec<FaceBox>,
    mut mesh_face: F,
) -> Result<SmartAnalysis, String>
where
    F: FnMut(&[[f32; 3]]) -> Result<(f32, Vec<[f32; 3]>), String>,
{
    if faces.is_empty() {
        return Ok(technical_fallback(
            basic,
            0.8,
            "no faces detected; technical fallback",
        ));
    }

    let image_pixels = (u64::from(rgb.width()) * u64::from(rgb.height())) as f32;
    let mut scored: Vec<ScoredFace> = Vec::new();
    for face in &faces {
        let crop = crop_face(rgb, face);
        let (mesh_prob, landmarks) = mesh_face(&crop)?;
        // Validate the flat landmark count before trusting the probability.
        let flat_len = landmarks.len() * 3;
        if flat_len != MESH_LANDMARK_COUNT * 3 {
            return Err(format!("unexpected face mesh landmark count: {flat_len}"));
        }
        if mesh_prob < MESH_MIN_PROB {
            continue; // skip faces the mesh model is not confident about
        }
        scored.push(ScoredFace {
            area: face.area(),
            x_center: (face.x1 + face.x2) / 2.0,
            quality: score_face(&landmarks, face, mesh_prob, &crop, basic),
        });
    }

    if scored.is_empty() {
        // Faces were detected but none had confident landmarks.
        return Ok(technical_fallback(
            basic,
            0.7,
            "no confident face landmarks; technical fallback",
        ));
    }

    // Primary faces: large relative to the biggest face and to the frame.
    scored.sort_by(|a, b| b.area.total_cmp(&a.area));
    let min_area = (0.25 * scored[0].area).max(0.0015 * image_pixels);
    let primary: Vec<&ScoredFace> = scored.iter().filter(|s| s.area >= min_area).collect();
    if primary.is_empty() {
        // Every face is too small to be a primary subject.
        return Ok(technical_fallback(
            basic,
            0.7,
            "no confident face landmarks; technical fallback",
        ));
    }

    let avg_score = primary.iter().map(|s| s.quality.score).sum::<f64>() / primary.len() as f64;
    let worst_score = primary
        .iter()
        .map(|s| s.quality.score)
        .fold(f64::INFINITY, f64::min);
    let avg_confidence =
        primary.iter().map(|s| s.quality.confidence).sum::<f64>() / primary.len() as f64;

    // Group profiles (or two or more primary faces) balance average and
    // worst subject; single subjects lean mostly on the face itself.
    let group = profile == BestShotProfile::Group || primary.len() >= 2;
    let mut score = if group {
        0.50 * avg_score + 0.35 * worst_score + 0.15 * basic.score
    } else {
        0.85 * primary[0].quality.score + 0.15 * basic.score
    };
    // Group gaze penalty: subjects turned away from the camera drag the
    // group score down proportionally to their share of primary faces.
    let away_count = if group && primary.len() >= 2 {
        primary.iter().filter(|s| s.quality.looking_away).count()
    } else {
        0
    };
    if away_count > 0 {
        score = group_gaze_penalty(score, away_count, primary.len());
    }
    score = score.clamp(0.0, 100.0);
    if !score.is_finite() {
        score = 0.0;
    }

    let mut confidence = (avg_confidence * 0.85).clamp(0.0, 1.0);
    if !confidence.is_finite() {
        confidence = 0.0;
    }

    let mut reasons = Vec::new();
    reasons.push(format!("face analysis: {} face(s)", primary.len()));
    if group {
        reasons.push("group score balances average and worst primary subject".to_string());
        if away_count > 0 {
            reasons.push(format!("{away_count} primary face(s) looking away"));
        }
    }
    if worst_score < 50.0 {
        reasons.push("weakest primary subject lowered score".to_string());
    }
    // Append per-face observations, weakest subject first, without duplicates.
    let mut by_score: Vec<&ScoredFace> = primary.to_vec();
    by_score.sort_by(|a, b| a.quality.score.total_cmp(&b.quality.score));
    'outer: for face in by_score {
        for reason in &face.quality.reasons {
            if reasons.len() >= MAX_REASONS {
                break 'outer;
            }
            if !reasons.iter().any(|r| r == reason) {
                reasons.push(reason.clone());
            }
        }
    }

    // Per-face details for the primary faces, left to right by face
    // position in the frame.
    let mut by_x: Vec<&ScoredFace> = primary.to_vec();
    by_x.sort_by(|a, b| a.x_center.total_cmp(&b.x_center));
    let face_details: Vec<FaceDetail> = by_x
        .into_iter()
        .map(|s| FaceDetail {
            score: s.quality.score,
            confidence: s.quality.confidence,
            sharpness: s.quality.sharpness,
            eyes: s.quality.eyes,
            mouth: s.quality.mouth,
            exposure: s.quality.exposure,
            orientation: s.quality.orientation,
            visibility: s.quality.visibility,
            looking_away: s.quality.looking_away,
            reasons: s.quality.reasons.clone(),
        })
        .collect();

    Ok(SmartAnalysis {
        score,
        confidence,
        reasons,
        faces: primary.len(),
        face_details,
    })
}

/// Score one decoded image with the smart face model.
///
/// YuNet detects faces in the full frame; each detected face is cropped,
/// rotated upright and scored by the face-mesh model plus crop metrics. The
/// result blends the face quality with the frame's [`BasicScore`]; when no
/// face is found (or no face is confident enough), the basic technical score
/// is returned as a fallback with reduced confidence.
pub fn analyze_smart_image(
    image: &DynamicImage,
    profile: BestShotProfile,
    basic: &BasicScore,
) -> Result<SmartAnalysis, String> {
    let rgb = image.to_rgb8();
    let faces = detect_faces(&rgb)?;
    if faces.is_empty() {
        // No faces were detected, so the mesh closure is never called and the
        // face-mesh session does not need to be locked again here.
        return analyze_smart_faces(&rgb, profile, basic, faces, |_| Err("unused".to_string()));
    }

    let mut guard = models()?.lock().map_err(|e| e.to_string())?;
    analyze_smart_faces(&rgb, profile, basic, faces, |crop| {
        // Face-mesh input: CHW RGB in 0..1.
        let plane = MESH_CROP * MESH_CROP;
        let mut data = vec![0f32; 3 * plane];
        for (i, px) in crop.iter().enumerate() {
            data[i] = px[0] / 255.0; // R
            data[plane + i] = px[1] / 255.0; // G
            data[2 * plane + i] = px[2] / 255.0; // B
        }
        let input =
            Tensor::from_array(([1usize, 3, MESH_CROP, MESH_CROP], data.into_boxed_slice()))
                .map_err(|e| e.to_string())?;
        let outputs = guard
            .facemesh
            .run(ort::inputs![input])
            .map_err(|e| e.to_string())?;
        let landmark_data = outputs
            .get("landmarks")
            .ok_or("missing face mesh output `landmarks`")?
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?
            .1;
        let mesh_prob = match outputs
            .get("score")
            .and_then(|v| v.try_extract_tensor::<f32>().ok())
        {
            Some((_, score_data)) => match score_data.first() {
                Some(&logit) => 1.0 / (1.0 + (-logit).exp()),
                None => 0.0,
            },
            None => 0.0,
        };
        // Validate the raw flat length before chunking so a malformed output
        // whose length is not divisible by three fails with the original error
        // instead of being silently truncated by `as_chunks`.
        if landmark_data.len() != MESH_LANDMARK_COUNT * 3 {
            return Err(format!(
                "unexpected face mesh landmark count: {}",
                landmark_data.len()
            ));
        }
        Ok((mesh_prob, landmark_data.as_chunks::<3>().0.to_vec()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bestshot::{analyze_basic_image, TechnicalMetrics};
    use image::{DynamicImage, Rgb, RgbImage};

    fn zero_points() -> Vec<[f32; 3]> {
        vec![[0.0; 3]; MESH_LANDMARK_COUNT]
    }

    /// Load one of the public-domain / CC0 validation samples (see
    /// `fixtures/bestshot/SOURCES.md`).
    fn sample_image(name: &str) -> DynamicImage {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/bestshot")
            .join(name);
        image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open sample {}: {e}", path.display()))
    }

    fn set(points: &mut [[f32; 3]], index: usize, x: f32, y: f32) {
        points[index] = [x, y, 0.0];
    }

    /// A solid-color 192x192 crop for exposure tests.
    fn solid_crop(value: u8) -> Vec<[f32; 3]> {
        vec![[value as f32; 3]; MESH_CROP * MESH_CROP]
    }

    /// Two corner landmarks spanning the full 192x192 crop.
    fn full_crop_points() -> Vec<[f32; 3]> {
        vec![
            [0.0, 0.0, 0.0],
            [MESH_CROP as f32 - 1.0, MESH_CROP as f32 - 1.0, 0.0],
        ]
    }

    /// A hand-built [`BasicScore`] for direct scoring tests. The metrics are
    /// finite placeholders; tests override score/confidence as needed
    /// (including non-finite values).
    fn hand_built_basic(score: f64, confidence: f64) -> BasicScore {
        BasicScore {
            score,
            confidence,
            reasons: Vec::new(),
            metrics: TechnicalMetrics {
                sharpness: 100.0,
                tenengrad: 50.0,
                directional_balance: 0.5,
                exposure: 0.8,
                highlight_clip: 0.0,
                shadow_clip: 0.0,
                noise: 2.0,
                resolution: 40_000,
            },
        }
    }

    /// A level 100x100 face box with a 0.9 detection score for direct
    /// `score_face` tests.
    fn level_face() -> FaceBox {
        FaceBox {
            x1: 0.0,
            y1: 0.0,
            x2: 100.0,
            y2: 100.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        }
    }

    /// Shared checks for the per-face details on real-sample analyses.
    fn assert_face_details_sane(analysis: &SmartAnalysis) {
        assert!(!analysis.face_details.is_empty());
        assert_eq!(analysis.face_details.len(), analysis.faces);
        for detail in &analysis.face_details {
            for value in [
                detail.score,
                detail.sharpness,
                detail.eyes,
                detail.mouth,
                detail.exposure,
                detail.orientation,
                detail.visibility,
            ] {
                assert!(value.is_finite() && (0.0..=100.0).contains(&value));
            }
            assert!(detail.confidence.is_finite() && (0.0..=1.0).contains(&detail.confidence));
            let log = detail.format_log();
            assert!(log.starts_with("score="));
            assert!(log.contains("looking_away="));
            assert!(log.contains("reasons=["));
            assert!(!log.contains('\n'));
        }
    }

    #[test]
    fn model_version_is_stable() {
        assert_eq!(SMART_MODEL_VERSION, "smart-face-v2");
    }

    #[test]
    fn letterbox_scale_maps_back() {
        // 16:9 image: width-constrained, exact round trip.
        let (w, h, scale) = letterbox_size(1280, 720);
        assert_eq!((w, h), (640, 360));
        assert!((scale - 0.5).abs() < 1e-6);
        assert!((w as f32 / scale - 1280.0).abs() < 1.0);
        assert!((h as f32 / scale - 720.0).abs() < 1.0);

        // Square image fills the canvas.
        let (w, h, scale) = letterbox_size(1000, 1000);
        assert_eq!((w, h), (640, 640));
        assert!((scale - 0.64).abs() < 1e-6);

        // Small images upscale to the canvas and never round to zero.
        let (w, h, scale) = letterbox_size(64, 64);
        assert_eq!((w, h), (640, 640));
        assert!((scale - 10.0).abs() < 1e-6);
        let (w, h, _) = letterbox_size(1, 1);
        assert!(w >= 1 && h >= 1);
    }

    #[test]
    fn ear_and_mouth_geometry() {
        // Open left eye: wide vertical opening.
        let mut open = zero_points();
        set(&mut open, 33, 0.0, 10.0); // outer
        set(&mut open, 133, 20.0, 10.0); // inner
        set(&mut open, 159, 7.0, 6.0); // top1
        set(&mut open, 145, 7.0, 14.0); // bottom1
        set(&mut open, 158, 13.0, 6.0); // top2
        set(&mut open, 153, 13.0, 14.0); // bottom2
                                         // Closed left eye: same oval, collapsed vertically.
        let mut closed = zero_points();
        set(&mut closed, 33, 0.0, 10.0);
        set(&mut closed, 133, 20.0, 10.0);
        set(&mut closed, 159, 7.0, 9.5);
        set(&mut closed, 145, 7.0, 10.5);
        set(&mut closed, 158, 13.0, 9.5);
        set(&mut closed, 153, 13.0, 10.5);

        let open_ear = ear(&open, 33, 133, 159, 145, 158, 153);
        let closed_ear = ear(&closed, 33, 133, 159, 145, 158, 153);
        assert!(open_ear > closed_ear);
        assert!(eye_score(open_ear) > eye_score(closed_ear));
        // Open eye 0.4 -> saturated score; closed eye 0.05 -> zero.
        assert!((open_ear - 0.4).abs() < 1e-4);
        assert_eq!(eye_score(closed_ear), 0.0);

        // Right-eye indices behave the same way.
        let mut right = zero_points();
        set(&mut right, 362, 0.0, 10.0);
        set(&mut right, 263, 20.0, 10.0);
        set(&mut right, 386, 7.0, 6.0);
        set(&mut right, 374, 7.0, 14.0);
        set(&mut right, 385, 13.0, 6.0);
        set(&mut right, 373, 13.0, 14.0);
        let right_ear = ear(&right, 362, 263, 386, 374, 385, 373);
        assert!((right_ear - open_ear).abs() < 1e-4);

        // Mouth geometry: wide face, wide mouth, open vs closed lips.
        let mut mouth = zero_points();
        set(&mut mouth, 61, 50.0, 50.0); // mouth left corner
        set(&mut mouth, 291, 90.0, 50.0); // mouth right corner
        set(&mut mouth, 234, 20.0, 50.0); // face right extent
        set(&mut mouth, 454, 120.0, 50.0); // face left extent
        set(&mut mouth, 13, 70.0, 40.0); // upper inner lip
        set(&mut mouth, 14, 70.0, 60.0); // lower inner lip
        let open_mouth = mouth_metrics(&mouth);
        assert!((open_mouth.width_ratio - 0.4).abs() < 1e-4);
        assert!((open_mouth.mar - 0.5).abs() < 1e-4);
        set(&mut mouth, 13, 70.0, 49.0);
        set(&mut mouth, 14, 70.0, 51.0);
        let closed_mouth = mouth_metrics(&mouth);
        assert!(open_mouth.mar > closed_mouth.mar);
        assert_eq!(open_mouth.score, closed_mouth.score); // same width, no penalty
                                                          // A very wide-open mouth is penalized.
        set(&mut mouth, 13, 70.0, 20.0);
        set(&mut mouth, 14, 70.0, 80.0);
        let yawn = mouth_metrics(&mouth);
        assert!(yawn.score < closed_mouth.score);
    }

    #[test]
    fn nms_drops_overlapping_boxes() {
        let face = |x1: f32, score: f32| FaceBox {
            x1,
            y1: 0.0,
            x2: x1 + 10.0,
            y2: 10.0,
            score,
            keypoints: [(0.0, 0.0); 5],
        };
        // Boxes at x1=0 and x1=2 overlap heavily (IoU ~0.47); x1=50 is apart.
        let kept = non_max_suppression(vec![face(0.0, 0.7), face(2.0, 0.9), face(50.0, 0.8)]);
        assert_eq!(kept.len(), 2);
        assert!((kept[0].score - 0.9).abs() < 1e-6); // highest score first
        assert!((kept[1].score - 0.8).abs() < 1e-6); // the 0.7 box was suppressed
    }

    #[test]
    fn blank_image_falls_back_to_technical() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_fn(64, 64, |_, _| Rgb([255, 255, 255])));
        let basic = analyze_basic_image(&img, BestShotProfile::Auto);
        let analysis = analyze_smart_image(&img, BestShotProfile::Auto, &basic).unwrap();
        assert_eq!(analysis.faces, 0);
        assert_eq!(analysis.score, basic.score);
        assert_eq!(analysis.confidence, basic.confidence * 0.8);
        assert!(analysis
            .reasons
            .iter()
            .any(|r| r.contains("no faces detected")));
        assert!(analysis.face_details.is_empty());
        assert!(analysis.score.is_finite());
        assert!(analysis.confidence.is_finite());
    }

    #[test]
    fn smart_fallback_when_all_mesh_probabilities_below_threshold() {
        let img = RgbImage::from_fn(200, 200, |_, _| Rgb([120, 120, 120]));
        let basic =
            analyze_basic_image(&DynamicImage::ImageRgb8(img.clone()), BestShotProfile::Auto);
        let face = FaceBox {
            x1: 20.0,
            y1: 20.0,
            x2: 120.0,
            y2: 120.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };

        let mut mesh_calls = 0;
        let analysis = analyze_smart_faces(
            &img,
            BestShotProfile::Auto,
            &basic,
            vec![face.clone()],
            |_| {
                mesh_calls += 1;
                // Valid landmark count, but mesh_prob below MESH_MIN_PROB.
                Ok((0.49, vec![[0.0; 3]; MESH_LANDMARK_COUNT]))
            },
        )
        .unwrap();

        // Every face was skipped: technical fallback at 0.7x confidence.
        assert_eq!(mesh_calls, 1);
        assert_eq!(analysis.score, basic.score);
        assert_eq!(
            analysis.confidence,
            (basic.confidence * 0.7).clamp(0.0, 1.0)
        );
        assert_eq!(analysis.faces, 0);
        assert!(analysis.face_details.is_empty());
        assert!(analysis
            .reasons
            .iter()
            .any(|r| r == "no confident face landmarks; technical fallback"));

        // The 0.7 scaling clamps at 1.0.
        let mut overconfident = basic.clone();
        overconfident.confidence = 1.5;
        let clamped = analyze_smart_faces(
            &img,
            BestShotProfile::Auto,
            &overconfident,
            vec![face.clone()],
            |_| Ok((0.49, vec![[0.0; 3]; MESH_LANDMARK_COUNT])),
        )
        .unwrap();
        assert_eq!(clamped.score, overconfident.score);
        assert_eq!(clamped.confidence, 1.0);

        // Small confidence scales down without clamping.
        let mut low = basic.clone();
        low.confidence = 0.5;
        let scaled = analyze_smart_faces(&img, BestShotProfile::Auto, &low, vec![face], |_| {
            Ok((0.49, vec![[0.0; 3]; MESH_LANDMARK_COUNT]))
        })
        .unwrap();
        assert_eq!(scaled.score, low.score);
        assert_eq!(scaled.confidence, 0.35);
    }

    #[test]
    fn smart_fallback_when_confident_faces_below_min_primary_area() {
        let img = RgbImage::from_fn(200, 200, |_, _| Rgb([120, 120, 120]));
        let basic =
            analyze_basic_image(&DynamicImage::ImageRgb8(img.clone()), BestShotProfile::Auto);
        // Two 16 px^2 faces: below both the 0.25x-largest-area and the
        // 0.0015x-frame-area minimums (60 px^2 on a 200x200 frame).
        let small = |x1: f32, y1: f32| FaceBox {
            x1,
            y1,
            x2: x1 + 4.0,
            y2: y1 + 4.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };

        let mut mesh_calls = 0;
        let analysis = analyze_smart_faces(
            &img,
            BestShotProfile::Auto,
            &basic,
            vec![small(10.0, 10.0), small(60.0, 60.0)],
            |_| {
                mesh_calls += 1;
                // Confident probability: both faces are mesh-scored before
                // the primary-area filter rejects them.
                Ok((0.9, vec![[0.0; 3]; MESH_LANDMARK_COUNT]))
            },
        )
        .unwrap();

        assert_eq!(mesh_calls, 2);
        assert_eq!(analysis.score, basic.score);
        assert_eq!(
            analysis.confidence,
            (basic.confidence * 0.7).clamp(0.0, 1.0)
        );
        assert_eq!(analysis.faces, 0);
        assert!(analysis.face_details.is_empty());
        assert!(analysis
            .reasons
            .iter()
            .any(|r| r == "no confident face landmarks; technical fallback"));
    }

    #[test]
    fn smart_qualifying_face_runs_face_scoring_control() {
        let img = RgbImage::from_fn(200, 200, |_, _| Rgb([120, 120, 120]));
        let basic =
            analyze_basic_image(&DynamicImage::ImageRgb8(img.clone()), BestShotProfile::Auto);
        // A 100x100 face is above both primary-area minimums (2500 px^2 and
        // 60 px^2), so it runs the full face-scoring path.
        let face = FaceBox {
            x1: 20.0,
            y1: 20.0,
            x2: 120.0,
            y2: 120.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };

        let mut mesh_calls = 0;
        let analysis = analyze_smart_faces(&img, BestShotProfile::Auto, &basic, vec![face], |_| {
            mesh_calls += 1;
            Ok((0.9, vec![[0.0; 3]; MESH_LANDMARK_COUNT]))
        })
        .unwrap();

        assert_eq!(mesh_calls, 1);
        assert_eq!(analysis.faces, 1);
        assert_eq!(analysis.face_details.len(), 1);
        assert!(analysis
            .reasons
            .iter()
            .any(|r| r == "face analysis: 1 face(s)"));
        assert!(!analysis
            .reasons
            .iter()
            .any(|r| r == "no confident face landmarks; technical fallback"));
        assert!(analysis.score.is_finite() && (0.0..=100.0).contains(&analysis.score));
        assert!(analysis.confidence.is_finite() && (0.0..=1.0).contains(&analysis.confidence));
        assert_face_details_sane(&analysis);
    }

    #[test]
    fn smart_fails_on_wrong_face_mesh_landmark_count() {
        let img = RgbImage::from_fn(200, 200, |_, _| Rgb([120, 120, 120]));
        let basic =
            analyze_basic_image(&DynamicImage::ImageRgb8(img.clone()), BestShotProfile::Auto);
        let face = FaceBox {
            x1: 20.0,
            y1: 20.0,
            x2: 120.0,
            y2: 120.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };

        // One point short of the expected count with a confident probability:
        // the flat length ((MESH_LANDMARK_COUNT - 1) * 3) must fail with the
        // original error text before any probability skip can apply.
        let err = analyze_smart_faces(&img, BestShotProfile::Auto, &basic, vec![face], |_| {
            Ok((0.9, vec![[0.0; 3]; MESH_LANDMARK_COUNT - 1]))
        })
        .unwrap_err();
        assert_eq!(
            err,
            format!(
                "unexpected face mesh landmark count: {}",
                (MESH_LANDMARK_COUNT - 1) * 3
            )
        );
    }

    #[test]
    fn detects_public_domain_portrait_face() {
        // Real NASA public-domain portrait: exercises YuNet detection plus
        // the face-mesh landmark path end to end.
        let img = sample_image("jonny_kim_open.jpg");
        let basic = analyze_basic_image(&img, BestShotProfile::Auto);
        let analysis = analyze_smart_image(&img, BestShotProfile::Auto, &basic).unwrap();
        assert!(analysis.faces >= 1);
        assert!(analysis.score.is_finite());
        assert!(analysis.score >= 35.0 && analysis.score <= 100.0);
        assert!(analysis.confidence > 0.1);
        assert!(analysis.reasons.iter().any(|r| r.contains("face analysis")));
        assert_face_details_sane(&analysis);
        // The face path must have changed the outcome away from the bare
        // technical fallback.
        assert!(
            analysis.score != basic.score
                || !analysis
                    .reasons
                    .iter()
                    .any(|r| r.contains("no faces detected"))
        );
    }

    #[test]
    fn group_profile_detects_multiple_faces_in_nasa_photo() {
        // Large multi-subject NASA group photo under the Group profile.
        let img = sample_image("nasa_group_21.jpg");
        let basic = analyze_basic_image(&img, BestShotProfile::Auto);
        let analysis = analyze_smart_image(&img, BestShotProfile::Group, &basic).unwrap();
        assert!(analysis.faces >= 2);
        assert!(analysis.score.is_finite());
        assert!(analysis.score >= 0.0 && analysis.score <= 100.0);
        assert!(analysis.confidence > 0.1);
        assert!(analysis
            .reasons
            .iter()
            .any(|r| r.contains("group score balances")));
        assert_face_details_sane(&analysis);
    }

    #[test]
    fn face_exposure_score_handles_bright_dark_and_mid_crops() {
        let points = full_crop_points();
        let mid = face_exposure_score(&solid_crop(128), &points);
        let white = face_exposure_score(&solid_crop(255), &points);
        let black = face_exposure_score(&solid_crop(0), &points);
        for (score, mean, _, _) in [mid, white, black] {
            assert!(score.is_finite() && (0.0..=100.0).contains(&score));
            assert!(mean.is_finite() && (0.0..=1.0).contains(&mean));
        }
        // Mid-gray sits closest to the ideal 0.5 mean and scores highest.
        assert!(mid.0 > 90.0);
        // Pure white blows every highlight: flagged and heavily penalized.
        assert!(white.2);
        assert!(white.0 < mid.0);
        // Pure black has the lowest mean luma (and crushed shadows).
        assert!(black.1 < mid.1);
        assert!(black.3);
        // An empty point set falls back to the full crop.
        let fallback = face_exposure_score(&solid_crop(128), &[]);
        assert!((fallback.0 - mid.0).abs() < 1e-9);
        assert!((fallback.1 - mid.1).abs() < 1e-9);
    }

    #[test]
    fn group_gaze_penalty_weights_looking_away_fraction() {
        let base = 80.0;
        // No faces looking away: unchanged.
        assert!((group_gaze_penalty(base, 0, 3) - base).abs() < 1e-9);
        // One of three away: down by 8/3; two of three: down by 16/3.
        assert!((group_gaze_penalty(base, 1, 3) - (base - 8.0 / 3.0)).abs() < 1e-9);
        assert!((group_gaze_penalty(base, 2, 3) - (base - 16.0 / 3.0)).abs() < 1e-9);
        // Extreme penalties clamp at zero; an empty group is unchanged.
        assert_eq!(group_gaze_penalty(4.0, 3, 3), 0.0);
        assert_eq!(group_gaze_penalty(base, 0, 0), base);
    }

    #[test]
    fn face_detail_format_log_is_compact_and_escaped() {
        let detail = FaceDetail {
            score: 83.5,
            confidence: 0.78,
            sharpness: 61.8,
            eyes: 100.0,
            mouth: 95.7,
            exposure: 78.2,
            orientation: 76.7,
            visibility: 93.9,
            looking_away: false,
            reasons: vec!["open mouth".to_string(), "smi;ling\nx".to_string()],
        };
        let log = detail.format_log();
        assert!(!log.contains('\n'));
        assert_eq!(
            log,
            "score=83.5 conf=0.78 sharp=61.8 eyes=100.0 mouth=95.7 expo=78.2 \
             orient=76.7 vis=93.9 looking_away=false reasons=[open mouth; smi\\;ling\\nx]"
        );
        // Non-finite components never reach the log.
        let broken = FaceDetail {
            score: f64::NAN,
            ..detail.clone()
        };
        assert!(broken.format_log().starts_with("score=0.0"));
    }

    #[test]
    fn escape_reason_escapes_every_delimiter_and_control_char() {
        // Normal text and the empty string pass through unchanged.
        assert_eq!(escape_reason("plain text 123"), "plain text 123");
        assert_eq!(escape_reason(""), "");
        // Each special delimiter gets a backslash escape.
        assert_eq!(escape_reason("\\"), "\\\\");
        assert_eq!(escape_reason("["), "\\[");
        assert_eq!(escape_reason("]"), "\\]");
        assert_eq!(escape_reason(";"), "\\;");
        assert_eq!(escape_reason("\n"), "\\n");
        assert_eq!(escape_reason("\r"), "\\r");
        // Any other control character becomes '?'.
        assert_eq!(escape_reason("\u{1}\u{7}"), "??");
        // All escapes combined in one string.
        assert_eq!(escape_reason("\\[];\n\r\u{1}ok"), "\\\\\\[\\]\\;\\n\\r?ok");
    }

    #[test]
    fn iou_zero_area_union_returns_zero() {
        let degenerate = FaceBox {
            x1: 5.0,
            y1: 5.0,
            x2: 5.0, // zero width
            y2: 5.0, // zero height
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };
        // Two zero-area boxes: the union is zero, so IoU must not divide.
        assert_eq!(iou(&degenerate, &degenerate), 0.0);
        let far_degenerate = FaceBox {
            x1: 50.0,
            y1: 50.0,
            x2: 50.0,
            y2: 50.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };
        assert_eq!(iou(&degenerate, &far_degenerate), 0.0);
        // A zero-area box inside a real box: empty intersection with a
        // positive union, so the ratio is zero via the normal path.
        let box10 = FaceBox {
            x1: 0.0,
            y1: 0.0,
            x2: 10.0,
            y2: 10.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };
        assert_eq!(iou(&degenerate, &box10), 0.0);
        // Contrast: overlapping real boxes still return a real ratio.
        let tall = FaceBox {
            x1: 0.0,
            y1: 0.0,
            x2: 10.0,
            y2: 20.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };
        // Intersection 100, union 200 -> 0.5.
        assert_eq!(iou(&box10, &tall), 0.5);
    }

    #[test]
    fn nms_caps_kept_faces_at_yunet_max() {
        // 21 far-apart, non-overlapping boxes with strictly descending
        // scores: nothing overlaps, so only the YUNET_MAX_FACES cap can
        // drop boxes; the lowest-scored (21st) box must never be kept.
        let faces: Vec<FaceBox> = (0..21)
            .map(|i| FaceBox {
                x1: i as f32 * 100.0,
                y1: 0.0,
                x2: i as f32 * 100.0 + 10.0,
                y2: 10.0,
                score: 1.0 - i as f32 * 0.01,
                keypoints: [(0.0, 0.0); 5],
            })
            .collect();
        let kept = non_max_suppression(faces);
        assert_eq!(kept.len(), YUNET_MAX_FACES);
        // Sorted by descending score: the kept set ends at ~0.81, while the
        // excluded 21st box scores ~0.80.
        assert!((kept[0].score - 1.0).abs() < 1e-5);
        assert!(kept.last().unwrap().score > 0.805);
    }

    #[test]
    fn detect_faces_rejects_zero_dimension_images() {
        // Degenerate dimensions return an empty list before any model work.
        assert!(detect_faces(&RgbImage::new(0, 0)).unwrap().is_empty());
        assert!(detect_faces(&RgbImage::new(0, 5)).unwrap().is_empty());
        assert!(detect_faces(&RgbImage::new(5, 0)).unwrap().is_empty());
    }

    #[test]
    fn sample_at_zeroes_out_of_bounds_taps() {
        // A 2x2 image of solid 9s: pixel (1, 1) starts at byte offset 9.
        let raw = [9u8; 12];
        // In-bounds taps return the pixel values.
        assert_eq!(sample_at(&raw, 2, 2, 0, 0), [9.0, 9.0, 9.0]);
        assert_eq!(sample_at(&raw, 2, 2, 1, 1), [9.0, 9.0, 9.0]);
        // Coordinates past the width or height fall to zero.
        assert_eq!(sample_at(&raw, 2, 2, 5, 0), [0.0; 3]);
        assert_eq!(sample_at(&raw, 2, 2, 0, 5), [0.0; 3]);
        // Negative coordinates are zero as well.
        assert_eq!(sample_at(&raw, 2, 2, -1, 0), [0.0; 3]);
        assert_eq!(sample_at(&raw, 2, 2, 0, -3), [0.0; 3]);
    }

    #[test]
    fn score_face_flags_narrow_squinting_eyes() {
        let mut points = zero_points();
        // Both eyes: 20 px wide ovals with 3.8 px vertical openings, so each
        // ear is ~0.19 and the average lands in the [0.16, 0.22) squint band.
        set(&mut points, 33, 0.0, 10.0);
        set(&mut points, 133, 20.0, 10.0);
        set(&mut points, 159, 7.0, 8.1);
        set(&mut points, 145, 7.0, 11.9);
        set(&mut points, 158, 13.0, 8.1);
        set(&mut points, 153, 13.0, 11.9);
        set(&mut points, 362, 0.0, 10.0);
        set(&mut points, 263, 20.0, 10.0);
        set(&mut points, 386, 7.0, 8.1);
        set(&mut points, 374, 7.0, 11.9);
        set(&mut points, 385, 13.0, 8.1);
        set(&mut points, 373, 13.0, 11.9);

        // Verify the geometry before asserting the reason.
        let left = ear(&points, 33, 133, 159, 145, 158, 153);
        let right = ear(&points, 362, 263, 386, 374, 385, 373);
        let avg = (left + right) / 2.0;
        assert!(
            (0.16..0.22).contains(&avg),
            "avg ear {avg} outside squint band"
        );
        assert!((left - right).abs() < 0.08);

        let quality = score_face(
            &points,
            &level_face(),
            0.9,
            &solid_crop(128),
            &hand_built_basic(50.0, 0.8),
        );
        assert!(quality
            .reasons
            .iter()
            .any(|r| r == "narrow/possibly squinting"));
        assert!(!quality.reasons.iter().any(|r| r == "possible closed eyes"));
        assert!(!quality.reasons.iter().any(|r| r == "asymmetrical eyes"));
        // A partially open eye scores between the closed (0) and open (100)
        // extremes.
        assert!(quality.eyes > 0.0 && quality.eyes < 100.0);
        assert!(quality.score.is_finite() && quality.confidence.is_finite());
    }

    #[test]
    fn score_face_flags_asymmetrical_eyes() {
        let mut points = zero_points();
        // Left eye wide open (ear 0.4), right eye narrow (ear ~0.19): the
        // 0.21 gap exceeds the 0.08 asymmetry threshold while the 0.295
        // average stays above the squinting band.
        set(&mut points, 33, 0.0, 10.0);
        set(&mut points, 133, 20.0, 10.0);
        set(&mut points, 159, 7.0, 6.0);
        set(&mut points, 145, 7.0, 14.0);
        set(&mut points, 158, 13.0, 6.0);
        set(&mut points, 153, 13.0, 14.0);
        set(&mut points, 362, 0.0, 10.0);
        set(&mut points, 263, 20.0, 10.0);
        set(&mut points, 386, 7.0, 8.1);
        set(&mut points, 374, 7.0, 11.9);
        set(&mut points, 385, 13.0, 8.1);
        set(&mut points, 373, 13.0, 11.9);

        let left = ear(&points, 33, 133, 159, 145, 158, 153);
        let right = ear(&points, 362, 263, 386, 374, 385, 373);
        assert!((left - right).abs() > 0.08);

        let quality = score_face(
            &points,
            &level_face(),
            0.9,
            &solid_crop(128),
            &hand_built_basic(50.0, 0.8),
        );
        assert!(quality.reasons.iter().any(|r| r == "asymmetrical eyes"));
        assert!(!quality
            .reasons
            .iter()
            .any(|r| r == "narrow/possibly squinting"));
        assert!(quality.score.is_finite() && quality.confidence.is_finite());
    }

    #[test]
    fn score_face_flags_open_mouth_and_mid_expression() {
        // Mouth corners 40 px apart with the inner lips 12 px apart:
        // mar = 0.3, above the 0.25 open-mouth threshold only.
        let mut mild = zero_points();
        set(&mut mild, 61, 50.0, 50.0);
        set(&mut mild, 291, 90.0, 50.0);
        set(&mut mild, 13, 70.0, 44.0);
        set(&mut mild, 14, 70.0, 56.0);
        // Same mouth opened 60 px: mar = 1.5, above the 0.9 threshold too.
        let mut wide = mild.clone();
        set(&mut wide, 13, 70.0, 20.0);
        set(&mut wide, 14, 70.0, 80.0);

        // Verify the geometry before asserting the reasons.
        let mild_metrics = mouth_metrics(&mild);
        assert!(mild_metrics.mar > 0.25 && mild_metrics.mar <= 0.9);
        let wide_metrics = mouth_metrics(&wide);
        assert!(wide_metrics.mar > 0.9);

        let mild_quality = score_face(
            &mild,
            &level_face(),
            0.9,
            &solid_crop(128),
            &hand_built_basic(50.0, 0.8),
        );
        assert!(mild_quality.reasons.iter().any(|r| r == "open mouth"));
        assert!(!mild_quality
            .reasons
            .iter()
            .any(|r| r == "possible mid-expression"));

        let wide_quality = score_face(
            &wide,
            &level_face(),
            0.9,
            &solid_crop(128),
            &hand_built_basic(50.0, 0.8),
        );
        assert!(wide_quality.reasons.iter().any(|r| r == "open mouth"));
        assert!(wide_quality
            .reasons
            .iter()
            .any(|r| r == "possible mid-expression"));
        assert!(mild_quality.score.is_finite() && wide_quality.score.is_finite());
    }

    #[test]
    fn score_face_flags_tilted_head() {
        let points = zero_points();
        let face = FaceBox {
            keypoints: [(0.0, 0.0), (10.0, 10.0), (0.0, 0.0), (0.0, 0.0), (0.0, 0.0)],
            ..level_face()
        };
        // The 45-degree eye line puts roll at 45 > 20 degrees.
        assert!((face_roll_angle(&face).to_degrees() - 45.0).abs() < 0.01);
        let quality = score_face(
            &points,
            &face,
            0.9,
            &solid_crop(128),
            &hand_built_basic(50.0, 0.8),
        );
        assert!(quality.reasons.iter().any(|r| r == "tilted head"));
        // A 45-degree roll zeroes the roll component of the orientation
        // score, leaving only the 0.4-weighted yaw component (100 here).
        assert!(quality.orientation < 50.0);
        assert!(quality.score.is_finite() && quality.confidence.is_finite());
    }

    #[test]
    fn score_face_flags_looking_away() {
        let mut points = zero_points();
        // Tiny 2 px face span with the nose landmark 40 px off-center:
        // yaw proxy = |10 - 50| / 1 = 40 > 0.35.
        set(&mut points, 234, 49.0, 50.0);
        set(&mut points, 454, 51.0, 50.0);
        set(&mut points, 1, 10.0, 0.0);
        let quality = score_face(
            &points,
            &level_face(),
            0.9,
            &solid_crop(128),
            &hand_built_basic(50.0, 0.8),
        );
        assert!(quality.looking_away);
        assert!(quality.reasons.iter().any(|r| r == "looking away"));
        assert!(quality.score.is_finite() && quality.confidence.is_finite());
    }

    #[test]
    fn score_face_flags_clipped_face_highlights() {
        let mut points = zero_points();
        // One landmark pair spanning the whole crop so the exposure region
        // is the full crop; a solid-white crop clips every pixel.
        set(
            &mut points,
            1,
            MESH_CROP as f32 - 1.0,
            MESH_CROP as f32 - 1.0,
        );
        let quality = score_face(
            &points,
            &level_face(),
            0.9,
            &solid_crop(255),
            &hand_built_basic(50.0, 0.8),
        );
        assert!(quality
            .reasons
            .iter()
            .any(|r| r == "face highlights clipped"));
        // Fully clipped white: the mean-exposure component collapses to zero.
        assert!(quality.exposure < 1e-6);
        assert!(quality.score.is_finite() && quality.confidence.is_finite());
    }

    #[test]
    fn group_analysis_reports_looking_away_primary_faces() {
        let img = RgbImage::from_fn(200, 200, |_, _| Rgb([120, 120, 120]));
        let basic =
            analyze_basic_image(&DynamicImage::ImageRgb8(img.clone()), BestShotProfile::Auto);
        // Two 100x100 faces: both clear the primary-area minimums
        // (0.25 * 10000 px^2 and 0.0015 * 40000 px^2).
        let face = |x1: f32, y1: f32| FaceBox {
            x1,
            y1,
            x2: x1 + 100.0,
            y2: y1 + 100.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };
        // Landmarks with the nose 10 px off-center against a 10 px face span
        // make every face look away (yaw proxy 2.0 > 0.35).
        let mut away_points = vec![[0.0; 3]; MESH_LANDMARK_COUNT];
        set(&mut away_points, 234, 95.0, 50.0);
        set(&mut away_points, 454, 105.0, 50.0);
        set(&mut away_points, 1, 110.0, 50.0);

        let analysis = analyze_smart_faces(
            &img,
            BestShotProfile::Group,
            &basic,
            vec![face(10.0, 10.0), face(90.0, 90.0)],
            |_| Ok((0.9, away_points.clone())),
        )
        .unwrap();

        assert_eq!(analysis.faces, 2);
        assert_eq!(analysis.face_details.len(), 2);
        assert!(analysis.face_details.iter().all(|d| d.looking_away));
        // The group gaze path runs the penalty and formats the count.
        assert!(analysis
            .reasons
            .iter()
            .any(|r| r == "2 primary face(s) looking away"));
        assert!(analysis.score.is_finite() && (0.0..=100.0).contains(&analysis.score));
        assert!(analysis.confidence.is_finite() && (0.0..=1.0).contains(&analysis.confidence));
        assert_face_details_sane(&analysis);
    }

    #[test]
    fn non_finite_basic_score_and_confidence_reset_to_zero() {
        let img = RgbImage::from_fn(200, 200, |_, _| Rgb([120, 120, 120]));
        let face = FaceBox {
            x1: 20.0,
            y1: 20.0,
            x2: 120.0,
            y2: 120.0,
            score: 0.9,
            keypoints: [(0.0, 0.0); 5],
        };
        // A non-finite basic score/confidence propagates NaN through the
        // blend and confidence (f64::clamp keeps NaN); the is_finite guards
        // must reset both outputs to zero.
        let broken = hand_built_basic(f64::NAN, f64::NAN);
        let analysis =
            analyze_smart_faces(&img, BestShotProfile::Auto, &broken, vec![face], |_| {
                Ok((0.9, vec![[0.0; 3]; MESH_LANDMARK_COUNT]))
            })
            .unwrap();

        assert_eq!(analysis.faces, 1);
        assert_eq!(analysis.score, 0.0);
        assert_eq!(analysis.confidence, 0.0);
        assert!(analysis.score.is_finite() && analysis.confidence.is_finite());
    }

    #[test]
    fn face_exposure_score_nan_points_fall_back_to_full_crop() {
        // f32::min/max ignore NaN, so an all-NaN point set leaves the
        // bounding box inverted (nx0 > nx1); the region then falls back to
        // the full crop, matching the empty-point and full-crop results.
        let mid = face_exposure_score(&solid_crop(128), &full_crop_points());
        let empty = face_exposure_score(&solid_crop(128), &[]);
        let nan_points: Vec<[f32; 3]> = vec![[f32::NAN; 3]; 3];
        let nan_result = face_exposure_score(&solid_crop(128), &nan_points);
        assert!((nan_result.0 - mid.0).abs() < 1e-9);
        assert!((nan_result.1 - mid.1).abs() < 1e-9);
        assert!((nan_result.0 - empty.0).abs() < 1e-9);
        assert_eq!(nan_result.2, mid.2);
        assert_eq!(nan_result.3, mid.3);
    }
}
