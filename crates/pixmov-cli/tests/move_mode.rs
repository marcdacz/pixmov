//! Integration tests for move mode through the compiled `pixmov` binary: a
//! real move removes only the moved source after a verified destination copy,
//! a dry run plans the move and keeps every source, the NDJSON stream carries
//! the move start/item/summary contract, a config file can select move mode,
//! an invalid mode fails before touching the destination, and a failed source
//! deletion exits partial-error while keeping the verified copy.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use common::{burst_fixture, find_event, json_lines, media_snapshot, run, s};

/// Exact destination target path for the `similar_a.jpg`/`similar_b.jpg`
/// burst fixture pair under the provider capture date.
const TARGET: &str = "2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg";

/// Raw bytes of the checked-in fixture `name`.
fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(burst_fixture(name)).unwrap()
}

/// Copy the fixture `name` onto the simulated camera card under its own name.
fn copy(name: &str, card: &Path) {
    std::fs::copy(burst_fixture(name), card.join(name)).unwrap();
}

/// Effective-uid probe for permission-based tests: `Some(true)` when running
/// as root, `Some(false)` for an unprivileged user, and `None` when the uid
/// cannot be determined in this environment.
#[cfg(unix)]
fn root_uid_status() -> Option<bool> {
    match Command::new("id").arg("-u").output() {
        Ok(output) if output.status.success() => {
            Some(String::from_utf8_lossy(&output.stdout).trim() == "0")
        }
        _ => None,
    }
}

#[test]
fn move_mode_moves_kept_burst_frame_and_leaves_skipped_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    copy("similar_a.jpg", &card);
    copy("similar_b.jpg", &card);
    let dest = root.join("Events");
    let out = run(&[s(&card), s(&dest), "--mode", "move", "--output", "plain"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "MOVE similar_a.jpg -> 2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg [exif-original]",
        "SKIP similar_b.jpg [burst] -> 2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg",
        "Moved: 1  Would move: 0",
    ] {
        assert!(
            stdout.contains(needle),
            "stdout missing {needle:?}:\n{stdout}"
        );
    }
    assert!(
        !card.join("similar_a.jpg").exists(),
        "moved source should be removed"
    );
    assert!(
        card.join("similar_b.jpg").exists(),
        "burst-skipped source should stay on the card"
    );
    assert_eq!(
        media_snapshot(&dest).unwrap(),
        BTreeMap::from([(TARGET.to_string(), fixture_bytes("similar_a.jpg"))]),
        "destination must hold exactly the moved frame bytes"
    );
    assert_eq!(
        media_snapshot(&card).unwrap(),
        BTreeMap::from([("similar_b.jpg".to_string(), fixture_bytes("similar_b.jpg"))]),
        "card must hold exactly the burst-skipped source bytes"
    );
}

#[test]
fn move_mode_dry_run_reports_plan_move_and_keeps_sources() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    copy("similar_a.jpg", &card);
    let dest = root.join("Events");
    let out = run(&[
        s(&card),
        s(&dest),
        "--mode",
        "move",
        "--dry-run",
        "--output",
        "plain",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "PLAN MOVE similar_a.jpg -> 2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg [exif-original]",
        "Scanned: 1  Transferred: 0  Would transfer: 0",
        "Moved: 0  Would move: 1",
    ] {
        assert!(
            stdout.contains(needle),
            "stdout missing {needle:?}:\n{stdout}"
        );
    }
    assert!(
        card.join("similar_a.jpg").exists(),
        "dry run must never remove the source"
    );
    assert_eq!(
        std::fs::read(card.join("similar_a.jpg")).unwrap(),
        fixture_bytes("similar_a.jpg"),
        "dry run must not modify the source"
    );
    if dest.exists() {
        assert!(
            media_snapshot(&dest).unwrap().is_empty(),
            "dry run must not write media"
        );
    }
}

#[test]
fn move_mode_json_start_item_summary_contract() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    copy("similar_a.jpg", &card);
    let dest = root.join("Events");
    let out = run(&[s(&card), s(&dest), "--mode", "move", "--output", "json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    let start = find_event(&events, "start").expect("start event");
    assert_eq!(start["operation"], serde_json::json!("move"));
    assert_eq!(start["mode"], serde_json::json!("real"));
    let item = find_event(&events, "item").expect("item event");
    assert!(item["source"].as_str().unwrap().ends_with("similar_a.jpg"));
    assert_eq!(item["status"], serde_json::json!("move"));
    assert_eq!(item["target"], serde_json::json!(TARGET));
    assert_eq!(item["provenance"], serde_json::json!("exif-original"));
    let summary = find_event(&events, "summary").expect("summary event");
    assert_eq!(summary["operation"], serde_json::json!("move"));
    assert_eq!(summary["counters"]["moved"], serde_json::json!(1));
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(0));
    assert_eq!(summary["counters"]["would_move"], serde_json::json!(0));
    assert_eq!(summary["exit_code"], serde_json::json!(0));
    assert!(
        !card.join("similar_a.jpg").exists(),
        "moved source should be removed"
    );
    assert_eq!(
        media_snapshot(&dest).unwrap(),
        BTreeMap::from([(TARGET.to_string(), fixture_bytes("similar_a.jpg"))]),
        "destination must hold exactly the moved frame bytes"
    );
}

