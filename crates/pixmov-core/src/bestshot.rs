//! Technical best-shot analysis for ranking candidate frames.
//!
//! The basic mode scores a decoded frame with pure image metrics —
//! sharpness, gradient energy, exposure balance, noise, and resolution —
//! computed on a downscaled luma thumbnail. Results are deterministic and
//! free of model weights, so callers can rank frames before any heavier
//! analysis runs. A monotonic fallback derives a score from already
//! computed [`crate::burst::Quality`] metrics when the image is not decoded
//! again.

use image::{imageops::FilterType, DynamicImage, GrayImage};

/// Version tag for the basic technical scoring model.
pub const BASIC_MODEL_VERSION: &str = "basic-technical-v1";

/// Longest thumbnail side (pixels) used for metric computation.
const THUMB_MAX_SIDE: u32 = 512;

/// Reference resolution (pixels) for the normalized resolution term.
const RES_REF_PIXELS: f64 = 12_000_000.0;

/// How aggressively best-shot analysis runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BestShotMode {
    /// Best-shot analysis disabled.
    Off,
    /// Deterministic technical scoring only.
    #[default]
    Basic,
    /// Reserved for smarter selection; currently scored like [`BestShotMode::Basic`].
    Smart,
}

impl BestShotMode {
    /// Parse a mode from its name, case-insensitively, ignoring surrounding whitespace.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().as_str() {
            "off" => Ok(BestShotMode::Off),
            "basic" => Ok(BestShotMode::Basic),
            "smart" => Ok(BestShotMode::Smart),
            other => Err(format!("unknown best-shot mode: {other}")),
        }
    }

    /// The canonical lowercase name of this mode.
    pub fn as_str(&self) -> &'static str {
        match self {
            BestShotMode::Off => "off",
            BestShotMode::Basic => "basic",
            BestShotMode::Smart => "smart",
        }
    }
}

impl std::fmt::Display for BestShotMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Shooting-profile hint for best-shot scoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BestShotProfile {
    /// Choose the weighting automatically from the frame.
    #[default]
    Auto,
    /// Single-subject portraits.
    Portrait,
    /// Multi-subject group shots.
    Group,
}

impl BestShotProfile {
    /// Parse a profile from its name, case-insensitively, ignoring surrounding whitespace.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().as_str() {
            "auto" => Ok(BestShotProfile::Auto),
            "portrait" => Ok(BestShotProfile::Portrait),
            "group" => Ok(BestShotProfile::Group),
            other => Err(format!("unknown best-shot profile: {other}")),
        }
    }

    /// The canonical lowercase name of this profile.
    pub fn as_str(&self) -> &'static str {
        match self {
            BestShotProfile::Auto => "auto",
            BestShotProfile::Portrait => "portrait",
            BestShotProfile::Group => "group",
        }
    }
}

impl std::fmt::Display for BestShotProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Raw technical metrics measured on a downscaled luma thumbnail.
#[derive(Debug, Clone, PartialEq)]
pub struct TechnicalMetrics {
    /// Variance of the 4-neighbor Laplacian (higher = sharper).
    pub sharpness: f64,
    /// Mean squared central-difference gradient energy (Tenengrad).
    pub tenengrad: f64,
    /// Ratio of weaker to stronger gradient-axis energy in `[0.0, 1.0]`.
    pub directional_balance: f64,
    /// Exposure score in `[0.0, 1.0]` (1.0 = well exposed, no clipping).
    pub exposure: f64,
    /// Fraction of pixels at or above luma 250.
    pub highlight_clip: f64,
    /// Fraction of pixels at or below luma 5.
    pub shadow_clip: f64,
    /// RMS residual from the local mean over flat regions (higher = noisier).
    pub noise: f64,
    /// Total pixel count of the original image.
    pub resolution: u64,
}

/// Outcome of one basic technical best-shot evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct BasicScore {
    /// Composite score in `[0.0, 100.0]` (higher = better frame).
    pub score: f64,
    /// Confidence in the score in `[0.0, 1.0]`.
    pub confidence: f64,
    /// Short human-readable observations about the frame.
    pub reasons: Vec<String>,
    /// Underlying measurements backing the score.
    pub metrics: TechnicalMetrics,
}

