//! Integration tests for burst and similar detection through the compiled
//! `pixmov` binary: an inferred burst skips the lesser shot and keeps the
//! best, explicit burst ids group shots across time and visual differences,
//! and the mtime fallback still classifies similar captures.

use std::fs::{File, FileTimes};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

/// Run the pixmov binary with the given arguments.
fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args(args)
        .output()
        .unwrap()
}

/// Borrow a path's string form for argument lists.
fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Path of a file inside the repository's burst probe fixture tree.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("probe/burst")
        .join(name)
}

/// Copy the fixture `name` onto the simulated camera card under its own name.
fn copy(name: &str, card: &Path) {
    std::fs::copy(fixture(name), card.join(name)).unwrap();
}

/// Count media files under `dir`, recursively, excluding the `.pixmov`
/// state directory.
fn media_count(dir: &Path) -> usize {
    let mut stack = vec![dir.to_path_buf()];
    let mut count = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap() == ".pixmov" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn inferred_burst_skips_similar_and_keeps_best() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    for name in [
        "similar_a.jpg",
        "similar_b.jpg",
        "dissimilar.jpg",
        "far_time.jpg",
    ] {
        copy(name, &card);
    }
    let events = root.join("Events");
    let log = root.join("run.log");
    let out = run(&[s(&card), s(&events), "--log-file", s(&log)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "COPY dissimilar.jpg -> 2014/03_Mar/2014-03-04/2014-03-04 05.06.07__2.jpg [exif-original]",
        "COPY far_time.jpg -> 2014/03_Mar/2014-03-04/2014-03-04 05.06.30.jpg [exif-original]",
        "COPY similar_a.jpg -> 2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg [exif-original]",
        "SKIP similar_b.jpg [burst] -> 2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg",
        "Scanned: 4  Transferred: 3  Would transfer: 0",
        "Bursts: 1",
        "Similar: 0",
        "Failed: 0  Run errors: 0",
    ] {
        assert!(
            stdout.contains(needle),
            "stdout missing {needle:?}:\n{stdout}"
        );
    }
    let bytes: u64 = ["similar_a.jpg", "dissimilar.jpg", "far_time.jpg"]
        .iter()
        .map(|name| std::fs::metadata(fixture(name)).unwrap().len())
        .sum();
    assert!(
        stdout.contains(&format!("Bytes transferred: {bytes}  Bytes planned: 0")),
        "stdout missing byte summary:\n{stdout}"
    );
    assert_eq!(media_count(&events), 3);
    assert_eq!(
        std::fs::read(events.join("2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg")).unwrap(),
        std::fs::read(fixture("similar_a.jpg")).unwrap()
    );
    assert_eq!(
        std::fs::read(events.join("2014/03_Mar/2014-03-04/2014-03-04 05.06.07__2.jpg")).unwrap(),
        std::fs::read(fixture("dissimilar.jpg")).unwrap()
    );
    assert_eq!(
        std::fs::read(events.join("2014/03_Mar/2014-03-04/2014-03-04 05.06.30.jpg")).unwrap(),
        std::fs::read(fixture("far_time.jpg")).unwrap()
    );
    let log_text = std::fs::read_to_string(&log).unwrap();
    assert!(log_text.contains("SKIP similar_b.jpg [burst]"));
}

#[test]
fn explicit_burst_id_groups_across_time_and_visual() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    copy("explicit_a.jpg", &card);
    copy("explicit_b.jpg", &card);
    let events = root.join("Events");
    let out = run(&[s(&card), s(&events)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "SKIP explicit_a.jpg [burst] -> 2010/02_Feb/2010-02-02/2010-02-02 02.02.02.jpg",
        "COPY explicit_b.jpg -> 2010/02_Feb/2010-02-02/2010-02-02 02.02.02.jpg [exif-original]",
        "Scanned: 2  Transferred: 1  Would transfer: 0",
        "Bursts: 1",
    ] {
        assert!(
            stdout.contains(needle),
            "stdout missing {needle:?}:\n{stdout}"
        );
    }
    assert_eq!(media_count(&events), 1);
    assert_eq!(
        std::fs::read(events.join("2010/02_Feb/2010-02-02/2010-02-02 02.02.02.jpg")).unwrap(),
        std::fs::read(fixture("explicit_b.jpg")).unwrap()
    );
}

#[test]
fn mtime_fallback_similar_classification() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_400_000_000);
    for name in ["missing_a.jpg", "missing_b.jpg"] {
        copy(name, &card);
        File::options()
            .write(true)
            .open(card.join(name))
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
    }
    let events = root.join("Events");
    let log = root.join("run.log");
    let out = run(&[
        s(&card),
        s(&events),
        "--missing-date",
        "mtime-utc",
        "--log-file",
        s(&log),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "COPY missing_a.jpg -> 2014/05_May/2014-05-13/2014-05-13 16.53.20.jpg [mtime-utc]",
        "SKIP missing_b.jpg [similar] -> 2014/05_May/2014-05-13/2014-05-13 16.53.20.jpg",
        "Scanned: 2  Transferred: 1  Would transfer: 0",
        "Bursts: 0",
        "Similar: 1",
    ] {
        assert!(
            stdout.contains(needle),
            "stdout missing {needle:?}:\n{stdout}"
        );
    }
    assert_eq!(media_count(&events), 1);
}
