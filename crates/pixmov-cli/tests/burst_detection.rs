//! Integration tests for burst and similar detection through the compiled
//! `pixmov` binary: an inferred burst skips the lesser shot and keeps the
//! best, explicit burst ids group shots across time and visual differences,
//! and the mtime fallback still classifies similar captures.

mod common;

use std::fs::{File, FileTimes};
use std::path::Path;
use std::time::{Duration, SystemTime};

use common::{burst_fixture, media_count, run, s};

/// Copy the fixture `name` onto the simulated camera card under its own name.
fn copy(name: &str, card: &Path) {
    std::fs::copy(burst_fixture(name), card.join(name)).unwrap();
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
        .map(|name| std::fs::metadata(burst_fixture(name)).unwrap().len())
        .sum();
    assert!(
        stdout.contains(&format!("Bytes transferred: {bytes}  Bytes planned: 0")),
        "stdout missing byte summary:\n{stdout}"
    );
    assert_eq!(media_count(&events).unwrap(), 3);
    assert_eq!(
        std::fs::read(events.join("2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg")).unwrap(),
        std::fs::read(burst_fixture("similar_a.jpg")).unwrap()
    );
    assert_eq!(
        std::fs::read(events.join("2014/03_Mar/2014-03-04/2014-03-04 05.06.07__2.jpg")).unwrap(),
        std::fs::read(burst_fixture("dissimilar.jpg")).unwrap()
    );
    assert_eq!(
        std::fs::read(events.join("2014/03_Mar/2014-03-04/2014-03-04 05.06.30.jpg")).unwrap(),
        std::fs::read(burst_fixture("far_time.jpg")).unwrap()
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
    assert_eq!(media_count(&events).unwrap(), 1);
    assert_eq!(
        std::fs::read(events.join("2010/02_Feb/2010-02-02/2010-02-02 02.02.02.jpg")).unwrap(),
        std::fs::read(burst_fixture("explicit_b.jpg")).unwrap()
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
    assert_eq!(media_count(&events).unwrap(), 1);
}
