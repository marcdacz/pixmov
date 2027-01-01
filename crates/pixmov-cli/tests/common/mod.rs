//! Shared helpers for the integration tests: running the compiled `pixmov`
//! binary, locating checked-in fixtures, copying fixture trees into tempdirs,
//! snapshotting directory contents, and parsing NDJSON output.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// File-name string of `p`; panics when it is not valid UTF-8.
pub fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Run the pixmov binary with the given arguments.
pub fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pixmov"))
        .args(args)
        .output()
        .unwrap()
}

/// Run the pixmov binary with the given arguments and per-command environment
/// overrides.
pub fn run_with_env(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pixmov"));
    cmd.args(args);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().unwrap()
}

/// Root of the repository's checked-in fixture tree.
pub fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("fixtures")
}

/// Path of a file or directory inside `fixtures/formats`.
pub fn format_fixture(rel: &str) -> PathBuf {
    fixtures_root().join("formats").join(rel)
}

/// Path of a file or directory inside `fixtures/bursts`.
pub fn burst_fixture(rel: &str) -> PathBuf {
    fixtures_root().join("bursts").join(rel)
}

/// Path of a file or directory inside the fixture root; callers pass paths
/// such as `"worked_import/card"`.
pub fn worked_fixture(rel: &str) -> PathBuf {
    fixtures_root().join(rel)
}

/// Recursively copy `src` into `dst`, creating directories as needed.
pub fn copy_tree(src: &Path, dst: &Path) {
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

/// Copy the worked-import card and Events fixtures into a fresh tempdir;
/// returns (TempDir, card, events, tempdir root). Keep the TempDir alive.
pub fn fresh_worked_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let card = root.join("card");
    let events = root.join("Events");
    copy_tree(&worked_fixture("worked_import/card"), &card);
    copy_tree(&worked_fixture("worked_import/Events"), &events);
    (temp, card, events, root)
}

/// Whether the destination carries pixmov state (the reserved `.pixmov` dir).
pub fn workdir_has_state(dest: &Path) -> bool {
    dest.join(".pixmov").exists()
}

/// Snapshot `dir` as relative file paths (joined with `/`) mapped to their
/// bytes, including reserved `.pixmov` state. Every I/O error propagates; a
/// missing directory is an error, not an empty snapshot.
pub fn snapshot(dir: &Path) -> std::io::Result<BTreeMap<String, Vec<u8>>> {
    let mut map = BTreeMap::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let rel = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() {
            for (key, bytes) in snapshot(&entry.path())? {
                map.insert(format!("{rel}/{key}"), bytes);
            }
        } else {
            map.insert(rel, std::fs::read(entry.path())?);
        }
    }
    Ok(map)
}

/// Snapshot `dir` keeping only media files: the reserved `.pixmov` state is
/// skipped.
pub fn media_snapshot(dir: &Path) -> std::io::Result<BTreeMap<String, Vec<u8>>> {
    let mut map = snapshot(dir)?;
    map.retain(|key, _| key != ".pixmov" && !key.starts_with(".pixmov/"));
    Ok(map)
}

/// Number of media files under `dir`, excluding the reserved `.pixmov` state.
pub fn media_count(dir: &Path) -> std::io::Result<usize> {
    Ok(media_snapshot(dir)?.len())
}

/// Parse every non-empty stdout line of an NDJSON stream as JSON.
pub fn json_lines(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid JSON line {line:?}: {e}"))
        })
        .collect()
}

/// The events of an NDJSON stream whose `type` field equals `ty`.
pub fn events_of<'a>(events: &'a [serde_json::Value], ty: &str) -> Vec<&'a serde_json::Value> {
    events
        .iter()
        .filter(|e| e["type"].as_str() == Some(ty))
        .collect()
}

/// The first event of an NDJSON stream whose `type` field equals `ty`.
pub fn find_event<'a>(events: &'a [serde_json::Value], ty: &str) -> Option<&'a serde_json::Value> {
    events.iter().find(|e| e["type"].as_str() == Some(ty))
}

