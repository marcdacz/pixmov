//! Integration tests for opt-in-by-default format reclassification:
//! mislabeled supported extensions, unknown/missing extensions, AppleDouble
//! sidecars, and `--no-reclassify` strict behavior through the real binary
//! and ExifTool.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::{find_item_by_source, format_fixture, json_lines, run, single_event};

fn write_apple_double(path: &Path) {
    let mut bytes = vec![0u8; 4096];
    bytes[..8].copy_from_slice(&[0, 5, 22, 7, 0, 2, 0, 0]);
    bytes[8..24].copy_from_slice(b"Mac OS X        ");
    std::fs::write(path, bytes).unwrap();
}

/// Create the fixture card with mislabeled, unknown-extension, AppleDouble,
/// unsupported and empty files.
fn make_card(card: &Path) {
    std::fs::create_dir_all(card).unwrap();
    std::fs::copy(format_fixture("photo_exif.tif"), card.join("tiff_as.jpg")).unwrap();
    std::fs::copy(format_fixture("photo_exif.png"), card.join("png_as.jpg")).unwrap();
    std::fs::copy(format_fixture("photo_exif.jpg"), card.join("jpeg_as.bin")).unwrap();
    std::fs::copy(format_fixture("video_3gp.3gp"), card.join("video_as.mov")).unwrap();
    std::fs::copy(
        format_fixture("video_3g2.3g2"),
        card.join("video_unknown.dat"),
    )
    .unwrap();
    std::fs::copy(format_fixture("photo_exif.jpg"), card.join("thumb.thm")).unwrap();
    write_apple_double(&card.join("apple.jpg"));
    std::fs::write(card.join("notes.txt"), b"notes").unwrap();
    std::fs::write(card.join("empty.jpg"), b"").unwrap();
}

const EXPECTED_TARGETS: [(&str, &str, &str, &str); 5] = [
    (
        "tiff_as.jpg",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.tif",
        "photo_exif.tif",
        "exif-original",
    ),
    (
        "png_as.jpg",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.png",
        "photo_exif.png",
        "exif-original",
    ),
    (
        "jpeg_as.bin",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg",
        "photo_exif.jpg",
        "exif-original",
    ),
    (
        "video_as.mov",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.3gp",
        "video_3gp.3gp",
        "quicktime-unzoned",
    ),
    (
        "video_unknown.dat",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.3g2",
        "video_3g2.3g2",
        "quicktime-unzoned",
    ),
];

#[test]
fn reclassify_default_imports_mislabeled_and_unknown_media() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    make_card(&card);
    let mut source_before: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in std::fs::read_dir(&card).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().to_string();
        source_before.insert(name, std::fs::read(entry.path()).unwrap());
    }

    // 1. Default dry run: reclassify is enabled without a flag.
    let dest_dry = root.join("EventsDry");
    let out = run(&[
        card.to_str().unwrap(),
        dest_dry.to_str().unwrap(),
        "--dry-run",
        "--keep-bursts",
        "--output",
        "json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "dry stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    for (source, target, _, provenance) in EXPECTED_TARGETS {
        let item = find_item_by_source(&events, source)
            .unwrap_or_else(|| panic!("missing item event for {source}"));
        assert_eq!(item["status"], serde_json::json!("plan"), "{source}");
        assert_eq!(item["target"], serde_json::json!(target), "{source}");
        assert_eq!(
            item["provenance"],
            serde_json::json!(provenance),
            "{source}"
        );
    }
    for source in ["thumb.thm", "apple.jpg", "notes.txt"] {
        assert_eq!(
            find_item_by_source(&events, source)
                .unwrap_or_else(|| panic!("missing item event for {source}"))["status"],
            serde_json::json!("unsupported"),
            "{source}"
        );
    }
    assert_eq!(
        find_item_by_source(&events, "empty.jpg")
            .unwrap_or_else(|| panic!("missing item event for empty.jpg"))["status"],
        serde_json::json!("error")
    );
    assert_eq!(
        find_item_by_source(&events, "empty.jpg")
            .unwrap_or_else(|| panic!("missing item event for empty.jpg"))["code"],
        serde_json::json!("METADATA_FAILED")
    );
    let summary = single_event(&events, "summary");
    assert_eq!(summary["status"], serde_json::json!("partial-error"));
    assert_eq!(summary["exit_code"], serde_json::json!(1));
    assert_eq!(summary["counters"]["scanned"], serde_json::json!(9));
    assert_eq!(summary["counters"]["would_transfer"], serde_json::json!(5));
    assert_eq!(summary["counters"]["unsupported"], serde_json::json!(3));
    assert_eq!(summary["counters"]["failed"], serde_json::json!(1));

    // 2. Real default run copies the five corrected targets byte-exactly.
    let dest = root.join("Events");
    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--keep-bursts",
        "--output",
        "json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "real stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    for (source, target, fixture_name, provenance) in EXPECTED_TARGETS {
        let item = find_item_by_source(&events, source)
            .unwrap_or_else(|| panic!("missing item event for {source}"));
        assert_eq!(item["status"], serde_json::json!("copy"), "{source}");
        assert_eq!(item["target"], serde_json::json!(target), "{source}");
        assert_eq!(
            item["provenance"],
            serde_json::json!(provenance),
            "{source}"
        );
        assert_eq!(
            std::fs::read(dest.join(target)).unwrap(),
            std::fs::read(format_fixture(fixture_name)).unwrap(),
            "{source} -> {target}"
        );
    }
    let summary = single_event(&events, "summary");
    assert_eq!(summary["counters"]["scanned"], serde_json::json!(9));
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(5));
    assert_eq!(summary["counters"]["unsupported"], serde_json::json!(3));
    assert_eq!(summary["counters"]["failed"], serde_json::json!(1));

    // Sources are unchanged, including files that failed or stayed unsupported.
    for (name, before) in &source_before {
        assert_eq!(
            &std::fs::read(card.join(name)).unwrap(),
            before,
            "source {name} changed"
        );
    }

    // 3. Rerun: corrected destinations are duplicates, idempotent.
    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--keep-bursts",
        "--output",
        "json",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    for (source, _, _, _) in EXPECTED_TARGETS {
        assert_eq!(
            find_item_by_source(&events, source)
                .unwrap_or_else(|| panic!("missing item event for {source}"))["status"],
            serde_json::json!("duplicate")
        );
    }
    let summary = single_event(&events, "summary");
    assert_eq!(summary["counters"]["duplicates"], serde_json::json!(5));
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(0));
    assert_eq!(summary["counters"]["unsupported"], serde_json::json!(3));
    assert_eq!(summary["counters"]["failed"], serde_json::json!(1));
}

