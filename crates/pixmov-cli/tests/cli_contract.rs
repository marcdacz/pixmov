//! Contract tests for the compiled `pixmov` binary: help and version output
//! without exiftool on PATH, invalid-argument and invalid-root exits, the
//! empty-source plus log-file rules, and strict duplicate verification.

use std::collections::BTreeMap;
use std::fs;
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

#[test]
fn help_and_version_work_without_exiftool() {
    for flag in ["--help", "-h"] {
        let out = Command::new(env!("CARGO_BIN_EXE_pixmov"))
            .arg(flag)
            .env("PATH", "")
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{flag}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stderr.is_empty(),
            "{flag} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        for needle in [
            "--dry-run",
            "--verbose",
            "--log-file",
            "--log-level",
            "--verify-duplicates",
            "--rebuild-index",
            "--config",
            "--template",
            "--folder-format",
            "--file-format",
            "--missing-date",
            "pixmov.conf",
            "{YYYY}",
            "{MMM}",
            "{ext}",
            "EXIT STATUS",
            "pixmov ./camera-card",
        ] {
            assert!(stdout.contains(needle), "help output missing {needle:?}");
        }
    }
    for flag in ["--version", "-V"] {
        let out = Command::new(env!("CARGO_BIN_EXE_pixmov"))
            .arg(flag)
            .env("PATH", "")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{flag} failed");
        assert!(String::from_utf8_lossy(&out.stdout).contains("pixmov 0.1.0"));
    }
}