/// The single event of an NDJSON stream whose `type` field equals `ty`.
pub fn single_event<'a>(events: &'a [serde_json::Value], ty: &str) -> &'a serde_json::Value {
    let mut found = events_of(events, ty);
    assert_eq!(found.len(), 1, "expected exactly one {ty} event");
    found.remove(0)
}

/// The first item event whose `source` field equals `source` exactly.
pub fn find_item_by_source<'a>(
    events: &'a [serde_json::Value],
    source: &str,
) -> Option<&'a serde_json::Value> {
    events
        .iter()
        .find(|e| e["type"].as_str() == Some("item") && e["source"].as_str() == Some(source))
}

/// The first item event whose `source` field ends with `suffix`.
pub fn find_item_by_suffix<'a>(
    events: &'a [serde_json::Value],
    suffix: &str,
) -> Option<&'a serde_json::Value> {
    events.iter().find(|e| {
        e["type"].as_str() == Some("item")
            && e["source"].as_str().is_some_and(|s| s.ends_with(suffix))
    })
}

/// Assert every needle occurs in `text`.
pub fn assert_all(text: &str, needles: &[&str], what: &str) {
    for needle in needles {
        assert!(text.contains(needle), "{what} missing {needle:?}");
    }
}

/// Assert every needle occurs in `text` at a strictly increasing position.
pub fn assert_ordered(text: &str, needles: &[&str], what: &str) {
    let mut prev = None;
    for needle in needles {
        let pos = text
            .find(needle)
            .unwrap_or_else(|| panic!("{what} missing {needle:?}"));
        if let Some(p) = prev {
            assert!(pos > p, "{what}: {needle:?} out of order");
        }
        prev = Some(pos);
    }
}

/// RAII guard that restores the state changed by [`unreadable_file`] or
/// [`undeletable_file`] when dropped. On Unix it stores the affected path and
/// its original permissions and restores them in `Drop`, ignoring errors. On
/// Windows it holds an open file handle; dropping the guard closes the handle
/// and releases the sharing restriction it imposed.
pub struct RestoreGuard {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(unix)]
    original: std::fs::Permissions,
    #[cfg(windows)]
    _handle: std::fs::File,
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // Best effort: ignore errors so guard cleanup cannot fail while a
            // test is already panicking.
            let _ = std::fs::set_permissions(&self.path, self.original.clone());
        }
        // On Windows the held `File` field closes itself when the guard drops.
    }
}

/// Make `path` unreadable for other processes until the returned guard is
/// dropped. Unix sets the mode to `0o000` and the guard restores the original
/// permissions; Windows holds an open handle with share mode `0`, so other
/// opens of the file fail, and dropping the guard closes the handle.
pub fn unreadable_file(path: &Path) -> RestoreGuard {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let original = std::fs::metadata(path).unwrap().permissions();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        RestoreGuard {
            path: path.to_path_buf(),
            original,
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Share mode 0 denies read and write sharing: any other open of the
        // file (including the pixmov child process) fails while we hold it.
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        RestoreGuard { _handle: handle }
    }
}

/// Make deleting `path` fail until the returned guard is dropped. Unix sets
/// the parent directory mode to `0o555` and the guard restores the original
/// permissions; Windows holds a handle with `FILE_SHARE_READ | FILE_SHARE_WRITE`
/// (no `FILE_SHARE_DELETE`), so the file can still be read and copied but not
/// deleted, and dropping the guard closes the handle.
pub fn undeletable_file(path: &Path) -> RestoreGuard {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let parent = path.parent().unwrap();
        let original = std::fs::metadata(parent).unwrap().permissions();
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        RestoreGuard {
            path: parent.to_path_buf(),
            original,
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Without FILE_SHARE_DELETE the file cannot be deleted while this
        // handle is open, but readers and writers can still open it.
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x3)
            .open(path)
            .unwrap();
        RestoreGuard { _handle: handle }
    }
}
