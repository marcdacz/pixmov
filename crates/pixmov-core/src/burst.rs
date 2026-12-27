//! Burst detection support: perceptual hashing, image quality scoring,
//! EXIF orientation handling, and precise capture timestamps.
//!
//! Part 1 covers pure image analysis; exiftool-based preview extraction and
//! burst grouping policy land in later parts.

use std::path::Path;
use std::process::Command;

use chrono::{Duration as ChronoDuration, NaiveDateTime};
use image::{imageops::FilterType, DynamicImage};

/// Perceptual hash algorithm identifier stored alongside a hash value.
pub const PERCEPTUAL_ALGO: &str = "dhash64-v1";

/// Default time window (seconds) within which frames may form a burst.
pub const DEFAULT_BURST_WINDOW_SECONDS: f64 = 2.0;

/// Default minimum Hamming-distance threshold for near-duplicate frames.
pub const DEFAULT_BURST_THRESHOLD: u32 = 12;

/// Quality metrics computed from decoded image data.
#[derive(Debug, Clone, PartialEq)]
pub struct Quality {
    /// Laplacian variance of a downscaled thumbnail (higher = sharper).
    pub sharpness: f64,
    /// Mean-luma exposure score in `[0.0, 1.0]` (1.0 = perfect mid-gray mean).
    pub exposure: f64,
    /// Total pixel count of the original image.
    pub resolution: u64,
    /// Composite score combining sharpness, exposure, and resolution.
    pub score: f64,
}

/// Perceptual features of one frame: its 64-bit dHash and quality metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct VisualFeatures {
    pub hash: u64,
    pub quality: Quality,
}

impl VisualFeatures {
    /// Hamming distance between this frame's hash and another frame's hash.
    pub fn hamming_distance(&self, other: &Self) -> u32 {
        hamming_distance(self.hash, other.hash)
    }
}

/// Hamming distance between two 64-bit perceptual hashes.
pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Compute the 64-bit difference hash (dHash) of an image.
///
/// The image is converted to luma and resized to exactly 9x8 with Triangle
/// filtering; bit `y * 8 + x` is set when pixel `(x, y)` is brighter than
/// pixel `(x + 1, y)`.
pub fn dhash64(image: &DynamicImage) -> u64 {
    let gray = image.to_luma8();
    let small = image::imageops::resize(&gray, 9, 8, FilterType::Triangle);
    let mut hash = 0u64;
    for y in 0..8u32 {
        for x in 0..8u32 {
            let left = small.get_pixel(x, y).0[0];
            let right = small.get_pixel(x + 1, y).0[0];
            if left > right {
                hash |= 1u64 << (y * 8 + x);
            }
        }
    }
    hash
}

/// Compute quality metrics for an image.
///
/// Sharpness is the variance of the 4-neighbor Laplacian over interior pixels
/// of a 256px thumbnail; exposure measures deviation of mean luma from
/// mid-gray; the composite score weights both against resolution.
pub fn quality_of(image: &DynamicImage) -> Quality {
    let resolution = u64::from(image.width()) * u64::from(image.height());
    let thumb = image.thumbnail(256, 256).to_luma8();
    let (w, h) = (thumb.width(), thumb.height());

    // Exposure: mean luma vs. mid-gray.
    let mean = {
        let sum: u64 = thumb.pixels().map(|p| u64::from(p.0[0])).sum();
        let count = (u64::from(w) * u64::from(h)).max(1);
        sum as f64 / count as f64
    };
    let exposure = (1.0 - ((mean - 127.5).abs() / 127.5)).clamp(0.0, 1.0);

    // Sharpness: Laplacian variance over interior pixels of the thumbnail.
    let sharpness = if w < 3 || h < 3 {
        0.0
    } else {
        let mut sum = 0.0f64;
        let mut sum_sq = 0.0f64;
        let mut count = 0.0f64;
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let lap = 4.0 * f64::from(thumb.get_pixel(x, y).0[0])
                    - f64::from(thumb.get_pixel(x, y - 1).0[0])
                    - f64::from(thumb.get_pixel(x, y + 1).0[0])
                    - f64::from(thumb.get_pixel(x - 1, y).0[0])
                    - f64::from(thumb.get_pixel(x + 1, y).0[0]);
                sum += lap;
                sum_sq += lap * lap;
                count += 1.0;
            }
        }
        let mean_lap = sum / count;
        (sum_sq / count - mean_lap * mean_lap).max(0.0)
    };

    let score = (sharpness + 1e-6) * (0.25 + 0.75 * exposure) * (resolution as f64).sqrt().max(1.0);

    Quality {
        sharpness,
        exposure,
        resolution,
        score,
    }
}

