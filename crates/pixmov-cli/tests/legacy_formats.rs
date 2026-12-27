//! Integration test for the legacy containers without embedded capture dates
//! (MPEG program streams, FLV, GIF and BMP) through the compiled `pixmov`
//! binary: with `--missing-date mtime-utc`, pinned modification times are
//! interpreted as UTC, so the dateless fixtures import under their
//! 2012-09-09 07:36:11 UTC targets with `mtime-utc` provenance, the copies
//! are byte-exact, and copy mode leaves every source untouched.
//!
//! Note: `video_mpeg.mpg` and `video_mpeg.mpeg` are byte-identical fixtures,
//! so within one run the destination-local content index copies the first one
//! scanned (`.mpeg`, ascending path order) and flags the second (`.mpg`) as a
//! duplicate. A second card holding only the `.mpg` fixture verifies its
//! mtime-utc target on a fresh destination.

use std::fs::{File, FileTimes};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

/// Path of a file inside the repository's format fixture tree.
fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/formats")
        .join(rel)
}

/// Run the pixmov binary with the given arguments.
fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args(args)
        .output()
        .unwrap()
}

/// The five legacy dateless fixtures copied onto the simulated camera card.
const LEGACY_FIXTURES: [&str; 5] = [
    "video_mpeg.mpg",
    "video_mpeg.mpeg",
    "video_flv.flv",
    "photo_gif.gif",
    "photo_bmp.bmp",
];

/// The distinct-content fixtures of the combined run and their mtime-utc
/// targets. The byte-identical `video_mpeg.mpg` twin is verified separately
/// on its own card (see the test body).
const UNIQUE_TARGETS: [(&str, &str); 4] = [
    (
        "photo_gif.gif",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.gif",
    ),
    (
        "photo_bmp.bmp",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.bmp",
    ),
    (
        "video_flv.flv",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.flv",
    ),
    (
        "video_mpeg.mpeg",
        "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mpeg",
    ),
];

/// Copy the fixture `name` onto `dir` and pin its modification time to
/// 2012-09-09 07:36:11 UTC so the fallback is deterministic.
fn copy_fixture_pinned(name: &str, dir: &Path) {
    std::fs::copy(fixture(name), dir.join(name)).unwrap();
    File::options()
        .write(true)
        .open(dir.join(name))
        .unwrap()
        .set_times(
            FileTimes::new()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_347_176_171)),
        )
        .unwrap();
}

/// Parse every non-empty stdout line of an NDJSON stream as JSON.
fn json_lines(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid JSON line {line:?}: {e}"))
        })
        .collect()
}

/// The events of an NDJSON stream whose `type` field equals `ty`.
fn events_of<'a>(events: &'a [serde_json::Value], ty: &str) -> Vec<&'a serde_json::Value> {
    events
        .iter()
        .filter(|e| e["type"].as_str() == Some(ty))
        .collect()
}

/// The single event of an NDJSON stream whose `type` field equals `ty`.
fn event<'a>(events: &'a [serde_json::Value], ty: &str) -> &'a serde_json::Value {
    let mut found = events_of(events, ty);
    assert_eq!(found.len(), 1, "expected exactly one {ty} event");
    found.remove(0)
}