#[test]
fn invalid_arguments_and_roots_exit_2() {
    let temp = tempfile::tempdir().unwrap();
    let root: PathBuf = temp.path().to_path_buf();
    let src = root.join("card");
    std::fs::create_dir(&src).unwrap();
    let dest = root.join("Events");
    let file = root.join("file.txt");
    std::fs::write(&file, b"x").unwrap();

    let out = run(&["--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!out.stderr.is_empty());
    assert!(out.stdout.is_empty());

    assert_eq!(run(&[]).status.code(), Some(2));

    let out = run(&[s(&root.join("missing")), s(&dest)]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("error [INVALID_SOURCE]"));
    assert!(
        !dest.exists(),
        "destination must not be created on invalid source"
    );

    let out = run(&[s(&src), s(&src)]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("error [OVERLAPPING_ROOTS] Source and destination directories overlap.\nChoose a destination outside the source tree."));
    assert!(out.stdout.is_empty());

    let archive = src.join("archive");
    let out = run(&[s(&src), s(&archive)]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("OVERLAPPING_ROOTS"));
    assert!(!archive.exists());

    let outer = root.join("outer").join("inner");
    std::fs::create_dir_all(&outer).unwrap();
    let out = run(&[s(&outer), s(&root.join("outer"))]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("OVERLAPPING_ROOTS"));

    let out = run(&[s(&file), s(&dest)]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("SOURCE_NOT_DIRECTORY"));

    let out = run(&[s(&src), s(&file)]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("INVALID_DESTINATION"));
}

#[test]
fn empty_source_creates_destination_dirs_and_log_rules() {
    let temp = tempfile::tempdir().unwrap();
    let root: PathBuf = temp.path().to_path_buf();
    let src = root.join("card");
    std::fs::create_dir(&src).unwrap();
    let dest = root.join("a/b/Events");

    // Dry run over an empty source: success, no destination or parents.
    let out = run(&[s(&src), s(&dest), "--dry-run"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Status: completed"));
    assert!(stdout.contains("Scanned: 0  Transferred: 0  Would transfer: 0"));
    assert!(!dest.exists());
    assert!(!root.join("a").exists());

    // Real run creates the destination and the log's missing parent.
    let log = root.join("logs/run.log");
    let out = run(&[s(&src), s(&dest), "--log-file", s(&log)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dest.is_dir());
    assert!(log.exists());
    let log_text = std::fs::read_to_string(&log).unwrap();
    for needle in [
        "Pixmov report\nreal\n",
        "Log level: info",
        "Status: completed",
        "End:",
    ] {
        assert!(log_text.contains(needle), "log missing {needle:?}");
    }
    assert!(String::from_utf8_lossy(&out.stdout).contains("Status: completed"));

    // Dry run refuses a log whose parent directory does not exist.
    let drydest = root.join("drydest");
    let out = run(&[
        s(&src),
        s(&drydest),
        "--dry-run",
        "--log-file",
        s(&root.join("nolog/x.log")),
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("LOG_PARENT_MISSING"));
    assert!(!root.join("nolog").exists());
    assert!(!drydest.exists());

    // Dry run accepts an existing log parent and still writes no destination.
    let log2 = root.join("dry.log");
    let out = run(&[s(&src), s(&drydest), "--dry-run", "--log-file", s(&log2)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(log2.exists());
    assert!(std::fs::read_to_string(&log2)
        .unwrap()
        .contains("Pixmov report\ndry-run\n"));
    assert!(!drydest.exists());

    // An existing log file is refused and the destination is not created.
    let events2 = root.join("Events2");
    let out = run(&[s(&src), s(&events2), "--log-file", s(&log2)]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("LOG_EXISTS"));
    assert!(!events2.exists());

    // Logs inside the source, in reserved state paths, or claiming media
    // extensions inside the destination are all refused.
    let out = run(&[s(&src), s(&events2), "--log-file", s(&src.join("run.log"))]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("LOG_INSIDE_SOURCE"));

    let out = run(&[
        s(&src),
        s(&events2),
        "--log-file",
        s(&events2.join(".pixmov/x.log")),
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("LOG_RESERVED_PATH"));

    let out = run(&[
        s(&src),
        s(&events2),
        "--log-file",
        s(&events2.join("import.jpg")),
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("LOG_MEDIA_EXTENSION"));

    // A .jpg log outside the destination is allowed for a real run.
    let outjpg = root.join("out.jpg");
    let out = run(&[s(&src), s(&events2), "--log-file", s(&outjpg)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(events2.is_dir());
    assert!(outjpg.exists());
}

/// Snapshot destination media files as relative paths mapped to bytes,
/// excluding pixmov's private `.pixmov` state directory.
fn media_snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == ".pixmov") {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// Parse every non-empty NDJSON line from stdout.
fn json_events(stdout: &[u8]) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("bad JSON {line:?}: {e}")))
        .collect()
}

/// Assert one rerun reports the expected duplicate item, start and summary.
fn assert_duplicate_rerun(
    out: &Output,
    expected_source: &str,
    expected_existing: &str,
    expected_strict_bytes: u64,
) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(out.stderr.is_empty(), "stderr: {stderr}");
    let events = json_events(&out.stdout);
    let starts: Vec<_> = events.iter().filter(|e| e["type"] == "start").collect();
    let summaries: Vec<_> = events.iter().filter(|e| e["type"] == "summary").collect();
    let items: Vec<_> = events.iter().filter(|e| e["type"] == "item").collect();
    assert_eq!(starts.len(), 1, "events: {events:?}");
    assert_eq!(summaries.len(), 1, "events: {events:?}");
    assert_eq!(items.len(), 1, "events: {events:?}");
    assert_eq!(events.first().unwrap()["type"], "start");
    assert_eq!(events.last().unwrap()["type"], "summary");

    let item = items[0];
    assert_eq!(item["source"], serde_json::json!(expected_source));
    assert_eq!(item["status"], serde_json::json!("duplicate"));
    assert_eq!(item["existing"], serde_json::json!(expected_existing));

    let summary = summaries[0];
    assert_eq!(summary["status"], serde_json::json!("completed"));
    assert_eq!(summary["exit_code"], serde_json::json!(0));
    assert_eq!(summary["counters"]["scanned"], serde_json::json!(1));
    assert_eq!(summary["counters"]["transferred"], serde_json::json!(0));
    assert_eq!(summary["counters"]["duplicates"], serde_json::json!(1));
    assert_eq!(
        summary["diagnostics"]["strict_compare_bytes_read"],
        serde_json::json!(expected_strict_bytes)
    );
}

#[test]
fn verify_duplicates_strict_comparison_through_cli() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/formats/photo_exif.jpg");
    let fixture_bytes = fs::read(&fixture).unwrap();
    let fixture_size = fixture_bytes.len() as u64;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let src = root.join("card");
    fs::create_dir(&src).unwrap();
    let source = src.join("photo_exif.jpg");
    fs::write(&source, &fixture_bytes).unwrap();
    let dest = root.join("Events");

    let out = run(&[s(&src), s(&dest)]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(out.stderr.is_empty(), "stderr: {stderr}");
    let dest_media = media_snapshot(&dest);
    assert_eq!(dest_media.len(), 1, "destination media: {dest_media:?}");
    let (expected_target, imported_bytes) = dest_media.iter().next().unwrap();
    assert_eq!(imported_bytes, &fixture_bytes);

    // Rerun with JSON output: default mode must not read comparison bytes.
    let out = run(&[s(&src), s(&dest), "--output", "json"]);
    assert_duplicate_rerun(&out, "photo_exif.jpg", expected_target, 0);
    assert_eq!(fs::read(&source).unwrap(), fixture_bytes);
    assert_eq!(media_snapshot(&dest), dest_media);
    assert!(
        fixture_size > 0,
        "fixture must be non-empty for strict comparison"
    );

    // Same rerun with strict duplicate verification reads the whole fixture.
    let out = run(&[s(&src), s(&dest), "--output", "json", "--verify-duplicates"]);
    assert_duplicate_rerun(&out, "photo_exif.jpg", expected_target, fixture_size);
    assert_eq!(fs::read(&source).unwrap(), fixture_bytes);
    assert_eq!(media_snapshot(&dest), dest_media);
}
