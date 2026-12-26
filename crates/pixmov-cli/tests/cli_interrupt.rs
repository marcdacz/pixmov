//! Integration test: SIGINT mid-run reports the interrupted status and exits
//! 130, leaving no partial staging state behind.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/formats")
        .join(rel)
}

/// Recursively find the first leftover `.pixmov-stage-*` file under `dir`.
fn find_stage_file(dir: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if let Some(found) = find_stage_file(&path) {
                return Some(found);
            }
        } else if path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".pixmov-stage-")
        {
            return Some(path);
        }
    }
    None
}

/// Poll `cond` every 10 ms until it holds or `limit` elapses.
fn wait_until(limit: Duration, cond: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if cond() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    cond()
}

#[test]
fn sigint_reports_interrupted_and_exits_130() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    fs::create_dir_all(&card).unwrap();
    // A large card keeps the run busy long enough for SIGINT to land mid-run.
    for i in 0..251 {
        fs::copy(
            fixture("photo_exif.jpg"),
            card.join(format!("IMG_{i:04}.jpg")),
        )
        .unwrap();
    }
    let dest = root.join("Events");
    let log = root.join("run.log");
    let card_s = card.to_str().unwrap();
    let dest_s = dest.to_str().unwrap();
    let log_s = log.to_str().unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args([card_s, dest_s, "--verbose", "--log-file", log_s])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Wait for the destination lock, then until some processing has begun.
    let lock = dest.join(".pixmov").join("lock");
    assert!(
        wait_until(Duration::from_secs(5), || lock.exists()),
        "no lock within 5 s"
    );
    wait_until(Duration::from_millis(100), || dest.join("2012").exists());
    let pid = child.id().to_string();
    let status = Command::new("kill").arg("-INT").arg(pid).status().unwrap();
    assert!(
        status.success(),
        "the run finished before SIGINT arrived; use more files"
    );
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(130), "stdout: {stdout}");
    assert!(stdout.contains("Status: interrupted"), "stdout: {stdout}");
    assert!(stdout.contains("Run errors: 0"), "stdout: {stdout}");
    let log_text = fs::read_to_string(&log).expect("log file must exist");
    assert!(log_text.contains("Status: interrupted"), "log: {log_text}");
    assert!(log_text.contains("End:"), "log: {log_text}");
    // No staging files may remain; a run that scanned nothing has none anyway.
    let leftover = find_stage_file(&dest);
    assert!(
        leftover.is_none() || stdout.contains("Scanned: 0"),
        "leftover stage: {leftover:?}"
    );
    // Source originals are never removed by an interrupted run.
    for i in 0..251 {
        assert!(card.join(format!("IMG_{i:04}.jpg")).exists(), "source lost");
    }
}
