//! Integration tests for destination lock contention and corrupt-index
//! recovery: a locked destination blocks a second writer without side
//! effects, and a corrupt fingerprint index requires an explicit
//! `--rebuild-index` that backs the corrupt file up instead of deleting it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use pixmov_core::index::acquire_lock;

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

/// Create `root/card` holding the standard fixture photo; returns the card path.
fn setup_card(root: &Path) -> PathBuf {
    let card = root.join("card");
    fs::create_dir_all(&card).unwrap();
    fs::copy(fixture("photo_exif.jpg"), card.join("a.jpg")).unwrap();
    card
}

/// Default-template target folder and file for the fixture capture date.
const TARGET: &str = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";

#[test]
fn lock_contention_blocks_second_writer_then_releases() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let src = setup_card(root);
    let dest = root.join("Events");
    fs::create_dir_all(&dest).unwrap();

    // Hold the destination write lock for the duration of the first run.
    let guard = acquire_lock(&dest).unwrap();
    assert!(
        dest.join(".pixmov").join("lock").exists(),
        "lock file must exist"
    );

    // The blocked run exits 1 as a partial-error run error, writing nothing.
    let out = run(&[src.to_str().unwrap(), dest.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("Status: partial-error"), "stdout: {stdout}");
    assert!(stdout.contains("Run errors: 1"), "stdout: {stdout}");
    assert!(stderr.contains("DESTINATION_LOCKED"), "stderr: {stderr}");
    assert!(
        stderr.contains("Another pixmov process"),
        "stderr: {stderr}"
    );
    assert!(
        !dest.join("2012").exists(),
        "locked run must not write media"
    );

    // Releasing the lock lets the next run complete and transfer the photo.
    drop(guard);
    let out = run(&[src.to_str().unwrap(), dest.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Status: completed"), "stdout: {stdout}");
    assert!(stdout.contains("Transferred: 1"), "stdout: {stdout}");
    let copied = dest.join(TARGET);
    assert!(copied.exists(), "expected {}", copied.display());
    assert_eq!(
        fs::read(&copied).unwrap(),
        fs::read(src.join("a.jpg")).unwrap()
    );
}

#[test]
fn corrupt_index_requires_explicit_rebuild() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let src = setup_card(root);
    let dest = root.join("Events");

    // First run completes and creates the persistent index and the media copy.
    let out = run(&[src.to_str().unwrap(), dest.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let index = dest.join(".pixmov").join("index.sqlite3");
    assert!(
        index.exists(),
        "index file must exist after a completed run"
    );
    let media = dest.join(TARGET);
    let media_bytes = fs::read(&media).unwrap();

    // Corrupt the index: the next run fails with a recoverable error and
    // leaves the media untouched, without backing the corrupt file up.
    fs::write(&index, b"garbage").unwrap();
    let out = run(&[src.to_str().unwrap(), dest.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("RUN ERROR [INDEX_CORRUPT] Could not read destination fingerprint index."),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("Retry with --rebuild-index to reconstruct it from existing media."),
        "stderr: {stderr}"
    );
    assert_eq!(
        fs::read(&media).unwrap(),
        media_bytes,
        "media must be untouched"
    );
    let state = dest.join(".pixmov");
    assert!(
        fs::read_dir(&state).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("index.sqlite3.corrupt.")),
        "no backup may be created without --rebuild-index"
    );

    // --rebuild-index backs the corrupt file up and reconstructs from media.
    let out = run(&[
        src.to_str().unwrap(),
        dest.to_str().unwrap(),
        "--rebuild-index",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Status: completed"), "stdout: {stdout}");
    assert_eq!(
        fs::read(&media).unwrap(),
        media_bytes,
        "media must be untouched"
    );
    let backups: Vec<PathBuf> = fs::read_dir(&state)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("index.sqlite3.corrupt.")
        })
        .collect();
    assert_eq!(
        backups.len(),
        1,
        "expected exactly one corrupt backup: {backups:?}"
    );
    assert_eq!(
        fs::read(&backups[0]).unwrap(),
        b"garbage",
        "backup must hold the corrupt bytes"
    );

    // The rebuilt index makes the next plain run a no-op duplicate detection.
    let out = run(&[src.to_str().unwrap(), dest.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Duplicates: 1  Unsupported: 0  Missing date: 0"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("Transferred: 0"), "stdout: {stdout}");
    assert_eq!(
        fs::read(&media).unwrap(),
        media_bytes,
        "media must be intact"
    );
}
