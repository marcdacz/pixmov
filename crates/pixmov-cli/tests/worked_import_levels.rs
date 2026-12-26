//! Integration test for worked-import log-level filtering: dry runs and failure
//! runs driven through the compiled `pixmov` binary, checking how --log-level
//! and a config file filter the itemized log, and that an invalid level fails
//! before any writes.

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

/// Count item lines in a log: lines starting with PLAN, COPY, SKIP, ERROR.
fn item_line_count(log: &str) -> usize {
    log.lines()
        .filter(|l| {
            l.starts_with("PLAN ")
                || l.starts_with("COPY ")
                || l.starts_with("SKIP ")
                || l.starts_with("ERROR ")
        })
        .count()
}

/// Assert every needle occurs in `text`.
fn assert_all(text: &str, needles: &[&str], what: &str) {
    for needle in needles {
        assert!(text.contains(needle), "{what} missing {needle:?}");
    }
}

#[test]
fn success_dry_run_all_levels_and_config_override() {
    let (_root, card, events, tmp) = fresh_fixture();
    let (card_str, events_str) = (card.to_str().unwrap(), events.to_str().unwrap());
    // Dry runs write nothing, so one fixture serves every level.
    for (level, expected) in [("info", 7), ("skipped", 4), ("issues", 4), ("error", 0)] {
        let log = tmp.join(format!("{level}.log"));
        let out = run(&[
            card_str,
            events_str,
            "--dry-run",
            "--quiet",
            "--missing-date",
            "skip",
            "--log-file",
            log.to_str().unwrap(),
            "--log-level",
            level,
        ]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "level {level} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_all(
            &stdout,
            &[
                "Status: completed",
                "Scanned: 7  Transferred: 0  Would transfer: 3",
                "Bytes planned: 17000",
            ],
            "dry run {level} stdout",
        );
        assert!(
            !stdout.contains("PLAN "),
            "non-verbose stdout must not carry item lines: {stdout}"
        );
        assert!(
            out.stderr.is_empty(),
            "unexpected stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = std::fs::read_to_string(&log).unwrap();
        assert_all(
            &text,
            &[
                "Pixmov report\ndry-run\n",
                &format!("Log level: {level}"),
                "Scanned: 7  Transferred: 0  Would transfer: 3",
                "Bytes planned: 17000",
                "Index diagnostics",
                "End:",
            ],
            "dry run {level} log",
        );
        assert_eq!(item_line_count(&text), expected, "level {level}");
    }
    // A config file sets log_level = "skipped"; the CLI overrides it back.
    let conf = tmp.join("pixmov.conf");
    std::fs::write(&conf, "log_level = \"skipped\"\n").unwrap();
    let conf_str = conf.to_str().unwrap();
    let out = run(&[
        card_str,
        events_str,
        "--config",
        conf_str,
        "--dry-run",
        "--quiet",
        "--missing-date",
        "skip",
        "--log-file",
        tmp.join("conf.log").to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "config stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        item_line_count(&std::fs::read_to_string(tmp.join("conf.log")).unwrap()),
        4
    );
    let out = run(&[
        card_str,
        events_str,
        "--config",
        conf_str,
        "--dry-run",
        "--quiet",
        "--missing-date",
        "skip",
        "--log-level",
        "info",
        "--log-file",
        tmp.join("conf2.log").to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "override stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        item_line_count(&std::fs::read_to_string(tmp.join("conf2.log")).unwrap()),
        7
    );
}

#[test]
fn failure_all_levels() {
    // An unreadable source image makes the real run partial-error; each level
    // gets a fresh fixture because the run writes to the destination.
    for (level, expected) in [("info", 7), ("skipped", 4), ("issues", 5), ("error", 1)] {
        let (_root, card, events, tmp) = fresh_fixture();
        let broken = card.join("b/IMG_0002.jpg");
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o000)).unwrap();
        let log = tmp.join(format!("fail-{level}.log"));
        let out = run(&[
            card.to_str().unwrap(),
            events.to_str().unwrap(),
            "--missing-date",
            "skip",
            "--log-file",
            log.to_str().unwrap(),
            "--log-level",
            level,
        ]);
        assert_eq!(
            out.status.code(),
            Some(1),
            "level {level} stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_all(
            &stdout,
            &[
                "Status: partial-error",
                "Failed: 1",
                "Run errors: 0",
                "Bytes transferred: 13000",
            ],
            "fail {level} stdout",
        );
        let text = std::fs::read_to_string(&log).unwrap();
        assert_all(
            &text,
            &[
                "Status: partial-error",
                "Failed: 1  Run errors: 0",
                "Bytes transferred: 13000  Bytes planned: 0",
            ],
            "fail {level} log",
        );
        assert_eq!(item_line_count(&text), expected, "level {level}");
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn invalid_log_level_fails_before_writes() {
    let (_root, card, events, tmp) = fresh_fixture();
    let xlog = tmp.join("x.log");
    let out = run(&[
        card.to_str().unwrap(),
        events.to_str().unwrap(),
        "--log-level",
        "loud",
        "--log-file",
        xlog.to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Invalid log level"),
        "stderr missing message: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "stdout must be empty: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        !events.join("2012").exists(),
        "invalid level must not create target folders"
    );
    assert!(!xlog.exists(), "invalid level must not create the log file");
}
