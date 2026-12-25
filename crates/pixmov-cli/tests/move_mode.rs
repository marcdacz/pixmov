//! Integration tests for move mode through the compiled `pixmov` binary: a
//! real move removes only the moved source after a verified destination copy,
//! a dry run plans the move and keeps every source, the NDJSON stream carries
//! the move start/item/summary contract, a config file can select move mode,
//! an invalid mode fails before touching the destination, and a failed source
//! deletion exits partial-error while keeping the verified copy.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

/// The first event whose `type` field equals `ty`.
fn event<'a>(events: &'a [serde_json::Value], ty: &str) -> Option<&'a serde_json::Value> {
    events.iter().find(|e| e["type"].as_str() == Some(ty))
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
    assert_eq!(media_count(&dest), 1);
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
    if dest.exists() {
        assert_eq!(media_count(&dest), 0, "dry run must not write media");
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
    let start = event(&events, "start").expect("start event");
    assert_eq!(start["operation"], serde_json::json!("move"));
    assert_eq!(start["mode"], serde_json::json!("real"));
    let item = event(&events, "item").expect("item event");
    assert!(item["source"].as_str().unwrap().ends_with("similar_a.jpg"));
    assert_eq!(item["status"], serde_json::json!("move"));
    assert!(item["target"]
        .as_str()
        .unwrap()
        .ends_with("2014-03-04 05.06.07.jpg"));
    assert_eq!(item["provenance"], serde_json::json!("exif-original"));
    let summary = event(&events, "summary").expect("summary event");
    assert_eq!(summary["operation"], serde_json::json!("move"));
    assert_eq!(summary["counters"]["moved"], serde_json::json!(1));
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(0));
    assert_eq!(summary["counters"]["would_move"], serde_json::json!(0));
    assert_eq!(summary["exit_code"], serde_json::json!(0));
    assert!(
        !card.join("similar_a.jpg").exists(),
        "moved source should be removed"
    );
    assert_eq!(media_count(&dest), 1);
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
    let item = event(&events, "item").expect("item event");
    assert_eq!(item["status"], serde_json::json!("would_move"));
    let summary = event(&events, "summary").expect("summary event");
    assert_eq!(summary["operation"], serde_json::json!("move"));
    assert_eq!(summary["counters"]["would_move"], serde_json::json!(1));
    assert_eq!(summary["counters"]["moved"], serde_json::json!(0));
    assert!(
        card.join("similar_a.jpg").exists(),
        "dry run must never remove the source"
    );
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
    assert!(
        stdout.contains("MOVE similar_a.jpg ->"),
        "stdout missing MOVE item:\n{stdout}"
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
    assert!(
        card.join("similar_a.jpg").exists(),
        "source must survive a failed deletion"
    );
    assert_eq!(media_count(&dest), 1, "verified destination copy kept");
}
