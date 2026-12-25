//! Integration tests for `--clean-source-duplicates` through the compiled
//! `pixmov` binary: a same-run duplicate pair transfers the first copy and
//! removes the duplicate source, a rerun in move mode removes the duplicate
//! source instead of moving it, and a dry run plans the duplicate removal
//! while keeping every source.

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

/// Copy the fixture `fixture_name` onto the simulated camera card under the
/// name `name`.
fn copy_as(fixture_name: &str, card: &Path, name: &str) {
    std::fs::copy(fixture(fixture_name), card.join(name)).unwrap();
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

/// The `item` event whose source path ends with `source_suffix`.
fn item_for<'a>(
    events: &'a [serde_json::Value],
    source_suffix: &str,
) -> Option<&'a serde_json::Value> {
    events.iter().find(|e| {
        e["type"] == serde_json::json!("item")
            && e["source"].as_str().unwrap().ends_with(source_suffix)
    })
}

/// Assert that a run exited 0 with empty stderr.
fn assert_success(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
}

#[test]
fn same_run_copies_first_and_removes_duplicate_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    // Two identical copies of the same fixture: the first transfers, the
    // second is a verified duplicate of the destination copy just written.
    copy_as("similar_a.jpg", &card, "dup1.jpg");
    copy_as("similar_a.jpg", &card, "dup2.jpg");
    let dest = root.join("Events");
    let out = run(&[
        s(&card),
        s(&dest),
        "--clean-source-duplicates",
        "--output",
        "json",
    ]);
    assert_success(&out);
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    let dup1 = item_for(&events, "dup1.jpg").expect("dup1 item");
    assert_eq!(dup1["status"], serde_json::json!("copy"));
    assert!(dup1["target"]
        .as_str()
        .unwrap()
        .ends_with("2014-03-04 05.06.07.jpg"));
    let dup2 = item_for(&events, "dup2.jpg").expect("dup2 item");
    assert_eq!(dup2["status"], serde_json::json!("duplicate_removed"));
    assert_eq!(dup2["existing"], dup1["target"]);
    let summary = event(&events, "summary").expect("summary event");
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(1));
    assert_eq!(summary["counters"]["duplicates"], serde_json::json!(1));
    assert_eq!(
        summary["counters"]["duplicates_removed"],
        serde_json::json!(1)
    );
    assert_eq!(
        summary["counters"]["would_remove_duplicate"],
        serde_json::json!(0)
    );
    assert!(
        card.join("dup1.jpg").exists(),
        "the transferred source stays on the card"
    );
    assert!(
        !card.join("dup2.jpg").exists(),
        "the duplicate source should be removed"
    );
    assert_eq!(media_count(&dest), 1);
}

#[test]
fn rerun_move_removes_duplicate_source_instead_of_moving() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    copy_as("similar_a.jpg", &card, "similar_a.jpg");
    let dest = root.join("Events");
    // First run: plain copy; the source stays on the card.
    let first = run(&[s(&card), s(&dest), "--output", "json"]);
    assert_success(&first);
    assert!(
        card.join("similar_a.jpg").exists(),
        "copy mode must keep the source"
    );
    // Second run: move mode with cleanup; the source now matches the
    // destination copy, so it is removed instead of moved.
    let out = run(&[
        s(&card),
        s(&dest),
        "--mode",
        "move",
        "--clean-source-duplicates",
        "--output",
        "json",
    ]);
    assert_success(&out);
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    let item = event(&events, "item").expect("item event");
    assert!(item["source"].as_str().unwrap().ends_with("similar_a.jpg"));
    assert_eq!(item["status"], serde_json::json!("duplicate_removed"));
    assert!(item["existing"]
        .as_str()
        .unwrap()
        .ends_with("2014-03-04 05.06.07.jpg"));
    let summary = event(&events, "summary").expect("summary event");
    assert_eq!(summary["counters"]["moved"], serde_json::json!(0));
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(0));
    assert_eq!(summary["counters"]["duplicates"], serde_json::json!(1));
    assert_eq!(
        summary["counters"]["duplicates_removed"],
        serde_json::json!(1)
    );
    assert!(
        !card.join("similar_a.jpg").exists(),
        "the duplicate source should be removed"
    );
    assert_eq!(media_count(&dest), 1);
}

#[test]
fn dry_run_plans_duplicate_removal_and_keeps_sources() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    copy_as("similar_a.jpg", &card, "dup1.jpg");
    copy_as("similar_a.jpg", &card, "dup2.jpg");
    let dest = root.join("Events");
    let out = run(&[
        s(&card),
        s(&dest),
        "--clean-source-duplicates",
        "--dry-run",
        "--output",
        "json",
    ]);
    assert_success(&out);
    let events = json_lines(&String::from_utf8_lossy(&out.stdout));
    let dup1 = item_for(&events, "dup1.jpg").expect("dup1 item");
    assert_eq!(dup1["status"], serde_json::json!("plan"));
    assert!(dup1["target"]
        .as_str()
        .unwrap()
        .ends_with("2014-03-04 05.06.07.jpg"));
    let dup2 = item_for(&events, "dup2.jpg").expect("dup2 item");
    assert_eq!(dup2["status"], serde_json::json!("would_remove_duplicate"));
    assert_eq!(dup2["existing"], dup1["target"]);
    let summary = event(&events, "summary").expect("summary event");
    assert_eq!(summary["counters"]["would_transfer"], serde_json::json!(1));
    assert_eq!(summary["counters"]["duplicates"], serde_json::json!(1));
    assert_eq!(
        summary["counters"]["would_remove_duplicate"],
        serde_json::json!(1)
    );
    assert_eq!(
        summary["counters"]["duplicates_removed"],
        serde_json::json!(0)
    );
    assert!(
        card.join("dup1.jpg").exists(),
        "dry run must never remove the source"
    );
    assert!(
        card.join("dup2.jpg").exists(),
        "dry run must never remove the source"
    );
    if dest.exists() {
        assert_eq!(media_count(&dest), 0, "dry run must not write media");
    }
}