/// Downscale to at most [`THUMB_MAX_SIDE`] on the longest side (Triangle
/// filter, never upscaling) and convert to 8-bit luma.
fn luma_thumbnail(image: &DynamicImage) -> GrayImage {
    let (w, h) = (image.width(), image.height());
    if w <= THUMB_MAX_SIDE && h <= THUMB_MAX_SIDE {
        return image.to_luma8();
    }
    let scale = THUMB_MAX_SIDE as f64 / f64::from(w.max(h));
    let nw = (f64::from(w) * scale).round().max(1.0) as u32;
    let nh = (f64::from(h) * scale).round().max(1.0) as u32;
    image.resize(nw, nh, FilterType::Triangle).to_luma8()
}

/// Compute the technical metrics for one decoded image.
fn compute_metrics(image: &DynamicImage) -> TechnicalMetrics {
    let resolution = u64::from(image.width()) * u64::from(image.height());
    let thumb = luma_thumbnail(image);
    let (w, h) = (thumb.width(), thumb.height());
    let raw = thumb.as_raw();
    let at = |x: u32, y: u32| f64::from(raw[(y * w + x) as usize]);

    // Sharpness: variance of the 4-neighbor Laplacian over interior pixels,
    // matching the formula used by crate::burst::quality_of.
    let sharpness = if w < 3 || h < 3 {
        0.0
    } else {
        let (mut sum, mut sum_sq, mut count) = (0.0f64, 0.0f64, 0.0f64);
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let lap =
                    4.0 * at(x, y) - at(x, y - 1) - at(x, y + 1) - at(x - 1, y) - at(x + 1, y);
                sum += lap;
                sum_sq += lap * lap;
                count += 1.0;
            }
        }
        let mean_lap = sum / count;
        (sum_sq / count - mean_lap * mean_lap).max(0.0)
    };

    // Tenengrad and directional balance from central differences over
    // interior pixels.
    let (mut gx_energy, mut gy_energy, mut grad_count) = (0.0f64, 0.0f64, 0.0f64);
    if w >= 3 && h >= 3 {
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let gx = at(x + 1, y) - at(x - 1, y);
                let gy = at(x, y + 1) - at(x, y - 1);
                gx_energy += gx * gx;
                gy_energy += gy * gy;
                grad_count += 1.0;
            }
        }
    }
    let tenengrad = if grad_count > 0.0 {
        (gx_energy + gy_energy) / grad_count
    } else {
        0.0
    };
    let weak = gx_energy.min(gy_energy);
    let strong = gx_energy.max(gy_energy);
    let directional_balance = if strong > 0.0 {
        (weak / strong).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // Exposure: mean luma versus mid-gray, penalized by clipped
    // highlights and crushed shadows.
    let pixel_count = (u64::from(w) * u64::from(h)).max(1);
    let (mut sum, mut highlights, mut shadows) = (0u64, 0u64, 0u64);
    for &v in raw {
        sum += u64::from(v);
        if v >= 250 {
            highlights += 1;
        }
        if v <= 5 {
            shadows += 1;
        }
    }
    let mean = (sum as f64 / pixel_count as f64) / 255.0;
    let highlight_clip = highlights as f64 / pixel_count as f64;
    let shadow_clip = shadows as f64 / pixel_count as f64;
    let mean_score = (1.0 - (mean - 0.5).abs() * 2.0).clamp(0.0, 1.0);
    let exposure =
        (mean_score * (1.0 - 0.7 * highlight_clip) * (1.0 - 0.5 * shadow_clip)).clamp(0.0, 1.0);

    // Noise: RMS residual from the 3x3 mean over locally flat pixels
    // (3x3 min/max range <= 16).
    let (mut residual_sum, mut flat_count) = (0.0f64, 0u64);
    if w >= 3 && h >= 3 {
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let window = [
                    at(x - 1, y - 1),
                    at(x, y - 1),
                    at(x + 1, y - 1),
                    at(x - 1, y),
                    at(x, y),
                    at(x + 1, y),
                    at(x - 1, y + 1),
                    at(x, y + 1),
                    at(x + 1, y + 1),
                ];
                let vmin = window.iter().fold(f64::INFINITY, |acc, &v| acc.min(v));
                let vmax = window.iter().fold(0.0f64, |acc, &v| acc.max(v));
                if vmax - vmin <= 16.0 {
                    let mean = window.iter().sum::<f64>() / 9.0;
                    let residual = window[4] - mean;
                    residual_sum += residual * residual;
                    flat_count += 1;
                }
            }
        }
    }
    let noise = if flat_count >= 16 {
        (residual_sum / flat_count as f64).sqrt()
    } else {
        0.0
    };
    let noise = if noise.is_finite() {
        noise.max(0.0)
    } else {
        0.0
    };

    TechnicalMetrics {
        sharpness: if sharpness.is_finite() {
            sharpness.max(0.0)
        } else {
            0.0
        },
        tenengrad: if tenengrad.is_finite() {
            tenengrad.max(0.0)
        } else {
            0.0
        },
        directional_balance,
        exposure,
        highlight_clip,
        shadow_clip,
        noise,
        resolution,
    }
}