/// Apply an EXIF orientation directive to a decoded image.
///
/// Accepts both the long descriptive names and the numeric orientation codes.
/// Unknown or missing values leave the image unchanged.
pub fn apply_orientation(image: DynamicImage, orientation: Option<&str>) -> DynamicImage {
    let directive = orientation.unwrap_or("").trim();
    match directive {
        "Rotate 90 CW" | "6" => image.rotate90(),
        "Rotate 180" | "3" => image.rotate180(),
        "Rotate 270 CW" | "8" => image.rotate270(),
        "Mirror horizontal" | "2" => image.fliph(),
        "Mirror vertical" | "4" => image.flipv(),
        "Mirror horizontal and rotate 270 CW" | "5" => image.rotate270().fliph(),
        "Mirror horizontal and rotate 90 CW" | "7" => image.rotate90().fliph(),
        _ => image,
    }
}

/// Compute visual features for an image after applying its EXIF orientation.
pub fn features_from_image(image: &DynamicImage, orientation: Option<&str>) -> VisualFeatures {
    let oriented = apply_orientation(image.clone(), orientation);
    VisualFeatures {
        hash: dhash64(&oriented),
        quality: quality_of(&oriented),
    }
}

/// Resolve the precise capture timestamp from a date plus raw metadata.
///
/// Uses the EXIF `SubSecTimeOriginal` value: leading ASCII digits are kept,
/// the first 9 are right-padded with zeros to nanosecond precision, and the
/// result is added to `date.datetime`. Values with no digits, or out of
/// nanosecond range, fall back to `date.datetime` unchanged.
pub fn effective_timestamp(
    date: &crate::metadata::CaptureDate,
    raw: &crate::metadata::RawMetadata,
) -> NaiveDateTime {
    let Some(raw_subsec) = raw.subsec_time_original.as_deref() else {
        return date.datetime;
    };
    let digits: String = raw_subsec
        .trim()
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return date.datetime;
    }
    // First 9 digits, right-padded with zeros to exactly 9 (nanoseconds).
    let mut padded = digits;
    padded.truncate(9);
    while padded.len() < 9 {
        padded.push('0');
    }
    match padded.parse::<u32>() {
        Ok(nanos) if nanos <= 999_999_999 => {
            date.datetime + ChronoDuration::nanoseconds(nanos as i64)
        }
        _ => date.datetime,
    }
}

/// Compute visual features from raw encoded image bytes, honoring EXIF orientation.
pub fn features_from_bytes(bytes: &[u8], orientation: Option<&str>) -> Option<VisualFeatures> {
    image::load_from_memory(bytes)
        .ok()
        .map(|img| features_from_image(&img, orientation))
}

/// Decode the image at `path` by detecting its format from content rather
/// than trusting the filename extension, so mislabeled images still decode.
fn open_image_by_content(path: &Path) -> Option<DynamicImage> {
    image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()
}

/// Compute visual features by opening and decoding the image at `path`.
pub fn features_from_path(path: &Path, orientation: Option<&str>) -> Option<VisualFeatures> {
    open_image_by_content(path).map(|img| features_from_image(&img, orientation))
}

/// Decode an image from raw encoded bytes, honoring EXIF orientation.
///
/// Unlike [`features_from_bytes`], this returns the oriented [`DynamicImage`]
/// itself for downstream best-shot analysis.
pub fn analysis_image_from_bytes(bytes: &[u8], orientation: Option<&str>) -> Option<DynamicImage> {
    image::load_from_memory(bytes)
        .ok()
        .map(|img| apply_orientation(img, orientation))
}

