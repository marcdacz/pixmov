//! Integration test for the worked-import scenario: a real run against the
//! worked-import fixtures, a rerun over the populated destination, and a dry run over
//! a fresh fixture, all driven through the compiled `pixmov` binary.

use std::collections::BTreeMap;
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

/// Whether the destination carries pixmov state (the reserved `.pixmov` dir).
fn workdir_has_state(dest: &Path) -> bool {
    dest.join(".pixmov").exists()
}

/// Assert every needle occurs in `text`.
fn assert_all(text: &str, needles: &[&str], what: &str) {
    for needle in needles {
        assert!(text.contains(needle), "{what} missing {needle:?}");
    }
}

/// Assert every needle occurs in `text` at a strictly increasing position.
fn assert_ordered(text: &str, needles: &[&str], what: &str) {
    let mut prev = None;
    for needle in needles {
        let pos = text
            .find(needle)
            .unwrap_or_else(|| panic!("{what} missing {needle:?}"));
        if let Some(p) = prev {
            assert!(pos > p, "{what}: {needle:?} out of order");
        }
        prev = Some(pos);
    }
}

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
    let (_root, card, events, tmp) = fresh_fixture();
    let source_before = snapshot(&card);
    let dest_before = snapshot(&events);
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
        snapshot(&events)["misc/archived.mp4"],
        dest_before["misc/archived.mp4"]
    );
    assert_eq!(
        snapshot(&card),
        source_before,
        "source tree must stay untouched"
    );
    assert!(
        events.join(".pixmov/index.sqlite3").exists(),
        "index missing after real run"
    );
    let after = snapshot(&events);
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
    let after2 = snapshot(&events);
    assert_eq!(
        after2.keys().filter(|k| !k.starts_with(".pixmov")).count(),
        4
    );
    assert_eq!(after2, after, "rerun must not change destination contents");

    // 3. Dry run over a fresh fixture: plans only, writes nothing.
    let (_root2, card2, events2, tmp2) = fresh_fixture();
    let before = snapshot(&events2);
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
        snapshot(&events2),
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