#[test]
fn move_mode_config_file_and_invalid_mode() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    copy("similar_a.jpg", &card);
    let dest = root.join("Events");
    let config = root.join("pixmov.conf");
    std::fs::write(&config, "mode = \"move\"\n").unwrap();
    let out = run(&[
        s(&card),
        s(&dest),
        "--dry-run",
        "--output",
        "json",
        "--config",
        s(&config),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    let item = find_event(&events, "item").expect("item event");
    assert_eq!(item["status"], serde_json::json!("would_move"));
    let summary = find_event(&events, "summary").expect("summary event");
    assert_eq!(summary["operation"], serde_json::json!("move"));
    assert_eq!(summary["counters"]["would_move"], serde_json::json!(1));
    assert_eq!(summary["counters"]["moved"], serde_json::json!(0));
    assert!(
        card.join("similar_a.jpg").exists(),
        "dry run must never remove the source"
    );
    assert_eq!(
        std::fs::read(card.join("similar_a.jpg")).unwrap(),
        fixture_bytes("similar_a.jpg"),
        "config-file dry run must not modify the source"
    );
    if dest.exists() {
        assert!(
            media_snapshot(&dest).unwrap().is_empty(),
            "config-file dry run must not write media"
        );
    }
    // An invalid mode fails during argument resolution: nothing is scanned,
    // no output is produced, and the destination is never created.
    let bad = run(&[s(&card), s(&dest), "--mode", "rename"]);
    assert_eq!(bad.status.code(), Some(2));
    let bad_err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        bad_err.contains("error [INVALID_MODE]"),
        "stderr missing INVALID_MODE:\n{bad_err}"
    );
    assert!(bad.stdout.is_empty(), "invalid mode must print nothing");
    assert!(
        !dest.exists(),
        "invalid mode must not create the destination"
    );
}

#[cfg(unix)]
#[test]
fn move_delete_failure_exits_partial_and_keeps_source() {
    use std::os::unix::fs::PermissionsExt;
    // A read-only card directory only blocks source removal for an
    // unprivileged user; root bypasses directory write permissions.
    match root_uid_status() {
        Some(true) => {
            eprintln!("SKIP move_delete_failure_exits_partial_and_keeps_source: permission-based test requires an unprivileged user (uid != 0)");
            return;
        }
        None => {
            eprintln!("SKIP move_delete_failure_exits_partial_and_keeps_source: cannot determine effective uid; permission-based assertion unsupported in this environment");
            return;
        }
        Some(false) => {}
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    copy("similar_a.jpg", &card);
    let dest = root.join("Events");
    // A read-only card directory lets the copy succeed but blocks the source
    // removal that move mode performs after publication.
    std::fs::set_permissions(&card, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = run(&[s(&card), s(&dest), "--mode", "move", "--output", "plain"]);
    // Restore write access before any assertion so tempdir cleanup works.
    std::fs::set_permissions(&card, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let move_line = format!("MOVE similar_a.jpg -> {TARGET} [exif-original]");
    assert!(
        stdout.lines().any(|line| line == move_line),
        "stdout missing exact MOVE item:\n{stdout}"
    );
    assert!(
        stdout.contains("Status: partial-error"),
        "stdout missing partial-error status:\n{stdout}"
    );
    assert!(
        stdout.contains("Run errors: 1"),
        "stdout missing run-error counter:\n{stdout}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("RUN ERROR [SOURCE_DELETE_FAILED]"),
        "stderr missing SOURCE_DELETE_FAILED:\n{stderr}"
    );
    assert!(
        stderr.contains("verified destination copy kept at"),
        "stderr missing kept-copy note:\n{stderr}"
    );
    assert_eq!(
        media_snapshot(&card).unwrap(),
        BTreeMap::from([("similar_a.jpg".to_string(), fixture_bytes("similar_a.jpg"))]),
        "source must survive a failed deletion, byte-intact"
    );
    assert_eq!(
        media_snapshot(&dest).unwrap(),
        BTreeMap::from([(TARGET.to_string(), fixture_bytes("similar_a.jpg"))]),
        "verified destination copy kept, byte-intact"
    );
}
