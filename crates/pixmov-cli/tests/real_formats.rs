//! Integration test: import every real fixture format through the compiled
//! `pixmov` binary with real ExifTool, verifying capture dates, provenance
//! labels, collision suffixes, byte-exact copies, untouched sources, and the
//! duplicate-detection rerun.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Path of a file inside the repository's format fixture tree.
fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/formats")
        .join(rel)
}

/// Run the pixmov binary with the given arguments.
fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args(args)
        .output()
        .unwrap()
}

/// Copy the fixture `name` onto the simulated camera card under its own name.
fn copy_fixture(name: &str, card: &Path) {
    std::fs::copy(fixture(name), card.join(name)).unwrap();
}

/// The 29 fixture files copied onto the card. Six have no embedded capture
/// date (photo_missing.jpg, video_mpeg.mpg, video_mpeg.mpeg, video_flv.flv,
/// photo_gif.gif, photo_bmp.bmp) and are skipped by the `--missing-date skip`
/// policy.
const FIXTURES: [&str; 29] = [
    "photo_exif.jpg",
    "photo_exif.jpeg",
    "photo_exif.png",
    "photo_exif.heic",
    "photo_exif.heif",
    "photo_exif.tif",
    "photo_exif.tiff",
    "photo_exif.dng",
    "photo_exif_negative_offset.jpg",
    "photo_xmp.jpg",
    "photo_createdate.jpg",
    "photo_malformed.jpg",
    "photo_leap.jpg",
    "photo_zero.jpg",
    "photo_gif.gif",
    "video_keys.mov",
    "video_keys.mp4",
    "video_riff.avi",
    "video_userdata.m4v",
    "video_unzoned.mov",
    "video_3gp.3gp",
    "video_3g2.3g2",
    "video_wmv.wmv",
    "video_mkv.mkv",
    "video_mpeg.mpg",
    "video_mpeg.mpeg",
    "video_flv.flv",
    "photo_missing.jpg",
    "photo_bmp.bmp",
];

/// Item lines expected on stdout of the first run (scan order is ascending
/// by native path bytes, so collision suffixes are deterministic).
const ITEMS: [&str; 29] = [
    "COPY photo_exif.jpg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]",
    "COPY photo_exif.jpeg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpeg [exif-original]",
    "COPY photo_exif.png -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.png [exif-original]",
    "COPY photo_exif.heic -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.heic [exif-original]",
    "COPY photo_exif.heif -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.heif [exif-original]",
    "COPY photo_exif.tif -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.tif [exif-original]",
    "COPY photo_exif.tiff -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.tiff [exif-original]",
    "COPY photo_exif.dng -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.dng [exif-original]",
    "COPY photo_exif_negative_offset.jpg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg [exif-original]",
    "COPY photo_xmp.jpg -> 2013/04_Apr/2013-04-05/2013-04-05 06.07.08.jpg [xmp-original]",
    "COPY photo_createdate.jpg -> 2011/01_Jan/2011-01-02/2011-01-02 03.04.05.jpg [exif-createdate]",
    "COPY photo_malformed.jpg -> 2011/01_Jan/2011-01-02/2011-01-02 03.04.05__2.jpg [exif-createdate]",
    "COPY photo_zero.jpg -> 2011/01_Jan/2011-01-02/2011-01-02 03.04.05__3.jpg [exif-createdate]",
    "COPY photo_leap.jpg -> 2016/02_Feb/2016-02-29/2016-02-29 23.59.59.jpg [exif-original]",
    "COPY video_keys.mov -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov [quicktime-keys]",
    "COPY video_keys.mp4 -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mp4 [quicktime-keys]",
    "COPY video_riff.avi -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.avi [riff-datecreated]",
    "COPY video_userdata.m4v -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.m4v [quicktime-userdata]",
    "COPY video_unzoned.mov -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.mov [quicktime-unzoned]",
    "COPY video_3gp.3gp -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.3gp [quicktime-unzoned]",
    "COPY video_3g2.3g2 -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.3g2 [quicktime-unzoned]",
    "COPY video_wmv.wmv -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.wmv [asf-creationdate]",
    "COPY video_mkv.mkv -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mkv [matroska-datetimeoriginal]",
    "SKIP photo_missing.jpg [missing-date]",
    "SKIP video_mpeg.mpg [missing-date]",
    "SKIP video_mpeg.mpeg [missing-date]",
    "SKIP video_flv.flv [missing-date]",
    "SKIP photo_gif.gif [missing-date]",
    "SKIP photo_bmp.bmp [missing-date]",
];