/// Decode the image at `path`, honoring EXIF orientation.
pub fn analysis_image_from_path(path: &Path, orientation: Option<&str>) -> Option<DynamicImage> {
    open_image_by_content(path).map(|img| apply_orientation(img, orientation))
}

/// Preview tag candidates for an ordinary image file.
const DEFAULT_PREVIEW_TAGS: &[&str] = &["-ThumbnailImage", "-PreviewImage"];
/// Preview tag candidates for camera RAW files; prefer the largest embedded
/// JPEG preview before falling back to thumbnails.
const RAW_PREVIEW_TAGS: &[&str] = &[
    "-JpgFromRaw",
    "-PreviewImage",
    "-JpgFromRaw2",
    "-ThumbnailImage",
];

/// Choose preview extraction tags from the optional ExifTool file type or
/// the path extension.
fn preview_tags(path: &Path, file_type: Option<&str>) -> &'static [&'static str] {
    let is_raw = file_type.is_some_and(crate::metadata::is_raw_file_type)
        || path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(crate::metadata::is_raw_extension);
    if is_raw {
        RAW_PREVIEW_TAGS
    } else {
        DEFAULT_PREVIEW_TAGS
    }
}

/// Load a decoded image for best-shot analysis, preferring direct decoding of
/// `path` and falling back to exiftool preview/thumbnail extraction when the
/// original cannot be decoded. Analysis images are optional: never panics,
/// returning `None` only when no decodable image is available.
pub fn extract_analysis_image(
    exiftool_bin: &Path,
    path: &Path,
    orientation: Option<&str>,
) -> Option<DynamicImage> {
    extract_analysis_image_with_type(exiftool_bin, path, orientation, None)
}

/// Variant of [`extract_analysis_image`] with an ExifTool file-type hint,
/// used to choose RAW preview tags even for mislabeled/unknown extensions.
pub fn extract_analysis_image_with_type(
    exiftool_bin: &Path,
    path: &Path,
    orientation: Option<&str>,
    file_type: Option<&str>,
) -> Option<DynamicImage> {
    if let Some(image) = analysis_image_from_path(path, orientation) {
        return Some(image);
    }
    for tag in preview_tags(path, file_type) {
        if let Some(bytes) = exiftool_preview(exiftool_bin, tag, path) {
            if let Some(image) = analysis_image_from_bytes(&bytes, orientation) {
                return Some(image);
            }
        }
    }
    None
}

/// Run `exiftool -b <tag> <path>` and return the raw preview bytes on success.
fn exiftool_preview(bin: &Path, tag: &str, path: &Path) -> Option<Vec<u8>> {
    let output = Command::new(bin)
        .args(["-b", tag])
        .arg(path)
        .output()
        .ok()?;
    if output.status.success() && !output.stdout.is_empty() {
        Some(output.stdout)
    } else {
        None
    }
}

/// Extract visual features from exiftool previews, falling back to decoding
/// the original file. Visual features are optional: never fails.
pub fn extract_visual_features(
    exiftool_bin: &Path,
    path: &Path,
    orientation: Option<&str>,
) -> Result<Option<VisualFeatures>, String> {
    extract_visual_features_with_type(exiftool_bin, path, orientation, None)
}

