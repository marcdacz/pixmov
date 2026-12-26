//! Integration test: capture-time planning is stable across host timezones.
//! Unzoned and offset-bearing dates plan identically regardless of the TZ env.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Path of a file inside the repository's format fixture tree.
fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("fixtures/formats")
        .join(rel)
}

/// Item lines expected on stdout of a dry-run (scan order is ascending by
/// native path bytes, so collision suffixes are deterministic).
const PLAN_LINES: [&str; 3] = [
    "PLAN photo_exif.jpg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]",
    "PLAN video_keys.mov -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov [quicktime-keys]",
    "PLAN video_unzoned.mov -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.mov [quicktime-unzoned]",
];

/// Times that would appear if the host timezone leaked into planning.
const TZ_LEAKS: [&str; 3] = ["23.36.11", "15.36.11", "16.36.11"];

#[test]
fn unzoned_and_offset_dates_are_stable_across_host_timezones() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    for name in ["video_keys.mov", "video_unzoned.mov", "photo_exif.jpg"] {
        std::fs::copy(fixture(name), card.join(name)).unwrap();
    }

    // Dry-run under three host timezones: identical plans, no destination.
    for tz in ["UTC", "Asia/Tokyo", "America/New_York"] {
        let dest = root.join(format!("Events-{tz}"));
        // TZ names may contain '/', so keep the log file flat under the root.
        let log = root.join(format!("dry-{}.log", tz.replace('/', "_")));
        let out = Command::new(env!("CARGO_BIN_EXE_pixmov"))
            .args([
                card.to_str().unwrap(),
                dest.to_str().unwrap(),
                "--dry-run",
                "--verbose",
                "--log-file",
                log.to_str().unwrap(),
            ])
            .env("TZ", tz)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "dry-run {tz} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        for needle in PLAN_LINES {
            assert!(stdout.contains(needle), "dry-run {tz} missing {needle:?}");
        }
        for leak in TZ_LEAKS {
            assert!(!stdout.contains(leak), "dry-run {tz} leaked {leak:?}");
        }
        assert!(
            !dest.exists(),
            "dry-run {tz} must not create the destination"
        );
    }

    // One real run under New York time: byte-exact copy at the planned target.
    let dest = root.join("Events-real");
    let log = root.join("dry-real.log");
    let out = Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args([
            card.to_str().unwrap(),
            dest.to_str().unwrap(),
            "--verbose",
            "--log-file",
            log.to_str().unwrap(),
        ])
        .env("TZ", "America/New_York")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "real run stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let target = dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov");
    assert!(
        target.exists(),
        "real run target missing: {}",
        target.display()
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        std::fs::read(fixture("video_keys.mov")).unwrap(),
        "real run target bytes != source video_keys.mov"
    );
}
