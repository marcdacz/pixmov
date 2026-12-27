//! Integration coverage for camera RAW support through the compiled binary.
//! Uses a TIFF-based synthetic `.NEF` stand-in (ExifTool reports FileType NEF)
//! so the RAW extension validation, metadata/date capture, and destination
//! extension path are exercised with real ExifTool.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/formats")
        .join(rel)
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn raw_extension_imports_with_exif_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    let dest = root.join("Events");
    std::fs::create_dir(&card).unwrap();
    std::fs::copy(fixture("photo_exif.tif"), card.join("DSC_0001.NEF")).unwrap();

    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--keep-bursts",
        "--output",
        "json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let events: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let item = events
        .iter()
        .find(|e| e["type"] == "item")
        .expect("item event");
    assert_eq!(item["source"], serde_json::json!("DSC_0001.NEF"));
    assert_eq!(item["status"], serde_json::json!("copy"));
    let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.nef";
    assert_eq!(item["target"], serde_json::json!(target));
    assert_eq!(item["provenance"], serde_json::json!("exif-original"));
    assert_eq!(
        std::fs::read(dest.join(target)).unwrap(),
        std::fs::read(fixture("photo_exif.tif")).unwrap()
    );
    // Source remains untouched.
    assert!(card.join("DSC_0001.NEF").exists());
}

#[test]
fn real_raw_samples_have_metadata_and_embedded_previews() {
    use pixmov_core::metadata::{
        is_raw_extension, is_raw_file_type, ExifToolProvider, MetadataProvider,
    };

    fn raw_files(dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(is_raw_extension)
            })
            .collect();
        paths.sort();
        paths
    }

    fn check_sample(provider: &ExifToolProvider, path: &Path, checked: &mut Vec<String>) {
        use pixmov_core::burst::{
            extract_analysis_image_with_type, extract_visual_features_with_type,
        };
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let raw = provider
            .read_raw(path)
            .unwrap_or_else(|e| panic!("metadata for {}: {e}", path.display()));
        let file_type = raw
            .file_type
            .as_deref()
            .unwrap_or_else(|| panic!("missing FileType for {}", path.display()));
        assert!(
            is_raw_file_type(file_type),
            "{}: unexpected FileType {file_type}",
            path.display()
        );
        let image = extract_analysis_image_with_type(
            Path::new("exiftool"),
            path,
            raw.orientation.as_deref(),
            Some(file_type),
        )
        .unwrap_or_else(|| panic!("no decodable embedded preview for {}", path.display()));
        assert!(
            image.width() > 0 && image.height() > 0,
            "{}",
            path.display()
        );
        let features = extract_visual_features_with_type(
            Path::new("exiftool"),
            path,
            raw.orientation.as_deref(),
            Some(file_type),
        )
        .unwrap_or_else(|e| panic!("visual features for {}: {e}", path.display()));
        assert!(
            features.is_some(),
            "no visual features for {}",
            path.display()
        );
        checked.push(ext);
    }

    let provider = ExifToolProvider::new();
    let fixtures_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/raw");

    // Committed representative subset always runs.
    let subset = fixtures_root.join("subset");
    let subset_files = raw_files(&subset);
    assert!(
        !subset_files.is_empty(),
        "committed RAW subset missing at {}",
        subset.display()
    );
    let mut subset_exts = Vec::new();
    for path in &subset_files {
        check_sample(&provider, path, &mut subset_exts);
    }
    for expected in ["nef", "cr2", "cr3", "arw", "raf"] {
        assert!(
            subset_exts.iter().any(|ext| ext == expected),
            "committed RAW subset missing .{expected}; found {subset_exts:?}"
        );
    }

    // Optional larger spike set, either via PIXMOV_RAW_SAMPLES or the
    // git-ignored fixtures/raw/ directory.
    let extra_dir = std::env::var_os("PIXMOV_RAW_SAMPLES")
        .map(PathBuf::from)
        .unwrap_or_else(|| fixtures_root.clone());
    let extra_files = raw_files(&extra_dir);
    if extra_files.is_empty() {
        eprintln!(
            "no optional RAW samples in {} (run scripts/fetch_raw_samples.sh for more formats)",
            extra_dir.display()
        );
    } else {
        let mut extra_exts = Vec::new();
        for path in &extra_files {
            check_sample(&provider, path, &mut extra_exts);
        }
        eprintln!(
            "validated {} optional RAW samples from {}: {extra_exts:?}",
            extra_files.len(),
            extra_dir.display()
        );
    }
}
