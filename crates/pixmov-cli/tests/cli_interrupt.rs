//! Integration tests: SIGINT against a controlled `pixmov` subprocess exits
//! 130 with the interrupted status and leaves no partial staging state.
//!
//! Both tests shadow `exiftool` with a deterministic shim prepended to
//! `PATH`. The shim signals readiness via `$PIXMOV_FAKE_READY` and blocks
//! until `$PIXMOV_FAKE_RELEASE` appears, then delegates to the real
//! ExifTool. This pins the signal to one of two controlled phases: the
//! metadata subprocess for the card file (the in-flight file still
//! publishes, then the run stops), or the startup `exiftool -ver` check
//! (early cancellation with nothing scanned or transferred). Each test
//! then verifies that a retry with the real ExifTool completes cleanly
//! over the same destination.

#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{format_fixture, media_snapshot};

/// The destination target produced by `fixtures/formats/photo_exif.jpg`
/// under the default template.
const TARGET: &str = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";

/// Recursively find the first leftover `.pixmov-stage-*` file under `dir`.
/// Returns `None` when `dir` does not exist or holds no leftovers.
fn find_stage_file(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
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

/// Locate the real `exiftool` binary on `PATH` before shadowing it with the
/// test shim.
fn find_real_exiftool() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join("exiftool");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("no real exiftool found on PATH");
}

/// The shim body: for the phase named by `$PIXMOV_FAKE_BLOCK_ON` (`version`
/// matches `exiftool -ver`, `metadata` matches every other invocation),
/// touch `$PIXMOV_FAKE_READY`, wait up to 30 s for `$PIXMOV_FAKE_RELEASE`,
/// then exec the real ExifTool with the original arguments. Any other
/// invocation passes straight through.
const FAKE_EXIFTOOL_SH: &str = r#"#!/bin/sh
if [ "$1" = "-ver" ]; then
  if [ "$PIXMOV_FAKE_BLOCK_ON" = "version" ]; then
    touch "$PIXMOV_FAKE_READY" 2>/dev/null || :
    i=0
    while [ ! -e "$PIXMOV_FAKE_RELEASE" ] && [ "$i" -lt 1500 ]; do
      sleep 0.02
      i=$((i + 1))
    done
  fi
else
  if [ "$PIXMOV_FAKE_BLOCK_ON" = "metadata" ]; then
    touch "$PIXMOV_FAKE_READY" 2>/dev/null || :
    i=0
    while [ ! -e "$PIXMOV_FAKE_RELEASE" ] && [ "$i" -lt 1500 ]; do
      sleep 0.02
      i=$((i + 1))
    done
  fi
fi
exec "$PIXMOV_REAL_EXIFTOOL" "$@"
"#;

/// A `pixmov` subprocess whose `exiftool` dependency is the blocking shim.
/// The shim reports readiness via `ready` and unblocks when `release`
/// exists. Every failure path releases the shim, kills the child, and reaps
/// it so no process or partial state survives the test.
struct ControlledRun {
    child: Child,
    ready: PathBuf,
    release: PathBuf,
}