/// Score one decoded image with the basic technical model.
///
/// The frame is downscaled to a 512px luma thumbnail and measured for
/// sharpness, gradient energy, exposure, noise, and resolution. The
/// `profile` parameter is reserved: basic mode uses identical weights for
/// every profile.
pub fn analyze_basic_image(image: &DynamicImage, profile: BestShotProfile) -> BasicScore {
    let _ = profile; // reserved: profiles share weights in basic mode
    let metrics = compute_metrics(image);

    let sharp_norm = metrics.sharpness / (metrics.sharpness + 500.0);
    let ten_norm = metrics.tenengrad / (metrics.tenengrad + 2000.0);
    let noise_norm = 1.0 / (1.0 + metrics.noise / 8.0);
    let res_norm = ((metrics.resolution as f64).sqrt() / RES_REF_PIXELS.sqrt()).clamp(0.0, 1.0);

    let mut score = 100.0
        * (0.40 * sharp_norm
            + 0.15 * ten_norm
            + 0.25 * metrics.exposure
            + 0.10 * noise_norm
            + 0.05 * metrics.directional_balance
            + 0.05 * res_norm);
    score = score.clamp(0.0, 100.0);
    if !score.is_finite() {
        score = 0.0;
    }

    let pixels = u64::from(image.width()) * u64::from(image.height());
    let tiny_factor = if pixels < 100 { 0.3 } else { 1.0 };
    let mut confidence = ((0.40 + 0.55 * res_norm) * tiny_factor).clamp(0.0, 1.0);
    if !confidence.is_finite() {
        confidence = 0.0;
    }

    let mut reasons = Vec::new();
    if sharp_norm < 0.25 {
        reasons.push("soft focus".to_string());
    }
    if metrics.highlight_clip > 0.10 {
        reasons.push("highlights clipped".to_string());
    }
    if metrics.shadow_clip > 0.20 {
        reasons.push("shadows crushed".to_string());
    }
    if noise_norm < 0.5 {
        reasons.push("high noise".to_string());
    }
    if metrics.directional_balance < 0.25 {
        reasons.push("possible motion blur".to_string());
    }
    if reasons.is_empty() {
        reasons.push("good technical quality".to_string());
    }

    BasicScore {
        score,
        confidence,
        reasons,
        metrics,
    }
}

