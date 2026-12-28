//! Integration test for the worked-import failure variant: an unreadable source
//! image yields a partial-error run (exit code 1) with a clean destination,
//! and a retry after restoring read access completes the run.

mod common;

use common::{assert_all, fresh_worked_fixture, media_count, run, snapshot};
use std::os::unix::fs::PermissionsExt;

/// Default-template target folder for the fixture capture date.
const TARGET_DIR: &str = "2012/09_Sep/2012-09-09";

#[test]
fn failure_variant_and_retry() {
    let (_root, card, events, tmp) = fresh_worked_fixture();
    let dest_before = snapshot(&events).unwrap();
    let broken = card.join("b/IMG_0002.jpg");

    // 1. Unreadable source image: the run ends partial-error with exit code 1.
    std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o000)).unwrap();
    let logf = tmp.join("fail.log");
    let out = run(&[
        card.to_str().unwrap(),
        events.to_str().unwrap(),
        "--verbose",
        "--missing-date",
        "skip",
        "--log-file",
        logf.to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_all(
        &stdout,
        &[
            "Status: partial-error",
            "Scanned: 7  Transferred: 2  Would transfer: 0",
            "Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0",
            "Failed: 1  Run errors: 0",
            "Bytes transferred: 13000  Bytes planned: 0",
        ],
        "run 1 stdout",
    );
    assert!(
        stderr.contains("ERROR b/IMG_0002.jpg ["),
        "run 1 stderr missing error item: {stderr}"
    );
    assert_all(
        &std::fs::read_to_string(&logf).unwrap(),
        &[
            "ERROR b/IMG_0002.jpg [",
            "Status: partial-error",
            "Failed: 1  Run errors: 0",
            "Bytes transferred: 13000",
        ],
        "run 1 log",
    );
    // The destination carries exactly the two transferred files plus the
    // pre-existing archive; no partial copy and no leftover staging files.
    let after = snapshot(&events).unwrap();
    assert_eq!(
        after.keys().filter(|k| !k.starts_with(".pixmov")).count(),
        3
    );
    assert_eq!(
        after[&format!("{TARGET_DIR}/2012-09-09 07.36.11.jpg")],
        std::fs::read(card.join("a/IMG_0001.JPG")).unwrap()
    );
    assert_eq!(
        after[&format!("{TARGET_DIR}/2012-09-09 07.36.11.mov")],
        std::fs::read(card.join("b/clip.MOV")).unwrap()
    );
    assert_eq!(after["misc/archived.mp4"], dest_before["misc/archived.mp4"]);
    assert!(
        after
            .iter()
            .filter(|(k, _)| !k.starts_with(".pixmov"))
            .all(|(_, b)| b.len() != 4000),
        "no 4000-byte partial copy allowed"
    );
    assert!(
        after.keys().all(|k| !k.contains(".pixmov-stage")),
        "staging files must be cleaned up: {:?}",
        after.keys().collect::<Vec<_>>()
    );

    // 2. Restore read access and retry: the run completes with the missing file.
    std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o644)).unwrap();
    let logr = tmp.join("retry.log");
    let out = run(&[
        card.to_str().unwrap(),
        events.to_str().unwrap(),
        "--verbose",
        "--missing-date",
        "skip",
        "--log-file",
        logr.to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "retry stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_all(
        &stdout,
        &[
            "Status: completed",
            "Scanned: 7  Transferred: 1  Would transfer: 0",
            "Duplicates: 4  Unsupported: 1  Missing date: 1  Special: 0",
            "Failed: 0  Run errors: 0",
            "Bytes transferred: 4000  Bytes planned: 0",
        ],
        "retry stdout",
    );
    let retried = events.join(TARGET_DIR).join("2012-09-09 07.36.11__2.jpg");
    assert_eq!(
        std::fs::read(&retried).unwrap(),
        std::fs::read(&broken).unwrap(),
        "retried copy must match the source"
    );
    assert_eq!(media_count(&events).unwrap(), 4);
    assert_eq!(
        snapshot(&events).unwrap()["misc/archived.mp4"],
        dest_before["misc/archived.mp4"]
    );
}