/// Each imported file's destination-relative target mapped to its fixture.
fn targets() -> BTreeMap<&'static str, &'static str> {
    const PAIRS: [(&str, &str); 23] = [
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg",
            "photo_exif.jpg",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpeg",
            "photo_exif.jpeg",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.png",
            "photo_exif.png",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.heic",
            "photo_exif.heic",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.heif",
            "photo_exif.heif",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.tif",
            "photo_exif.tif",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.tiff",
            "photo_exif.tiff",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.dng",
            "photo_exif.dng",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg",
            "photo_exif_negative_offset.jpg",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov",
            "video_keys.mov",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mp4",
            "video_keys.mp4",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.avi",
            "video_riff.avi",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.m4v",
            "video_userdata.m4v",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.mov",
            "video_unzoned.mov",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.3gp",
            "video_3gp.3gp",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.3g2",
            "video_3g2.3g2",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.wmv",
            "video_wmv.wmv",
        ),
        (
            "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mkv",
            "video_mkv.mkv",
        ),
        (
            "2013/04_Apr/2013-04-05/2013-04-05 06.07.08.jpg",
            "photo_xmp.jpg",
        ),
        (
            "2011/01_Jan/2011-01-02/2011-01-02 03.04.05.jpg",
            "photo_createdate.jpg",
        ),
        (
            "2011/01_Jan/2011-01-02/2011-01-02 03.04.05__2.jpg",
            "photo_malformed.jpg",
        ),
        (
            "2011/01_Jan/2011-01-02/2011-01-02 03.04.05__3.jpg",
            "photo_zero.jpg",
        ),
        (
            "2016/02_Feb/2016-02-29/2016-02-29 23.59.59.jpg",
            "photo_leap.jpg",
        ),
    ];
    PAIRS.into_iter().collect()
}

#[test]
fn all_real_formats_dates_and_collisions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    let dest = root.join("Events");
    std::fs::create_dir(&card).unwrap();
    for name in FIXTURES {
        copy_fixture(name, &card);
    }

    // Snapshot source bytes so the run can be checked against them.
    let mut source_before: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for name in FIXTURES {
        source_before.insert(name.to_string(), std::fs::read(card.join(name)).unwrap());
    }

    // 1. First real run over the card.
    let log = root.join("run.log");
    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--verbose",
        "--keep-bursts",
        "--missing-date",
        "skip",
        "--log-file",
        log.to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "run 1 stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in ITEMS {
        assert!(stdout.contains(needle), "run 1 stdout missing {needle:?}");
    }
    // Transferred bytes must equal the sum of the 23 imported fixture sizes;
    // the six fixtures without an embedded capture date are skipped by the
    // run and contribute no bytes.
    const UNDATED: [&str; 6] = [
        "photo_missing.jpg",
        "video_mpeg.mpg",
        "video_mpeg.mpeg",
        "video_flv.flv",
        "photo_gif.gif",
        "photo_bmp.bmp",
    ];
    let mut bytes = 0u64;
    for name in FIXTURES {
        if !UNDATED.contains(&name) {
            bytes += std::fs::metadata(fixture(name)).unwrap().len();
        }
    }
    for needle in [
        "Scanned: 29  Transferred: 23  Would transfer: 0",
        "Duplicates: 0  Unsupported: 0  Missing date: 6",
        "Failed: 0  Run errors: 0",
        &format!("Bytes transferred: {bytes}  Bytes planned: 0"),
    ] {
        assert!(stdout.contains(needle), "run 1 stdout missing {needle:?}");
    }

    // 2. Every target exists byte-for-byte (covers the spot checks: the .heif
    // copy, the __2.mov collision copy, the 2011 __3.jpg copy, and the legacy
    // 3gp/3g2/wmv/mkv copies).
    for (target, name) in targets() {
        let copied = std::fs::read(dest.join(target))
            .unwrap_or_else(|e| panic!("missing target {target}: {e}"));
        assert_eq!(
            copied,
            std::fs::read(fixture(name)).unwrap(),
            "target {target} != fixture {name}"
        );
    }
    // Source files on the card are unchanged.
    for (name, before) in &source_before {
        assert_eq!(
            std::fs::read(card.join(name)).unwrap(),
            *before,
            "source {name} changed"
        );
    }

    // 3. Rerun over the populated destination: everything is a duplicate.
    let log2 = root.join("run2.log");
    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--verbose",
        "--keep-bursts",
        "--missing-date",
        "skip",
        "--log-file",
        log2.to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "run 2 stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "Scanned: 29  Transferred: 0  Would transfer: 0",
        "Duplicates: 23  Unsupported: 0  Missing date: 6",
        "Failed: 0  Run errors: 0",
    ] {
        assert!(stdout.contains(needle), "run 2 stdout missing {needle:?}");
    }
    assert!(log2.exists(), "run 2 log file missing");
}