/// Variant of [`extract_visual_features`] with an ExifTool file-type hint,
/// used to choose RAW preview tags even for mislabeled/unknown extensions.
pub fn extract_visual_features_with_type(
    exiftool_bin: &Path,
    path: &Path,
    orientation: Option<&str>,
    file_type: Option<&str>,
) -> Result<Option<VisualFeatures>, String> {
    for tag in preview_tags(path, file_type) {
        if let Some(bytes) = exiftool_preview(exiftool_bin, tag, path) {
            if let Some(features) = features_from_bytes(&bytes, orientation) {
                return Ok(Some(features));
            }
        }
    }
    Ok(features_from_path(path, orientation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage};

    fn make_image(f: impl Fn(u32, u32) -> u8) -> DynamicImage {
        DynamicImage::ImageLuma8(GrayImage::from_fn(32, 16, |x, y| Luma([f(x, y)])))
    }

    #[test]
    fn dhash_and_hamming() {
        let inc = make_image(|x, _| (x * 8) as u8);
        let dec = make_image(|x, _| ((31 - x) * 8) as u8);
        let a = dhash64(&inc);
        let b = dhash64(&dec);
        assert_ne!(a, b);
        assert!(hamming_distance(a, b) > 12);
        assert_eq!(dhash64(&make_image(|x, _| (x * 8) as u8)), a);
        assert_eq!(hamming_distance(a, a), 0);
        let fa = VisualFeatures {
            hash: a,
            quality: quality_of(&inc),
        };
        let fb = VisualFeatures {
            hash: b,
            quality: quality_of(&dec),
        };
        assert_eq!(fa.hamming_distance(&fb), hamming_distance(a, b));
        assert_eq!(fa.hamming_distance(&fa), 0);
    }

    #[test]
    fn quality_metrics() {
        let checker = DynamicImage::ImageLuma8(GrayImage::from_fn(64, 64, |x, y| {
            Luma([if (x + y) % 2 == 0 { 255 } else { 0 }])
        }));
        let flat = DynamicImage::ImageLuma8(GrayImage::from_fn(64, 64, |_, _| Luma([128])));
        let black = DynamicImage::ImageLuma8(GrayImage::from_fn(64, 64, |_, _| Luma([0])));
        let (cq, fq, bq) = (quality_of(&checker), quality_of(&flat), quality_of(&black));
        assert!(cq.sharpness > fq.sharpness);
        assert!(fq.exposure > bq.exposure);
        assert_eq!(cq.resolution, 64 * 64);
        assert!(cq.score > 0.0 && cq.score.is_finite());
        let tiny = DynamicImage::ImageLuma8(GrayImage::new(1, 1));
        assert_eq!(quality_of(&tiny).sharpness, 0.0);
    }

    #[test]
    fn orientation_and_features() {
        let rgb = RgbImage::from_fn(32, 16, |x, y| {
            let p = ((x + y) % 2) as u8 * 60;
            if x < 16 {
                Rgb([255, p, 0])
            } else {
                Rgb([0, p, 255])
            }
        });
        let img = DynamicImage::ImageRgb8(rgb);
        let rotated = apply_orientation(img.clone(), Some("Rotate 90 CW"));
        assert_eq!((rotated.width(), rotated.height()), (16, 32));
        let by_code = apply_orientation(img.clone(), Some("6"));
        assert_eq!((by_code.width(), by_code.height()), (16, 32));
        assert_eq!(rotated, by_code);
        assert_eq!(
            apply_orientation(img.clone(), Some("Horizontal (normal)")),
            img
        );
        assert_eq!(apply_orientation(img.clone(), Some("Bogus")), img);
        let f1 = features_from_image(&img, Some("6"));
        assert_eq!(f1, features_from_image(&img, Some("6")));
        assert_eq!(f1.hash, dhash64(&rotated));
        assert_eq!(f1.quality, quality_of(&rotated));
    }

    #[test]
    fn effective_timestamp() {
        let datetime = NaiveDate::from_ymd_opt(2012, 9, 9)
            .unwrap()
            .and_hms_opt(7, 36, 11)
            .unwrap();
        let date = crate::metadata::CaptureDate {
            datetime,
            offset: None,
            provenance: crate::metadata::DateProvenance::ExifOriginal,
        };
        let ts = |subsec: Option<&str>| {
            let raw = crate::metadata::RawMetadata {
                subsec_time_original: subsec.map(|s| s.to_string()),
                ..Default::default()
            };
            super::effective_timestamp(&date, &raw)
        };
        let delta = |t: NaiveDateTime| (t - date.datetime).num_nanoseconds();
        assert_eq!(delta(ts(Some("123"))), Some(123_000_000));
        assert_eq!(delta(ts(Some("1234567890"))), Some(123_456_789));
        assert_eq!(delta(ts(Some("abc"))), Some(0));
        assert_eq!(delta(ts(None)), Some(0));
        assert_eq!(delta(ts(Some(""))), Some(0));
    }

    #[test]
    fn extraction_previews_and_fallbacks() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let preview_path = dir.path().join("preview.png");
        let real_path = dir.path().join("real.png");

        let preview = image::RgbImage::from_fn(32, 16, |x, y| {
            image::Rgb([(x * 5) as u8, (y * 10) as u8, 128])
        });
        DynamicImage::ImageRgb8(preview)
            .save(&preview_path)
            .unwrap();
        let real = image::RgbImage::from_fn(32, 16, |x, y| {
            image::Rgb([(x * 3) as u8, 200, (y * 15) as u8])
        });
        DynamicImage::ImageRgb8(real).save(&real_path).unwrap();

        // Byte-level extraction agrees with path-based extraction.
        let bytes = std::fs::read(&preview_path).unwrap();
        let from_bytes = features_from_bytes(&bytes, None);
        assert_eq!(from_bytes, features_from_path(&preview_path, None));
        assert!(from_bytes.is_some());
        assert_eq!(features_from_bytes(b"not an image", None), None);
        assert_eq!(
            features_from_path(&dir.path().join("missing.png"), None),
            None
        );

        // Missing exiftool binary: falls back to decoding the original file.
        let no_bin = extract_visual_features(
            Path::new("definitely-not-a-real-exiftool-binary"),
            &real_path,
            None,
        )
        .unwrap();
        assert_eq!(no_bin, features_from_path(&real_path, None));
        assert!(no_bin.is_some());

        // Fake exiftool serving preview bytes: the preview wins even though
        // the given path cannot be decoded at all.
        let script = dir.path().join("fake-exiftool");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ncat \"{}\"\n", preview_path.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let previewed =
            extract_visual_features(&script, Path::new("does-not-exist.jpg"), None).unwrap();
        assert_eq!(previewed, features_from_bytes(&bytes, None));
        assert!(previewed.is_some());

        // Failing exiftool script: fall back to image decoding of the path.
        let bad = dir.path().join("bad-exiftool");
        std::fs::write(&bad, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bad_fallback = extract_visual_features(&bad, &real_path, None).unwrap();
        assert_eq!(bad_fallback, features_from_path(&real_path, None));
        assert_eq!(
            extract_visual_features(&bad, Path::new("does-not-exist.jpg"), None),
            Ok(None)
        );
    }

    #[test]
    fn analysis_image_loading_and_extraction() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let real_path = dir.path().join("real.png");
        let rgb = image::RgbImage::from_fn(32, 16, |x, y| {
            image::Rgb([(x * 3) as u8, 200, (y * 15) as u8])
        });
        DynamicImage::ImageRgb8(rgb).save(&real_path).unwrap();

        // Direct decoding from a real PNG file and from its bytes.
        let from_path = analysis_image_from_path(&real_path, None).expect("real png");
        assert_eq!((from_path.width(), from_path.height()), (32, 16));
        let bytes = std::fs::read(&real_path).unwrap();
        assert_eq!(
            analysis_image_from_bytes(&bytes, None),
            Some(from_path.clone())
        );
        assert_eq!(analysis_image_from_bytes(b"not an image", None), None);
        assert_eq!(
            analysis_image_from_path(&dir.path().join("missing.png"), None),
            None
        );

        // Orientation applied: Rotate 90 CW swaps width and height.
        let rotated = analysis_image_from_path(&real_path, Some("Rotate 90 CW")).expect("rotated");
        assert_eq!((rotated.width(), rotated.height()), (16, 32));

        // Missing exiftool binary: falls back to decoding the real file.
        let no_bin = extract_analysis_image(
            Path::new("definitely-not-a-real-exiftool-binary"),
            &real_path,
            None,
        );
        assert_eq!(no_bin, Some(from_path.clone()));

        // Fake exiftool serving preview bytes: the preview wins for an
        // absent or undecodable original.
        let preview_path = dir.path().join("preview.png");
        let preview = image::RgbImage::from_fn(10, 4, |x, y| {
            image::Rgb([(x * 20) as u8, (y * 40) as u8, 7])
        });
        DynamicImage::ImageRgb8(preview)
            .save(&preview_path)
            .unwrap();
        let script = dir.path().join("fake-exiftool");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ncat \"{}\"\n", preview_path.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let previewed = extract_analysis_image(&script, Path::new("does-not-exist.jpg"), None)
            .expect("preview for absent original");
        assert_eq!((previewed.width(), previewed.height()), (10, 4));
        let junk_path = dir.path().join("junk.jpg");
        std::fs::write(&junk_path, b"not an image at all").unwrap();
        let previewed_junk =
            extract_analysis_image(&script, &junk_path, None).expect("preview for junk");
        assert_eq!((previewed_junk.width(), previewed_junk.height()), (10, 4));

        // Failing exiftool and an undecodable path: None, never panics.
        let bad = dir.path().join("bad-exiftool");
        std::fs::write(&bad, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            extract_analysis_image(&bad, Path::new("does-not-exist.jpg"), None),
            None
        );
        assert_eq!(extract_analysis_image(&bad, &junk_path, None), None);
    }

    #[test]
    fn decodes_mislabeled_and_bmp_images_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let rgb = image::RgbImage::from_fn(64, 48, |x, y| {
            image::Rgb([(x * 4) as u8, (y * 5) as u8, 120])
        });
        let image = DynamicImage::ImageRgb8(rgb);

        // PNG bytes saved with a .jpg extension must still decode by content.
        let png_path = dir.path().join("source.png");
        let mislabeled = dir.path().join("mislabeled.jpg");
        image.save(&png_path).unwrap();
        std::fs::copy(&png_path, &mislabeled).unwrap();
        assert!(features_from_path(&mislabeled, None).is_some());
        assert_eq!(
            analysis_image_from_path(&mislabeled, None).map(|img| (img.width(), img.height())),
            Some((64, 48))
        );

        // BMP decoding is enabled for burst/best-shot analysis.
        let bmp_path = dir.path().join("photo.bmp");
        image.save(&bmp_path).unwrap();
        assert!(features_from_path(&bmp_path, None).is_some());
        assert_eq!(
            analysis_image_from_path(&bmp_path, None).map(|img| (img.width(), img.height())),
            Some((64, 48))
        );
    }

    #[test]
    fn raw_preview_tags_prefer_jpg_from_raw() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let png_path = dir.path().join("preview.png");
        let img = image::RgbImage::from_fn(32, 16, |x, y| {
            image::Rgb([(x * 7) as u8, (y * 15) as u8, 90])
        });
        DynamicImage::ImageRgb8(img).save(&png_path).unwrap();
        // Script only serves a preview for -JpgFromRaw, recording the tag it
        // was asked for. This proves RAW detection selects the RAW tag order.
        let script = dir.path().join("fake-exiftool");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$2\" >> \"{}\"\nif [ \"$2\" = \"-JpgFromRaw\" ]; then cat \"{}\"; fi\n",
                dir.path().join("tags.log").display(),
                png_path.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let raw_path = dir.path().join("unknown.bin");
        std::fs::write(&raw_path, b"raw bytes").unwrap();
        let decoded = extract_analysis_image_with_type(&script, &raw_path, None, Some("NEF"))
            .expect("RAW JpgFromRaw preview");
        assert_eq!((decoded.width(), decoded.height()), (32, 16));
        let tags = std::fs::read_to_string(dir.path().join("tags.log")).unwrap();
        assert_eq!(tags.lines().next(), Some("-JpgFromRaw"));
        // A normal JPEG/unknown type still uses the default tag order.
        let default_tags = preview_tags(Path::new("photo.jpg"), Some("JPEG"));
        assert_eq!(default_tags, DEFAULT_PREVIEW_TAGS);
        let raw_ext_tags = preview_tags(Path::new("photo.nef"), None);
        assert_eq!(raw_ext_tags, RAW_PREVIEW_TAGS);
    }
}
