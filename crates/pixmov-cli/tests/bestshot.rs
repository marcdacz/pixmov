//! Integration tests for best-shot selection through the compiled `pixmov`
//! binary: the default basic technical ranking emits a BEST-SHOT report line
//! and a `best_shot` NDJSON event, `--best-shot off` restores the legacy
//! heuristic without any best-shot records, the configuration file feeds both
//! best-shot keys, and invalid mode/profile values fail before any run starts.

mod common;

use std::path::{Path, PathBuf};

use common::{burst_fixture, run, s};

/// Copy the fixture `name` onto the simulated camera card under its own name.
fn copy(name: &str, card: &Path) {
    std::fs::copy(burst_fixture(name), card.join(name)).unwrap();
}

/// Create a simulated camera card holding the similar_a/similar_b burst pair.
fn card_with_burst_pair(root: &Path) -> PathBuf {
    let card = root.join("card");
    std::fs::create_dir(&card).unwrap();
    for name in ["similar_a.jpg", "similar_b.jpg"] {
        copy(name, &card);
    }
    card
}

#[test]
fn basic_best_shot_default_and_off() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = card_with_burst_pair(root);
    let dest = root.join("Events");

    // Default options: basic best-shot selection ranks the group and reports.
    let log_basic = root.join("basic.log");
    let out = run(&[
        s(&card),
        s(&dest),
        "--dry-run",
        "--output",
        "plain",
        "--log-file",
        s(&log_basic),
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
        "BEST-SHOT mode=basic profile=auto model=basic-technical-v1 selected=similar_a.jpg",
        " ranking=[",
        "top-ranked of 2 frame(s) in group",
        "SKIP similar_b.jpg [burst]",
    ] {
        assert!(
            stdout.contains(needle),
            "stdout missing {needle:?}:\n{stdout}"
        );
    }
    let log_text = std::fs::read_to_string(&log_basic).unwrap();
    assert!(
        log_text.contains("BEST-SHOT mode=basic"),
        "log missing BEST-SHOT line:\n{log_text}"
    );

    // `--best-shot off` restores the legacy heuristic: no best-shot records
    // anywhere, while burst grouping still skips the lesser shot.
    let log_off = root.join("off.log");
    let out = run(&[
        s(&card),
        s(&dest),
        "--dry-run",
        "--output",
        "plain",
        "--best-shot",
        "off",
        "--log-file",
        s(&log_off),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("BEST-SHOT"),
        "off mode must not print BEST-SHOT:\n{stdout}"
    );
    assert!(
        stdout.contains("SKIP similar_b.jpg [burst]"),
        "stdout missing burst skip:\n{stdout}"
    );
    let log_text = std::fs::read_to_string(&log_off).unwrap();
    assert!(
        !log_text.contains("BEST-SHOT"),
        "off mode log must not contain BEST-SHOT:\n{log_text}"
    );
}

#[test]
fn smart_best_shot_json_event_and_profile() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = card_with_burst_pair(root);
    let dest = root.join("Events");
    let out = run(&[
        s(&card),
        s(&dest),
        "--dry-run",
        "--output",
        "json",
        "--best-shot",
        "smart",
        "--best-shot-profile",
        "group",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let events: Vec<serde_json::Value> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap_or_else(|e| panic!("invalid JSON line {line:?}: {e}"))
        })
        .collect();
    // Deterministic dry-run contract: the stream opens with exactly one
    // "start" event and closes with exactly one "summary" event, carrying
    // exactly one "best_shot" event and one "item" event per source photo
    // (phase, scan and progress events interleave between them).
    let count_events = |event_type: &str| {
        events
            .iter()
            .filter(|ev| ev["type"] == serde_json::json!(event_type))
            .count()
    };
    assert_eq!(count_events("start"), 1, "expected exactly one start event");
    assert_eq!(
        count_events("best_shot"),
        1,
        "expected exactly one best_shot event"
    );
    assert_eq!(count_events("item"), 2, "expected exactly two item events");
    assert_eq!(
        count_events("summary"),
        1,
        "expected exactly one summary event"
    );
    assert!(
        events
            .first()
            .is_some_and(|ev| ev["type"] == serde_json::json!("start")),
        "event stream must open with a start event"
    );
    assert!(
        events
            .last()
            .is_some_and(|ev| ev["type"] == serde_json::json!("summary")),
        "event stream must close with a summary event"
    );

    // Item contract: exactly one item per expected source, keyed by
    // item["source"]; duplicate, missing or unknown sources fail the test.
    const TARGET: &str = "2014/03_Mar/2014-03-04/2014-03-04 05.06.07.jpg";
    let mut items_by_source: std::collections::BTreeMap<&str, &serde_json::Value> =
        std::collections::BTreeMap::new();
    for ev in events
        .iter()
        .filter(|ev| ev["type"] == serde_json::json!("item"))
    {
        let source = ev["source"]
            .as_str()
            .unwrap_or_else(|| panic!("item event without source string: {ev}"));
        assert!(
            items_by_source.insert(source, ev).is_none(),
            "duplicate item event for source {source:?}"
        );
    }
    assert_eq!(items_by_source.len(), 2);
    assert_eq!(
        items_by_source.keys().copied().collect::<Vec<_>>(),
        vec!["similar_a.jpg", "similar_b.jpg"],
        "item events must cover exactly the two fixture photos"
    );
    let planned = items_by_source["similar_a.jpg"];
    assert_eq!(planned["status"], serde_json::json!("plan"));
    assert_eq!(planned["target"], serde_json::json!(TARGET));
    assert_eq!(planned["provenance"], serde_json::json!("exif-original"));
    assert_eq!(planned["size_bytes"], serde_json::json!(655));
    let skipped = items_by_source["similar_b.jpg"];
    assert_eq!(skipped["status"], serde_json::json!("burst"));
    assert_eq!(skipped["kept"], serde_json::json!(TARGET));
    assert_eq!(skipped["size_bytes"], serde_json::json!(592));

    let ev = events
        .iter()
        .find(|ev| ev["type"] == serde_json::json!("best_shot"))
        .expect("best_shot event");
    assert_eq!(ev["mode"], serde_json::json!("smart"));
    assert_eq!(ev["profile"], serde_json::json!("group"));
    assert_eq!(ev["model_version"], serde_json::json!("smart-face-v2"));
    assert_eq!(ev["selected_source"], serde_json::json!("similar_a.jpg"));
    assert_eq!(ev["target"], serde_json::json!(TARGET));
    let target = ev["target"].as_str().expect("target string");
    assert!(target.ends_with(".jpg"), "target {target:?}");
    let ranked = ev["ranked"].as_array().expect("ranked array");
    assert_eq!(ranked.len(), 2);
    let ranked_sources: Vec<&str> = ranked
        .iter()
        .map(|frame| frame["source"].as_str().expect("ranked source string"))
        .collect();
    assert_eq!(
        ranked_sources,
        ["similar_a.jpg", "similar_b.jpg"],
        "ranked sources must keep the deterministic order"
    );
    assert_eq!(ranked[0]["source"], serde_json::json!("similar_a.jpg"));
    let mut has_fallback_reason = false;
    for frame in ranked {
        assert!(
            frame["score"].as_f64().is_some(),
            "missing numeric score: {frame}"
        );
        assert!(
            frame["confidence"].as_f64().is_some(),
            "missing numeric confidence: {frame}"
        );
        let reasons = frame["reasons"].as_array().expect("reasons array");
        assert!(!reasons.is_empty(), "empty reasons: {frame}");
        // Every ranked entry carries a "faces" array of strings; it may be
        // empty when the fixture has no detectable faces.
        let faces = frame["faces"].as_array().expect("faces array");
        assert!(
            faces.iter().all(|f| f.as_str().is_some()),
            "non-string face entry: {frame}"
        );
        if reasons.iter().any(|r| {
            r.as_str().is_some_and(|text| {
                text.contains("technical fallback") || text.contains("no faces detected")
            })
        }) {
            has_fallback_reason = true;
        }
    }
    assert!(
        has_fallback_reason,
        "no technical fallback reason in ranked frames: {ev}"
    );
    // Exactly one summary event closes the stream, reporting the completed
    // dry-run copy plan and the exact expected counters.
    let summaries: Vec<&serde_json::Value> = events
        .iter()
        .filter(|ev| ev["type"] == serde_json::json!("summary"))
        .collect();
    assert_eq!(summaries.len(), 1, "expected exactly one summary event");
    let summary = summaries[0];
    assert_eq!(summary["status"], serde_json::json!("completed"));
    assert_eq!(summary["dry_run"], serde_json::json!(true));
    assert_eq!(summary["operation"], serde_json::json!("copy"));
    assert_eq!(summary["exit_code"], serde_json::json!(0));
    assert_eq!(
        summary["counters"],
        serde_json::json!({
            "scanned": 2,
            "transferred": 0,
            "would_transfer": 1,
            "moved": 0,
            "would_move": 0,
            "duplicates": 0,
            "duplicates_removed": 0,
            "would_remove_duplicate": 0,
            "bursts": 1,
            "similars": 0,
            "unsupported": 0,
            "missing_date": 0,
            "special": 0,
            "failed": 0,
            "run_errors": 0,
            "bytes_transferred": 0,
            "bytes_planned": 655,
        })
    );
}

#[test]
fn best_shot_config_file_and_invalid_mode() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = card_with_burst_pair(root);
    let dest = root.join("Events");

    // A configuration file with both best-shot keys overrides the defaults.
    let config = root.join("pixmov.conf");
    std::fs::write(
        &config,
        "best_shot = \"off\"\nbest_shot_profile = \"portrait\"\n",
    )
    .unwrap();
    let out = run(&[
        s(&card),
        s(&dest),
        "--dry-run",
        "--output",
        "plain",
        "--config",
        s(&config),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("BEST-SHOT"),
        "config best_shot=off must not print BEST-SHOT:\n{stdout}"
    );

    // An invalid mode fails before the run starts; the destination is never
    // created, even without --dry-run.
    let out = run(&[s(&card), s(&dest), "--best-shot", "bogus"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("error [INVALID_BEST_SHOT_MODE]"),
        "stderr: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!dest.exists(), "destination must not be created");

    // An invalid profile fails the same way.
    let out = run(&[s(&card), s(&dest), "--best-shot-profile", "bogus"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("error [INVALID_BEST_SHOT_PROFILE]"),
        "stderr: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!dest.exists(), "destination must not be created");
}