#[test]
fn legacy_dateless_formats_use_mtime_utc_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    let dest = root.join("Events");
    std::fs::create_dir(&card).unwrap();
    for name in LEGACY_FIXTURES {
        copy_fixture_pinned(name, &card);
    }

    // 1. Run over the card: the mtime-utc policy resolves every dateless
    // fixture to the pinned 2012-09-09 07:36:11 UTC capture time.
    let out = run(&[
        card.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--keep-bursts",
        "--missing-date",
        "mtime-utc",
        "--output",
        "json",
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
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));

    // One item event per fixture. The four distinct contents are copies with
    // mtime-utc provenance; the byte-identical .mpg fixture is flagged as a
    // duplicate of the .mpeg copy scanned earlier in the same run.
    let items = events_of(&events, "item");
    assert_eq!(items.len(), LEGACY_FIXTURES.len());
    for (name, target) in UNIQUE_TARGETS {
        let item = items
            .iter()
            .find(|e| e["source"].as_str().unwrap().ends_with(name))
            .unwrap_or_else(|| panic!("missing item event for {name}"));
        assert_eq!(item["status"], serde_json::json!("copy"), "{name}");
        assert_eq!(item["target"], serde_json::json!(target), "{name}");
        assert_eq!(item["provenance"], serde_json::json!("mtime-utc"), "{name}");
    }
    let dup = items
        .iter()
        .find(|e| e["source"].as_str().unwrap().ends_with("video_mpeg.mpg"))
        .expect("missing item event for video_mpeg.mpg");
    assert_eq!(dup["status"], serde_json::json!("duplicate"));
    assert_eq!(
        dup["existing"],
        serde_json::json!("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mpeg")
    );

    // Every dateless fixture resolved via the fallback: nothing was skipped
    // for a missing date and nothing failed.
    let summary = event(&events, "summary");
    assert_eq!(summary["status"], serde_json::json!("completed"));
    assert_eq!(summary["exit_code"], serde_json::json!(0));
    assert_eq!(summary["counters"]["scanned"], serde_json::json!(5));
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(4));
    assert_eq!(summary["counters"]["duplicates"], serde_json::json!(1));
    assert_eq!(summary["counters"]["missing_date"], serde_json::json!(0));
    assert_eq!(summary["counters"]["failed"], serde_json::json!(0));

    // 2. Destination copies are byte-exact and every source is untouched.
    for (name, target) in UNIQUE_TARGETS {
        let copied = std::fs::read(dest.join(target))
            .unwrap_or_else(|e| panic!("missing target {target}: {e}"));
        assert_eq!(
            copied,
            std::fs::read(fixture(name)).unwrap(),
            "target {target} != fixture {name}"
        );
    }
    for name in LEGACY_FIXTURES {
        assert!(card.join(name).exists(), "source {name} removed");
        assert_eq!(
            std::fs::read(card.join(name)).unwrap(),
            std::fs::read(fixture(name)).unwrap(),
            "source {name} changed"
        );
    }

    // 3. The byte-identical .mpg fixture cannot copy alongside its .mpeg twin
    // in one run, so a card with only video_mpeg.mpg verifies its mtime-utc
    // target on a fresh destination.
    let card2 = root.join("card_mpg");
    std::fs::create_dir(&card2).unwrap();
    copy_fixture_pinned("video_mpeg.mpg", &card2);
    let dest2 = root.join("EventsMpg");
    let out = run(&[
        card2.to_str().unwrap(),
        dest2.to_str().unwrap(),
        "--keep-bursts",
        "--missing-date",
        "mtime-utc",
        "--output",
        "json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "run 2 stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    let item = event(&events, "item");
    assert_eq!(item["status"], serde_json::json!("copy"));
    assert_eq!(
        item["target"],
        serde_json::json!("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mpg")
    );
    assert_eq!(item["provenance"], serde_json::json!("mtime-utc"));
    let summary = event(&events, "summary");
    assert_eq!(summary["counters"]["scanned"], serde_json::json!(1));
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(1));
    assert_eq!(summary["counters"]["missing_date"], serde_json::json!(0));
    assert_eq!(summary["counters"]["failed"], serde_json::json!(0));
    assert_eq!(summary["exit_code"], serde_json::json!(0));
    let copied = std::fs::read(dest2.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mpg"))
        .unwrap_or_else(|e| panic!("missing .mpg target: {e}"));
    assert_eq!(
        copied,
        std::fs::read(fixture("video_mpeg.mpg")).unwrap(),
        "target != fixture video_mpeg.mpg"
    );
    assert_eq!(
        std::fs::read(card2.join("video_mpeg.mpg")).unwrap(),
        std::fs::read(fixture("video_mpeg.mpg")).unwrap(),
        "source video_mpeg.mpg changed"
    );
}