impl ControlledRun {
    /// Spawn `pixmov` with the shim bin prepended to the original `PATH`,
    /// blocking on the named phase (`"version"` or `"metadata"`).
    fn spawn(card: &Path, dest: &Path, log: &Path, root: &Path, block_on: &str) -> Self {
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let script = bin.join("exiftool");
        fs::write(&script, FAKE_EXIFTOOL_SH).unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
        let orig_path = std::env::var_os("PATH").unwrap_or_default();
        let ready = root.join("fake-ready");
        let release = root.join("fake-release");
        let child = Command::new(env!("CARGO_BIN_EXE_pixmov"))
            .args([
                card.to_str().unwrap(),
                dest.to_str().unwrap(),
                "--keep-bursts",
                "--verbose",
                "--log-file",
                log.to_str().unwrap(),
            ])
            .env(
                "PATH",
                format!("{}:{}", bin.display(), orig_path.to_string_lossy()),
            )
            .env("PIXMOV_REAL_EXIFTOOL", find_real_exiftool())
            .env("PIXMOV_FAKE_BLOCK_ON", block_on)
            .env("PIXMOV_FAKE_READY", &ready)
            .env("PIXMOV_FAKE_RELEASE", &release)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            child,
            ready,
            release,
        }
    }

    /// Wait up to 10 s for the shim to report readiness. On timeout, release
    /// the shim, kill the child, reap it, and panic with the captured
    /// output.
    fn wait_ready(mut self, context: &str) -> Self {
        if !wait_until(Duration::from_secs(10), || self.ready.exists()) {
            let _ = fs::write(&self.release, b"");
            let _ = self.child.kill();
            let out = self.child.wait_with_output().unwrap();
            panic!(
                "{context}: the fake exiftool never reported readiness within 10 s\n\
                 stdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        self
    }

    /// Deliver SIGINT, then give the signal handler a moment to record the
    /// cancellation before the shim is released. If `kill` fails, release
    /// the shim, reap the child, and panic with the captured output.
    fn interrupt(self, context: &str) -> Self {
        let pid = self.child.id().to_string();
        let failure = match Command::new("kill").arg("-INT").arg(&pid).status() {
            Ok(status) if status.success() => None,
            Ok(status) => Some(format!("kill exited with {status}")),
            Err(e) => Some(format!("could not start kill: {e}")),
        };
        if let Some(reason) = failure {
            let _ = fs::write(&self.release, b"");
            let out = self.child.wait_with_output().unwrap();
            panic!(
                "{context}: could not deliver SIGINT to {pid} ({reason})\n\
                 stdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        thread::sleep(Duration::from_millis(20));
        self
    }

    /// Wait up to `limit` for the child to exit and return its output. On
    /// timeout, release the shim, kill the child, reap it, and panic with the
    /// captured output.
    fn wait_exit(mut self, limit: Duration, context: &str) -> std::process::Output {
        let start = Instant::now();
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return self.child.wait_with_output().unwrap(),
                Ok(None) => {
                    if start.elapsed() >= limit {
                        let _ = fs::write(&self.release, b"");
                        let _ = self.child.kill();
                        let out = self.child.wait_with_output().unwrap();
                        panic!(
                            "{context}: pixmov did not exit within {limit:?}\n\
                             stdout: {}\nstderr: {}",
                            String::from_utf8_lossy(&out.stdout),
                            String::from_utf8_lossy(&out.stderr)
                        );
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("{context}: try_wait failed: {e}"),
            }
        }
    }
}

/// Run `pixmov` to completion with the original `PATH` (real ExifTool),
/// bounded by `limit`; panic with the captured output if the run does not
/// exit in time.
fn run_retry(
    card: &Path,
    dest: &Path,
    log: &Path,
    limit: Duration,
    context: &str,
) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args([
            card.to_str().unwrap(),
            dest.to_str().unwrap(),
            "--keep-bursts",
            "--verbose",
            "--log-file",
            log.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().unwrap(),
            Ok(None) => {
                if start.elapsed() >= limit {
                    let _ = child.kill();
                    let out = child.wait_with_output().unwrap();
                    panic!(
                        "{context}: the retry run did not exit within {limit:?}\n\
                         stdout: {}\nstderr: {}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("{context}: the retry run's try_wait failed: {e}"),
        }
    }
}

#[test]
fn sigint_while_metadata_subprocess_active_exits_130_cleans_stages_and_retries() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    fs::create_dir(&card).unwrap();
    let fixture_bytes = fs::read(format_fixture("photo_exif.jpg")).unwrap();
    fs::write(card.join("a.jpg"), &fixture_bytes).unwrap();
    let dest = root.join("Events");
    let log = root.join("run.log");

    // 1. SIGINT while the metadata subprocess for the only card file is
    // active. The in-flight file still publishes byte-for-byte, then the run
    // stops with the interrupted status and exit code 130.
    let run = ControlledRun::spawn(&card, &dest, &log, root, "metadata");
    let run = run.wait_ready("interrupted run");
    let run = run.interrupt("interrupted run");
    fs::write(&run.release, b"").unwrap();
    let out = run.wait_exit(Duration::from_secs(10), "interrupted run");

    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(130), "stdout: {stdout}");
    for needle in [
        "Status: interrupted",
        "Scanned: 1  Transferred: 1",
        "Run errors: 0",
    ] {
        assert!(
            stdout.contains(needle),
            "stdout missing {needle:?}: {stdout}"
        );
    }
    assert!(
        out.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log_text = fs::read_to_string(&log).expect("log file must exist");
    assert!(log_text.contains("Status: interrupted"), "log: {log_text}");
    assert!(log_text.contains("End:"), "log: {log_text}");

    // Source untouched; the in-flight file published exactly as the fixture.
    assert_eq!(
        fs::read(card.join("a.jpg")).unwrap(),
        fixture_bytes,
        "source changed"
    );
    let target = dest.join(TARGET);
    assert_eq!(
        fs::read(&target).unwrap_or_else(|e| panic!("missing target {}: {e}", target.display())),
        fixture_bytes,
        "target bytes differ from fixture"
    );
    let snapshot = media_snapshot(&dest).unwrap();
    assert_eq!(
        snapshot.len(),
        1,
        "expected exactly one destination media file, got {snapshot:?}"
    );
    // No staging leftovers, unconditionally.
    let leftover = find_stage_file(&dest);
    assert!(leftover.is_none(), "leftover stage file: {leftover:?}");

    // 2. Safe retry with the real ExifTool: the file is now a duplicate, so
    // the run completes without changing the destination contents.
    let retry_log = root.join("run-retry.log");
    let out = run_retry(
        &card,
        &dest,
        &retry_log,
        Duration::from_secs(60),
        "retry run",
    );
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "retry stdout: {stdout}");
    assert!(
        stdout.contains("Status: completed"),
        "retry stdout: {stdout}"
    );
    assert_eq!(
        fs::read(card.join("a.jpg")).unwrap(),
        fixture_bytes,
        "retry changed source"
    );
    assert_eq!(
        media_snapshot(&dest).unwrap(),
        snapshot,
        "retry changed destination contents"
    );
    let leftover = find_stage_file(&dest);
    assert!(
        leftover.is_none(),
        "retry leftover stage file: {leftover:?}"
    );
}

#[test]
fn sigint_during_startup_metadata_check_reports_early_cancellation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let card = root.join("card");
    fs::create_dir(&card).unwrap();
    let fixture_bytes = fs::read(format_fixture("photo_exif.jpg")).unwrap();
    fs::write(card.join("a.jpg"), &fixture_bytes).unwrap();
    let dest = root.join("Events");
    let log = root.join("run.log");

    // 1. SIGINT while the startup `exiftool -ver` check is active: the
    // cancellation is observed before any file is scanned or transferred.
    let run = ControlledRun::spawn(&card, &dest, &log, root, "version");
    let run = run.wait_ready("early-cancellation run");
    let run = run.interrupt("early-cancellation run");
    fs::write(&run.release, b"").unwrap();
    let out = run.wait_exit(Duration::from_secs(10), "early-cancellation run");

    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(130), "stdout: {stdout}");
    for needle in [
        "Status: interrupted",
        "Scanned: 0  Transferred: 0",
        "Run errors: 0",
    ] {
        assert!(
            stdout.contains(needle),
            "stdout missing {needle:?}: {stdout}"
        );
    }
    assert!(
        out.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log_text = fs::read_to_string(&log).expect("log file must exist");
    assert!(log_text.contains("Status: interrupted"), "log: {log_text}");
    assert!(log_text.contains("End:"), "log: {log_text}");

    // Source untouched; nothing reached the destination.
    assert_eq!(
        fs::read(card.join("a.jpg")).unwrap(),
        fixture_bytes,
        "source changed"
    );
    let snapshot = media_snapshot(&dest).unwrap();
    assert!(
        snapshot.is_empty(),
        "destination holds media files: {snapshot:?}"
    );
    // No staging leftovers, unconditionally.
    let leftover = find_stage_file(&dest);
    assert!(leftover.is_none(), "leftover stage file: {leftover:?}");

    // 2. Safe retry with the real ExifTool transfers the file normally.
    let retry_log = root.join("run-retry.log");
    let out = run_retry(
        &card,
        &dest,
        &retry_log,
        Duration::from_secs(60),
        "retry run",
    );
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "retry stdout: {stdout}");
    assert!(
        stdout.contains("Status: completed"),
        "retry stdout: {stdout}"
    );
    assert_eq!(
        fs::read(card.join("a.jpg")).unwrap(),
        fixture_bytes,
        "retry changed source"
    );
    let target = dest.join(TARGET);
    assert_eq!(
        fs::read(&target).unwrap_or_else(|e| panic!("missing target {}: {e}", target.display())),
        fixture_bytes,
        "retry target bytes differ from fixture"
    );
    let leftover = find_stage_file(&dest);
    assert!(
        leftover.is_none(),
        "retry leftover stage file: {leftover:?}"
    );
}
