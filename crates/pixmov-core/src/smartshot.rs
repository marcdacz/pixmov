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
pub const SMART_MODEL_VERSION: &str = "smart-face-v1";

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

/// A face-mesh-scored face: its box area plus quality metrics.
struct ScoredFace {
    area: f32,
    quality: FaceQuality,
}

/// Per-face quality derived from mesh landmarks and the face crop.
#[derive(Debug, Clone)]
struct FaceQuality {
    score: f64,
    confidence: f64,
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

/// Compute per-face quality from mesh landmarks, detection confidence, the
/// face crop and the frame's basic exposure.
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
    if yaw_proxy > 0.35 {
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

    let exposure_score = basic.metrics.exposure * 100.0;
    let score = (0.30 * sharp_score
        + 0.25 * eye
        + 0.20 * mouth.score
        + 0.10 * visibility
        + 0.10 * exposure_score
        + 0.05 * orientation_score)
        .clamp(0.0, 100.0);
    let confidence =
        (f64::from(face.score) * f64::from(mesh_prob) * basic.confidence).clamp(0.0, 1.0);

    FaceQuality {
        score,
        confidence,
        reasons,
    }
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
        let mut reasons = basic.reasons.clone();
        reasons.push("no faces detected; technical fallback".to_string());
        return Ok(SmartAnalysis {
            score: basic.score,
            confidence: (basic.confidence * 0.8).clamp(0.0, 1.0),
            reasons,
            faces: 0,
        });
    }

    let image_pixels = (u64::from(rgb.width()) * u64::from(rgb.height())) as f32;
    let mut guard = models()?.lock().map_err(|e| e.to_string())?;
    let plane = MESH_CROP * MESH_CROP;
    let mut scored: Vec<ScoredFace> = Vec::new();
    for face in &faces {
        let crop = crop_face(&rgb, face);

        // Face-mesh input: CHW RGB in 0..1.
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
        if landmark_data.len() != MESH_LANDMARK_COUNT * 3 {
            return Err(format!(
                "unexpected face mesh landmark count: {}",
                landmark_data.len()
            ));
        }
        if mesh_prob < MESH_MIN_PROB {
            continue; // skip faces the mesh model is not confident about
        }
        let points: Vec<[f32; 3]> = landmark_data.as_chunks::<3>().0.to_vec();
        scored.push(ScoredFace {
            area: face.area(),
            quality: score_face(&points, face, mesh_prob, &crop, basic),
        });
    }

    if scored.is_empty() {
        // Faces were detected but none had confident landmarks.
        let mut reasons = basic.reasons.clone();
        reasons.push("no confident face landmarks; technical fallback".to_string());
        return Ok(SmartAnalysis {
            score: basic.score,
            confidence: (basic.confidence * 0.7).clamp(0.0, 1.0),
            reasons,
            faces: 0,
        });
    }

    // Primary faces: large relative to the biggest face and to the frame.
    scored.sort_by(|a, b| b.area.total_cmp(&a.area));
    let min_area = (0.25 * scored[0].area).max(0.0015 * image_pixels);
    let primary: Vec<&ScoredFace> = scored.iter().filter(|s| s.area >= min_area).collect();
    if primary.is_empty() {
        // Every face is too small to be a primary subject.
        let mut reasons = basic.reasons.clone();
        reasons.push("no confident face landmarks; technical fallback".to_string());
        return Ok(SmartAnalysis {
            score: basic.score,
            confidence: (basic.confidence * 0.7).clamp(0.0, 1.0),
            reasons,
            faces: 0,
        });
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

    Ok(SmartAnalysis {
        score,
        confidence,
        reasons,
        faces: primary.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bestshot::analyze_basic_image;
    use image::{DynamicImage, Rgb, RgbImage};

    fn zero_points() -> Vec<[f32; 3]> {
        vec![[0.0; 3]; MESH_LANDMARK_COUNT]
    }

    /// Load one of the public-domain / CC0 validation samples (see
    /// `probe/bestshot/samples/SOURCES.md`).
    fn sample_image(name: &str) -> DynamicImage {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../probe/bestshot/samples")
            .join(name);
        image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open sample {}: {e}", path.display()))
    }

    fn set(points: &mut [[f32; 3]], index: usize, x: f32, y: f32) {
        points[index] = [x, y, 0.0];
    }

    #[test]
    fn model_version_is_stable() {
        assert_eq!(SMART_MODEL_VERSION, "smart-face-v1");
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
        assert!(analysis.score.is_finite());
        assert!(analysis.confidence.is_finite());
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
    }
}
