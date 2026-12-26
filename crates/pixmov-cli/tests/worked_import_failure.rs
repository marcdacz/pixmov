//! Integration test for the worked-import failure variant: an unreadable source
//! image yields a partial-error run (exit code 1) with a clean destination,
//! and a retry after restoring read access completes the run.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Path of a file or directory inside the repository's worked-import fixture tree.
fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

/// Recursively copy `src` into `dst`, creating directories as needed.
fn copy_tree(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        // Skip macOS Finder metadata: it is not fixture content and would
        // otherwise appear as an extra unsupported entry.
        if entry.file_name() == ".DS_Store" {
            continue;
        }
        let target = dst.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Copy the worked-import card and Events fixtures into a fresh tempdir; returns
/// (TempDir, card, events, tempdir root). Keep the TempDir alive.
fn fresh_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let card = root.join("card");
    let events = root.join("Events");
    copy_tree(&fixture("worked_import/card"), &card);
    copy_tree(&fixture("worked_import/Events"), &events);
    (temp, card, events, root)
}

/// Run the pixmov binary with the given arguments.
fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args(args)
        .output()
        .unwrap()
}

/// Snapshot `dir` as relative file paths mapped to their bytes; empty when
/// the directory does not exist.
fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries {
            let entry = entry.unwrap();
            let rel = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() {
                for (key, bytes) in snapshot(&entry.path()) {
                    map.insert(format!("{rel}/{key}"), bytes);
                }
            } else {
                map.insert(rel, std::fs::read(entry.path()).unwrap());
            }
        }
    }
    map
}

/// Number of media files under `dir`, excluding the reserved `.pixmov` state.
fn count_media_files(dir: &Path) -> usize {
    snapshot(dir)
        .keys()
        .filter(|k| !k.starts_with(".pixmov"))
        .count()
}

/// Assert every needle occurs in `text`.
fn assert_all(text: &str, needles: &[&str], what: &str) {
    for needle in needles {
        assert!(text.contains(needle), "{what} missing {needle:?}");
    }
}

/// Default-template target folder for the fixture capture date.
const TARGET_DIR: &str = "2012/09_Sep/2012-09-09";

#[test]
fn failure_variant_and_retry() {
    let (_root, card, events, tmp) = fresh_fixture();
    let dest_before = snapshot(&events);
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
    let after = snapshot(&events);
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
    assert_eq!(count_media_files(&events), 4);
    assert_eq!(
        snapshot(&events)["misc/archived.mp4"],
        dest_before["misc/archived.mp4"]
    );
}