/// Derive a basic score from existing [`crate::burst::Quality`] metrics when
/// the image is not decoded again.
///
/// This is a monotonic fallback: higher quality scores map to higher basic
/// scores with reduced confidence, since no fresh measurement was made.
pub fn basic_from_quality(quality: &crate::burst::Quality, profile: BestShotProfile) -> BasicScore {
    let _ = profile; // reserved: profiles share weights in basic mode
    let quality_score = if quality.score.is_finite() {
        quality.score.max(0.0)
    } else {
        0.0
    };
    let score = 100.0 * (quality_score / (quality_score + 50.0));
    let exposure = if quality.exposure.is_finite() {
        quality.exposure.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let metrics = TechnicalMetrics {
        sharpness: quality.sharpness.max(0.0),
        tenengrad: 0.0,
        directional_balance: 0.0,
        exposure,
        highlight_clip: 0.0,
        shadow_clip: 0.0,
        noise: 0.0,
        resolution: quality.resolution,
    };
    BasicScore {
        score,
        confidence: 0.3,
        reasons: vec!["derived from existing visual quality".to_string()],
        metrics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage};

    fn luma_image(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> DynamicImage {
        DynamicImage::ImageLuma8(GrayImage::from_fn(w, h, |x, y| Luma([f(x, y)])))
    }

    fn checker(w: u32, h: u32) -> DynamicImage {
        luma_image(w, h, |x, y| if (x + y) % 2 == 0 { 255 } else { 0 })
    }

    #[test]
    fn defaults_parse_and_roundtrip() {
        assert_eq!(BestShotMode::default(), BestShotMode::Basic);
        assert_eq!(BestShotProfile::default(), BestShotProfile::Auto);
        for mode in [BestShotMode::Off, BestShotMode::Basic, BestShotMode::Smart] {
            assert_eq!(BestShotMode::parse(mode.as_str()).unwrap(), mode);
            assert_eq!(BestShotMode::parse(&mode.to_string()).unwrap(), mode);
            assert_eq!(
                BestShotMode::parse(&mode.as_str().to_uppercase()).unwrap(),
                mode
            );
        }
        for profile in [
            BestShotProfile::Auto,
            BestShotProfile::Portrait,
            BestShotProfile::Group,
        ] {
            assert_eq!(BestShotProfile::parse(profile.as_str()).unwrap(), profile);
            assert_eq!(
                BestShotProfile::parse(&profile.to_string()).unwrap(),
                profile
            );
            assert_eq!(
                BestShotProfile::parse(&profile.as_str().to_uppercase()).unwrap(),
                profile
            );
        }
        assert!(BestShotMode::parse("turbo").is_err());
        assert!(BestShotMode::parse("").is_err());
        assert!(BestShotProfile::parse("landscape").is_err());
        assert!(BestShotProfile::parse("off").is_err());
        assert_eq!(BASIC_MODEL_VERSION, "basic-technical-v1");
    }

    #[test]
    fn high_frequency_beats_flat() {
        let sharp = analyze_basic_image(&checker(64, 64), BestShotProfile::Auto);
        let flat = analyze_basic_image(&luma_image(64, 64, |_, _| 128), BestShotProfile::Auto);
        assert!(sharp.score > flat.score);
        assert!(sharp.metrics.sharpness > flat.metrics.sharpness);
        assert!(flat.reasons.iter().any(|r| r == "soft focus"));
        assert_eq!(sharp.metrics.resolution, 64 * 64);
        for s in [&sharp, &flat] {
            assert!(s.score.is_finite() && (0.0..=100.0).contains(&s.score));
            assert!(s.confidence.is_finite() && (0.0..=1.0).contains(&s.confidence));
            assert!(!s.reasons.is_empty());
        }
    }

    #[test]
    fn smooth_gradient_is_softer_than_checker() {
        let gradient = analyze_basic_image(
            &luma_image(128, 128, |x, _| (x * 2).min(255) as u8),
            BestShotProfile::Auto,
        );
        let sharp = analyze_basic_image(&checker(64, 64), BestShotProfile::Auto);
        assert!(gradient.metrics.sharpness < sharp.metrics.sharpness);
        assert!(gradient.score < sharp.score);
    }

    #[test]
    fn mid_gray_beats_overexposed_white() {
        let gray = analyze_basic_image(&luma_image(64, 64, |_, _| 128), BestShotProfile::Auto);
        let white = analyze_basic_image(&luma_image(64, 64, |_, _| 255), BestShotProfile::Auto);
        assert!(gray.score > white.score);
        assert!(white.metrics.highlight_clip > 0.1);
        assert!(white.metrics.exposure < gray.metrics.exposure);
        assert!(white.reasons.iter().any(|r| r == "highlights clipped"));
    }

    #[test]
    fn noise_lowers_the_score() {
        let clean = analyze_basic_image(&luma_image(64, 64, |_, _| 128), BestShotProfile::Auto);
        let noisy = analyze_basic_image(
            &luma_image(64, 64, |x, _| if x % 2 == 0 { 129 } else { 127 }),
            BestShotProfile::Auto,
        );
        assert!(noisy.metrics.noise > clean.metrics.noise);
        assert!(noisy.score < clean.score);
    }

    #[test]
    fn analysis_is_deterministic_and_profile_independent() {
        let img = luma_image(128, 128, |x, y| ((x * 7 + y * 13 + x * y) % 256) as u8);
        let a = analyze_basic_image(&img, BestShotProfile::Auto);
        let b = analyze_basic_image(&img, BestShotProfile::Auto);
        assert_eq!(a, b);
        let group = analyze_basic_image(&img, BestShotProfile::Group);
        assert_eq!(a, group);
    }

    #[test]
    fn rgb_images_are_converted_to_luma() {
        let rgb = RgbImage::from_fn(64, 64, |x, y| {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            Rgb([v, v, v])
        });
        let s = analyze_basic_image(&DynamicImage::ImageRgb8(rgb), BestShotProfile::Auto);
        assert!(s.score.is_finite() && s.score > 0.0);
        assert_eq!(s.metrics.resolution, 64 * 64);
    }

    #[test]
    fn basic_from_quality_is_monotonic() {
        let quality = |score: f64| crate::burst::Quality {
            sharpness: score * 10.0,
            exposure: 0.8,
            resolution: 12_000_000,
            score,
        };
        let high = basic_from_quality(&quality(5.0), BestShotProfile::Auto);
        let low = basic_from_quality(&quality(1.0), BestShotProfile::Auto);
        assert!(high.score > low.score);
        assert!(high.score.is_finite() && high.score < 100.0);
        assert_eq!(high.confidence, 0.3);
        assert_eq!(low.confidence, 0.3);
        assert_eq!(high.metrics.sharpness, 50.0);
        assert_eq!(high.metrics.exposure, 0.8);
        assert_eq!(high.metrics.resolution, 12_000_000);
        assert_eq!(high.metrics.tenengrad, 0.0);
        assert_eq!(high.metrics.directional_balance, 0.0);
        assert_eq!(high.metrics.highlight_clip, 0.0);
        assert_eq!(high.metrics.shadow_clip, 0.0);
        assert_eq!(high.metrics.noise, 0.0);
        assert_eq!(
            high.reasons,
            vec!["derived from existing visual quality".to_string()]
        );
        let zero = basic_from_quality(&quality(0.0), BestShotProfile::Group);
        assert_eq!(zero.score, 0.0);
    }

    #[test]
    fn tiny_and_oversized_images_are_handled() {
        let tiny = DynamicImage::ImageLuma8(GrayImage::new(1, 1));
        let s = analyze_basic_image(&tiny, BestShotProfile::Auto);
        assert!(s.score.is_finite() && s.score >= 0.0 && s.score <= 100.0);
        assert!(s.confidence.is_finite() && s.confidence >= 0.0 && s.confidence <= 1.0);
        assert_eq!(s.metrics.resolution, 1);
        assert_eq!(s.metrics.sharpness, 0.0);
        assert_eq!(s.metrics.tenengrad, 0.0);
        assert_eq!(s.metrics.noise, 0.0);
        assert!(!s.reasons.is_empty());

        // Larger than 512px: downscaled for analysis without panicking.
        let big = analyze_basic_image(
            &luma_image(1024, 768, |x, y| ((x + y) % 256) as u8),
            BestShotProfile::Portrait,
        );
        assert!(big.score.is_finite());
        assert_eq!(big.metrics.resolution, 1024 * 768);
        assert!(big.metrics.sharpness > 0.0);
    }
}