#[test]
fn no_reclassify_keeps_strict_extension_behavior() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    make_card(&card);
    let dest = root.join("Events");
    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--dry-run",
        "--keep-bursts",
        "--no-reclassify",
        "--output",
        "json",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    for source in ["tiff_as.jpg", "png_as.jpg", "video_as.mov", "apple.jpg"] {
        let item = find_item_by_source(&events, source)
            .unwrap_or_else(|| panic!("missing item event for {source}"));
        assert_eq!(item["status"], serde_json::json!("error"), "{source}");
        assert_eq!(item["code"], serde_json::json!("INVALID_MEDIA"), "{source}");
    }
    for source in ["jpeg_as.bin", "video_unknown.dat", "thumb.thm", "notes.txt"] {
        assert_eq!(
            find_item_by_source(&events, source)
                .unwrap_or_else(|| panic!("missing item event for {source}"))["status"],
            serde_json::json!("unsupported"),
            "{source}"
        );
    }
    assert_eq!(
        find_item_by_source(&events, "empty.jpg")
            .unwrap_or_else(|| panic!("missing item event for empty.jpg"))["status"],
        serde_json::json!("error")
    );
    let summary = single_event(&events, "summary");
    assert_eq!(summary["counters"]["scanned"], serde_json::json!(9));
    assert_eq!(summary["counters"]["would_transfer"], serde_json::json!(0));
    assert_eq!(summary["counters"]["unsupported"], serde_json::json!(4));
    assert_eq!(summary["counters"]["failed"], serde_json::json!(5));
}

#[test]
fn reclassify_handles_cross_kind_extensions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir_all(&card).unwrap();
    // Video content with a photo extension (photo planning -> Direct path).
    std::fs::copy(
        format_fixture("video_3gp.3gp"),
        card.join("clip_as_photo.jpg"),
    )
    .unwrap();
    // Photo content with a video extension (normal process_media path).
    std::fs::copy(
        format_fixture("photo_exif.tif"),
        card.join("photo_as_video.mov"),
    )
    .unwrap();
    let dest = root.join("Events");
    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--dry-run",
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
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    let video = find_item_by_source(&events, "clip_as_photo.jpg")
        .unwrap_or_else(|| panic!("missing item event for clip_as_photo.jpg"));
    assert_eq!(video["status"], serde_json::json!("plan"));
    assert_eq!(
        video["target"],
        serde_json::json!("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.3gp")
    );
    assert_eq!(video["provenance"], serde_json::json!("quicktime-unzoned"));
    let photo = find_item_by_source(&events, "photo_as_video.mov")
        .unwrap_or_else(|| panic!("missing item event for photo_as_video.mov"));
    assert_eq!(photo["status"], serde_json::json!("plan"));
    assert_eq!(
        photo["target"],
        serde_json::json!("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.tif")
    );
    assert_eq!(photo["provenance"], serde_json::json!("exif-original"));
    let summary = single_event(&events, "summary");
    assert_eq!(summary["counters"]["scanned"], serde_json::json!(2));
    assert_eq!(summary["counters"]["would_transfer"], serde_json::json!(2));
    assert_eq!(summary["counters"]["failed"], serde_json::json!(0));

    // Real run exercises the Direct cross-kind copy path as well.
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
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    assert_eq!(
        find_item_by_source(&events, "clip_as_photo.jpg")
            .unwrap_or_else(|| panic!("missing item event for clip_as_photo.jpg"))["status"],
        serde_json::json!("copy")
    );
    assert_eq!(
        find_item_by_source(&events, "photo_as_video.mov")
            .unwrap_or_else(|| panic!("missing item event for photo_as_video.mov"))["status"],
        serde_json::json!("copy")
    );
    assert_eq!(
        std::fs::read(dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.3gp")).unwrap(),
        std::fs::read(format_fixture("video_3gp.3gp")).unwrap()
    );
    assert_eq!(
        std::fs::read(dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.tif")).unwrap(),
        std::fs::read(format_fixture("photo_exif.tif")).unwrap()
    );
}

#[test]
fn reclassify_move_removes_source_only_after_verified_copy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir_all(&card).unwrap();
    std::fs::copy(format_fixture("photo_exif.tif"), card.join("tiff_as.jpg")).unwrap();
    let dest = root.join("Events");
    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--mode",
        "move",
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
    assert!(!card.join("tiff_as.jpg").exists());
    assert_eq!(
        std::fs::read(dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.tif")).unwrap(),
        std::fs::read(format_fixture("photo_exif.tif")).unwrap()
    );
}
