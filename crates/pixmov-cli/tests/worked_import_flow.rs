//! Integration test for the worked-import scenario: a real run against the
//! worked-import fixtures, a rerun over the populated destination, and a dry run over
//! a fresh fixture, all driven through the compiled `pixmov` binary.

mod common;

use common::{assert_all, assert_ordered, fresh_worked_fixture, run, snapshot, workdir_has_state};

/// Default-template target folder for the fixture capture date
/// (2012-09-09 07:36:11).
const TARGET_DIR: &str = "2012/09_Sep/2012-09-09";

/// Item lines expected on stdout and in the log of the first real run, in
/// scan order (`a/` then `b/`, then top-level files).
const RUN1_ITEMS: [&str; 7] = [
    "COPY a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]",
    "SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg",
    "COPY b/IMG_0002.jpg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg [exif-original]",
    "COPY b/clip.MOV -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov [quicktime-keys]",
    "SKIP b/old.mp4 [duplicate] -> misc/archived.mp4",
    "SKIP notes.txt [unsupported]",
    "SKIP unknown.png [missing-date]",
];

/// Item lines expected on stdout of the dry run, in scan order.
const DRY_ITEMS: [&str; 5] = [
    "PLAN a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]",
    "SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg",
    "PLAN b/IMG_0002.jpg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg [exif-original]",
    "PLAN b/clip.MOV -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov [quicktime-keys]",
    "SKIP b/old.mp4 [duplicate] -> misc/archived.mp4",
];

/// Duplicate SKIP lines expected in the log of the rerun.
const RUN2_SKIPS: [&str; 5] = [
    "SKIP a/IMG_0001.JPG [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg",
    "SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg",
    "SKIP b/IMG_0002.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg",
    "SKIP b/clip.MOV [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov",
    "SKIP b/old.mp4 [duplicate] -> misc/archived.mp4",
];

/// Summary lines of the first real run, expected on stdout and in the log.
const RUN1_SUMMARY: [&str; 5] = [
    "Status: completed",
    "Scanned: 7  Transferred: 3  Would transfer: 0",
    "Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0",
    "Failed: 0  Run errors: 0",
    "Bytes transferred: 17000  Bytes planned: 0",
];

#[test]
fn worked_scenario_real_rerun_and_dry_run() {
    // 1. Real run over fresh fixture copies.
    let (_root, card, events, tmp) = fresh_worked_fixture();
    let source_before = snapshot(&card).unwrap();
    let dest_before = snapshot(&events).unwrap();
    let log1 = tmp.join("run1.log");
    let (card_str, events_str, log1_str) = (
        card.to_str().unwrap(),
        events.to_str().unwrap(),
        log1.to_str().unwrap(),
    );
    let out = run(&[
        card_str,
        events_str,
        "--verbose",
        "--missing-date",
        "skip",
        "--log-file",
        log1_str,
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "run 1 stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_ordered(&stdout, &RUN1_ITEMS, "run 1 stdout");
    assert_all(&stdout, &RUN1_SUMMARY, "run 1 stdout");
    assert_all(
        &stdout,
        &[
            "Index diagnostics",
            "Destination media paths inspected: 1",
            "New copy verification bytes read: 17000",
        ],
        "run 1 stdout",
    );
    let log1_text = std::fs::read_to_string(&log1).unwrap();
    assert_all(&log1_text, &RUN1_SUMMARY, "run 1 log");
    assert_all(&log1_text, &RUN1_ITEMS, "run 1 log");
    assert_all(
        &log1_text,
        &[
            "Pixmov report\nreal\n",
            "Log level: info",
            "Start:",
            "Source: ",
            "Destination: ",
            "End:",
            "Index diagnostics",
        ],
        "run 1 log",
    );
    // Copied files match their sources byte for byte; the archive is untouched.
    let dest_dir = events.join(TARGET_DIR);
    for (name, src) in [
        ("2012-09-09 07.36.11.jpg", "a/IMG_0001.JPG"),
        ("2012-09-09 07.36.11__2.jpg", "b/IMG_0002.jpg"),
        ("2012-09-09 07.36.11.mov", "b/clip.MOV"),
    ] {
        assert_eq!(
            std::fs::read(dest_dir.join(name)).unwrap(),
            std::fs::read(card.join(src)).unwrap()
        );
    }
    assert_eq!(
        snapshot(&events).unwrap()["misc/archived.mp4"],
        dest_before["misc/archived.mp4"]
    );
    assert_eq!(
        snapshot(&card).unwrap(),
        source_before,
        "source tree must stay untouched"
    );
    assert!(
        events.join(".pixmov/index.sqlite3").exists(),
        "index missing after real run"
    );
    let after = snapshot(&events).unwrap();
    assert_eq!(
        after.keys().filter(|k| !k.starts_with(".pixmov")).count(),
        4
    );

    // 2. Rerun over the populated destination: everything is a duplicate.
    let log2 = tmp.join("run2.log");
    let out = run(&[
        card_str,
        events_str,
        "--verbose",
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
    assert_all(
        &stdout,
        &[
            "Status: completed",
            "Scanned: 7  Transferred: 0  Would transfer: 0",
            "Duplicates: 5  Unsupported: 1  Missing date: 1  Special: 0",
            "Failed: 0  Run errors: 0",
            "Bytes transferred: 0  Bytes planned: 0",
            "Cached digests reused during refresh: 4",
            "Destination payload bytes read for duplicate hashing: 0",
        ],
        "run 2 stdout",
    );
    assert_all(
        &std::fs::read_to_string(&log2).unwrap(),
        &RUN2_SKIPS,
        "run 2 log",
    );
    let after2 = snapshot(&events).unwrap();
    assert_eq!(
        after2.keys().filter(|k| !k.starts_with(".pixmov")).count(),
        4
    );
    assert_eq!(after2, after, "rerun must not change destination contents");

    // 3. Dry run over a fresh fixture: plans only, writes nothing.
    let (_root2, card2, events2, tmp2) = fresh_worked_fixture();
    let before = snapshot(&events2).unwrap();
    let logd = tmp2.join("dry.log");
    let out = run(&[
        card2.to_str().unwrap(),
        events2.to_str().unwrap(),
        "--dry-run",
        "--verbose",
        "--missing-date",
        "skip",
        "--log-file",
        logd.to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "dry run stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_all(
        &stdout,
        &[
            "Status: completed",
            "Scanned: 7  Transferred: 0  Would transfer: 3",
            "Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0",
            "Bytes transferred: 0  Bytes planned: 17000",
        ],
        "dry run stdout",
    );
    assert_ordered(&stdout, &DRY_ITEMS, "dry run stdout");
    assert_eq!(
        snapshot(&events2).unwrap(),
        before,
        "dry run must not write to the destination"
    );
    assert!(
        !workdir_has_state(&events2),
        "dry run must not create .pixmov state"
    );
    assert!(
        !events2.join("2012").exists(),
        "dry run must not create target folders"
    );
    let logd_text = std::fs::read_to_string(&logd).unwrap();
    assert_all(
        &logd_text,
        &["Pixmov report\ndry-run\n", "Log level: info"],
        "dry run log",
    );
}
