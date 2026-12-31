//! File-signature and source-inventory primitives for transfer scanning.
//!
//! A [`FileSignature`] captures the identity and timestamps of a file so a
//! source tree can be compared against a destination without reading file
//! contents. [`SourceEntry`] and [`SourceInventory`] describe what was
//! discovered while walking the source root.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Identity and timestamp snapshot of a file, used to decide whether a
/// transfer is needed and whether two copies are the same file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSignature {
    /// Size of the file in bytes.
    pub size_bytes: u64,
    /// Device identifier containing the file.
    pub device_id: u64,
    /// Inode number of the file on its device.
    pub file_id: u64,
    /// Modification time, whole seconds since the Unix epoch.
    pub mtime_sec: i64,
    /// Modification time, nanoseconds beyond `mtime_sec` (0..1e9).
    pub mtime_nsec: i64,
    /// Metadata-change time, whole seconds since the Unix epoch.
    pub ctime_sec: i64,
    /// Metadata-change time, nanoseconds beyond `ctime_sec` (0..1e9).
    pub ctime_nsec: i64,
}

impl FileSignature {
    /// Build a signature from filesystem metadata.
    ///
    /// On Unix this reads the full identity (device and inode) together with
    /// both the modification and change times. On Windows, bare [`Metadata`]
    /// does not expose the volume serial number or file index (those are
    /// nightly-only in std), so `device_id` and `file_id` are set to 0;
    /// callers that need the real Windows identity use
    /// [`signature_of_regular_file`], which queries `GetFileInformationByHandle`.
    ///
    /// Windows FILETIME values (100 ns intervals since 1601-01-01 UTC) are
    /// converted to Unix seconds/nanoseconds with an offset of 11644473600
    /// seconds. The last write time maps to mtime; the creation time stands in
    /// for ctime (Windows has no distinct change time, so the creation time is
    /// the closest platform marker).
    #[cfg(unix)]
    pub fn from_metadata(meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            size_bytes: meta.size(),
            device_id: meta.dev(),
            file_id: meta.ino(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }

    /// Build a signature from filesystem metadata (Windows).
    ///
    /// See the Unix variant for the FILETIME conversion and the creation-time
    /// ctime marker. `device_id` and `file_id` are 0 because stable `Metadata`
    /// cannot provide them; use [`signature_of_regular_file`] for the real
    /// identity.
    #[cfg(windows)]
    pub fn from_metadata(meta: &std::fs::Metadata) -> Self {
        use std::os::windows::fs::MetadataExt;
        let (mtime_sec, mtime_nsec) = filetime_to_unix(meta.last_write_time());
        let (ctime_sec, ctime_nsec) = filetime_to_unix(meta.creation_time());
        Self {
            size_bytes: meta.file_size(),
            device_id: 0,
            file_id: 0,
            mtime_sec,
            mtime_nsec,
            ctime_sec,
            ctime_nsec,
        }
    }

    /// Convert the stored modification time to a [`SystemTime`].
    ///
    /// Returns `None` when the nanosecond field is out of range or the
    /// timestamp cannot be represented (for example `i64::MIN` seconds).
    pub fn modified_system_time(&self) -> Option<SystemTime> {
        let nsec = self.mtime_nsec;
        if !(0..1_000_000_000).contains(&nsec) {
            return None;
        }
        let nsec = nsec as u32;
        if self.mtime_sec >= 0 {
            UNIX_EPOCH.checked_add(Duration::new(self.mtime_sec as u64, nsec))
        } else {
            let secs_before_epoch = self.mtime_sec.checked_neg()? as u64;
            UNIX_EPOCH
                .checked_sub(Duration::new(secs_before_epoch, 0))?
                .checked_add(Duration::new(0, nsec))
        }
    }
}

/// Signature of `path`, which must be a regular file.
///
/// Symlinks are not followed: [`std::fs::symlink_metadata`] is used, and any
/// non-file entry yields an [`std::io::ErrorKind::InvalidInput`] error.
///
/// On Windows the device and file identity are additionally acquired by
/// opening the file and querying `GetFileInformationByHandle`, because bare
/// `Metadata` does not expose them. If that query fails an I/O error is
/// returned; the path is never substituted for the identity.
pub fn signature_of_regular_file(path: &Path) -> std::io::Result<FileSignature> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    #[cfg(windows)]
    {
        // The symlink_metadata check above established this is a regular file
        // (not a symlink), so open it to query the handle for real identity.
        let mut signature = FileSignature::from_metadata(&meta);
        let file = std::fs::File::open(path)?;
        let (device_id, file_id) = windows_file_identity(&file)?;
        signature.device_id = device_id;
        signature.file_id = file_id;
        Ok(signature)
    }
    #[cfg(not(windows))]
    {
        Ok(FileSignature::from_metadata(&meta))
    }
}

/// Query the Windows volume serial number and file index for `file` via
/// `GetFileInformationByHandle`, returning `(device_id, file_id)`.
#[cfg(windows)]
fn windows_file_identity(file: &std::fs::File) -> std::io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let device_id = u64::from(info.dwVolumeSerialNumber);
    let file_id = ((info.nFileIndexHigh as u64) << 32) | u64::from(info.nFileIndexLow);
    Ok((device_id, file_id))
}

/// Convert a Windows FILETIME (100 ns intervals since 1601-01-01 UTC) to Unix
/// `(seconds, nanoseconds)`. The Unix epoch is 11644473600 seconds after the
/// FILETIME epoch.
#[cfg(windows)]
fn filetime_to_unix(value: u64) -> (i64, i64) {
    const OFFSET_SECS: i64 = 11_644_473_600;
    let secs = (value / 10_000_000) as i64 - OFFSET_SECS;
    let nsecs = ((value % 10_000_000) * 100) as i64;
    (secs, nsecs)
}

/// Classification of a file found in the source tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceEntryKind {
    /// A file whose extension classifies as media (photo or video).
    Media(crate::metadata::MediaKind),
    /// A regular file that is not recognized as media.
    Unsupported,
    /// Anything that is not a regular file (directory handled elsewhere,
    /// symlink, socket, device, etc.).
    Special,
}

/// One discovered source file, with its path relative to the source root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEntry {
    /// Path relative to the source root.
    pub relative_path: std::path::PathBuf,
    /// How this entry was classified.
    pub kind: SourceEntryKind,
}

/// The result of walking the source tree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceInventory {
    /// Entries discovered during traversal, in walk order.
    pub entries: Vec<SourceEntry>,
    /// Human-readable descriptions of traversal failures (unusable
    /// directories, permission errors), one per problem.
    pub traversal_errors: Vec<String>,
}

/// A file already present at the destination, paired with its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationEntry {
    /// Path relative to the destination root.
    pub relative_path: std::path::PathBuf,
    /// Signature of the file as it exists at the destination.
    pub signature: FileSignature,
}

/// Walk `root` and build a [`SourceInventory`] of the files beneath it.
///
/// Symlinks are never followed: a symlinked entry is recorded as
/// [`SourceEntryKind::Special`] and the walk does not descend into it.
/// Directories are not counted as entries. Regular files whose names are
/// obvious OS sidecars/junk (AppleDouble `._*`, `.DS_Store`, `Thumbs.db`,
/// `desktop.ini`, `.localized`) are skipped and never become entries. Traversal
/// failures (permission errors, unusable directories) are recorded in
/// [`SourceInventory::traversal_errors`] and do not abort the walk; remaining
/// entries are still processed. Entries are sorted ascending by the native
/// bytes of their relative path.
pub fn scan_source(root: &std::path::Path) -> SourceInventory {
    let mut inventory = SourceInventory::default();

    for result in walkdir::WalkDir::new(root).follow_links(false).min_depth(1) {
        let entry = match result {
            Err(e) => {
                inventory.traversal_errors.push(e.to_string());
                continue;
            }
            Ok(entry) => entry,
        };
        let file_type = entry.file_type();
        if file_type.is_dir() {
            continue;
        }
        // Obvious OS sidecar/junk names (AppleDouble `._*`, `.DS_Store`,
        // `Thumbs.db`, `desktop.ini`, `.localized`) are never source entries.
        // Symlinks and other special files keep their existing behavior.
        if file_type.is_file() && crate::metadata::is_ignored_sidecar_name(entry.path()) {
            continue;
        }
        let relative_path = crate::platform_path::portable_relative_path(
            entry
                .path()
                .strip_prefix(root)
                .unwrap_or_else(|_| entry.path())
                .to_path_buf(),
        );
        let kind = if file_type.is_file() {
            match crate::metadata::classify_path(entry.path()) {
                Some(k) => SourceEntryKind::Media(k),
                None => SourceEntryKind::Unsupported,
            }
        } else {
            SourceEntryKind::Special
        };
        inventory.entries.push(SourceEntry {
            relative_path,
            kind,
        });
    }

    // Sort ascending by the native bytes of the relative path (Unix OS bytes,
    // Windows WTF-8), matching the previous Unix byte-order comparison.
    inventory
        .entries
        .sort_by_key(|e| crate::platform_path::path_to_bytes(&e.relative_path));
    inventory
}

/// Walk `root` and collect signatures of media files already present there.
///
/// Symlinks are never followed and special entries are ignored; directories
/// are not counted. The reserved top-level `.pixmov` directory (case-insensitive)
/// is excluded and never traversed. Regular files whose names are obvious OS
/// sidecars/junk (AppleDouble `._*`, `.DS_Store`, `Thumbs.db`, `desktop.ini`,
/// `.localized`) are skipped and never indexed. Traversal and stat failures are
/// collected as human-readable strings; if any occur, the whole scan returns
/// `Err` with them and the partial entries are discarded.
pub fn scan_destination(root: &std::path::Path) -> Result<Vec<DestinationEntry>, Vec<String>> {
    let mut entries: Vec<DestinationEntry> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for result in walkdir::WalkDir::new(root)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| {
            !(e.depth() == 1
                && e.file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(".pixmov"))
        })
    {
        let entry = match result {
            Err(e) => {
                errors.push(e.to_string());
                continue;
            }
            Ok(entry) => entry,
        };
        if entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        // Obvious OS sidecar/junk names (AppleDouble `._*` including
        // `._photo.jpg`, `.DS_Store`, `Thumbs.db`, `desktop.ini`,
        // `.localized`) are never indexed as destination media.
        if crate::metadata::is_ignored_sidecar_name(entry.path()) {
            continue;
        }
        if crate::metadata::classify_path(entry.path()).is_none() {
            continue;
        }
        // Use the path-aware signature function so the Windows device/file
        // identity is populated (via GetFileInformationByHandle); on Unix this
        // is equivalent to the previous symlink_metadata + from_metadata path.
        let signature = match signature_of_regular_file(entry.path()) {
            Ok(sig) => sig,
            // Not a regular file (e.g. raced away or a special entry): skip,
            // matching the previous symlink_metadata behavior.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => continue,
            Err(e) => {
                errors.push(format!("{}: {}", entry.path().display(), e));
                continue;
            }
        };
        let relative_path = crate::platform_path::portable_relative_path(
            entry
                .path()
                .strip_prefix(root)
                .unwrap_or_else(|_| entry.path())
                .to_path_buf(),
        );
        entries.push(DestinationEntry {
            relative_path,
            signature,
        });
    }

    if !errors.is_empty() {
        return Err(errors);
    }
    // Sort ascending by the native bytes of the relative path (Unix OS bytes,
    // Windows WTF-8), matching the previous Unix byte-order comparison.
    entries.sort_by_key(|e| crate::platform_path::path_to_bytes(&e.relative_path));
    Ok(entries)
}

#[cfg(test)]
mod tests_source {
    use super::*;
    use crate::metadata::MediaKind;
    use crate::test_support::{symlink_dir, symlink_file, unreadable_dir};
    use std::fs;
    use tempfile::tempdir;

    fn sig(mtime_sec: i64, mtime_nsec: i64) -> FileSignature {
        FileSignature {
            size_bytes: 0,
            device_id: 0,
            file_id: 0,
            mtime_sec,
            mtime_nsec,
            ctime_sec: 0,
            ctime_nsec: 0,
        }
    }

    #[test]
    fn signature_and_mtime_conversion() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("f.bin");
        fs::write(&path, b"abc").unwrap();
        let s = signature_of_regular_file(&path).unwrap();
        assert_eq!(s.size_bytes, 3);
        assert!((0..1_000_000_000).contains(&s.mtime_nsec));
        assert!((0..1_000_000_000).contains(&s.ctime_nsec));
        assert!(s.modified_system_time().is_some());
        assert_eq!(
            sig(1, 500_000_000).modified_system_time(),
            Some(UNIX_EPOCH + Duration::new(1, 500_000_000))
        );
        assert_eq!(
            sig(-1, 500_000_000).modified_system_time(),
            Some(UNIX_EPOCH - Duration::from_millis(500))
        );
        assert_eq!(sig(0, 1_000_000_000).modified_system_time(), None);
        assert_eq!(sig(i64::MIN, 0).modified_system_time(), None);
    }

    #[test]
    fn signature_rejects_non_files() {
        let dir = tempdir().unwrap();
        assert!(signature_of_regular_file(dir.path()).is_err());
        assert!(signature_of_regular_file(&dir.path().join("missing")).is_err());
        // Symlinks are never regular files, on any platform.
        let target = dir.path().join("target");
        fs::write(&target, b"x").unwrap();
        let link = dir.path().join("link");
        symlink_file(&target, &link);
        assert!(signature_of_regular_file(&link).is_err());
    }

    #[test]
    fn scan_source_sorts_and_classifies() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for d in ["a", "b", "sub"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fs::write(root.join("a/upper.MP4"), b"v").unwrap();
        fs::write(root.join("b/z.jpg"), b"p").unwrap();
        fs::write(root.join("notes.txt"), b"n").unwrap();
        fs::write(root.join("sub/inner.tiff"), b"t").unwrap();
        symlink_file(&root.join("a/upper.MP4"), &root.join("a/link.jpg"));
        symlink_dir(root, &root.join("loop"));
        let inv = scan_source(root);
        assert!(
            inv.traversal_errors.is_empty(),
            "{:?}",
            inv.traversal_errors
        );
        let got: Vec<(&str, SourceEntryKind)> = inv
            .entries
            .iter()
            .map(|e| (e.relative_path.to_str().unwrap(), e.kind.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("a/link.jpg", SourceEntryKind::Special),
                ("a/upper.MP4", SourceEntryKind::Media(MediaKind::Video)),
                ("b/z.jpg", SourceEntryKind::Media(MediaKind::Photo)),
                ("loop", SourceEntryKind::Special),
                ("notes.txt", SourceEntryKind::Unsupported),
                ("sub/inner.tiff", SourceEntryKind::Media(MediaKind::Photo)),
            ]
        );
    }

    #[test]
    fn scan_source_reports_unreadable_directory_and_continues() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("locked")).unwrap();
        fs::write(root.join("locked/x.jpg"), b"x").unwrap();
        fs::write(root.join("ok.jpg"), b"o").unwrap();
        let locked = root.join("locked");
        let guard = unreadable_dir(&locked);
        let inv = scan_source(root);
        drop(guard);
        assert!(!inv.traversal_errors.is_empty());
        assert!(inv
            .entries
            .iter()
            .any(|e| e.relative_path == Path::new("ok.jpg")
                && e.kind == SourceEntryKind::Media(MediaKind::Photo)));
    }

    #[test]
    fn scan_source_empty_root() {
        let dir = tempdir().unwrap();
        let inv = scan_source(dir.path());
        assert!(inv.entries.is_empty());
        assert!(inv.traversal_errors.is_empty());
    }

    #[test]
    fn scan_source_skips_os_sidecars_and_junk() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.jpg"), b"jpg").unwrap();
        fs::write(root.join("._a.jpg"), b"sidecar").unwrap();
        fs::write(root.join(".DS_Store"), b"junk").unwrap();
        fs::write(root.join("Thumbs.db"), b"junk").unwrap();
        let inv = scan_source(root);
        assert!(
            inv.traversal_errors.is_empty(),
            "{:?}",
            inv.traversal_errors
        );
        let got: Vec<(&str, SourceEntryKind)> = inv
            .entries
            .iter()
            .map(|e| (e.relative_path.to_str().unwrap(), e.kind.clone()))
            .collect();
        assert_eq!(
            got,
            vec![("a.jpg", SourceEntryKind::Media(MediaKind::Photo))]
        );
    }
}

#[cfg(test)]
mod tests_destination {
    use super::*;
    use crate::test_support::{symlink_dir, symlink_file, unreadable_dir};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn scan_destination_indexes_media_and_excludes_reserved_and_links() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for d in ["a", "b", ".pixmov", ".pixmov/sub"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fs::write(root.join("b/z.JPG"), b"zzz").unwrap();
        fs::write(root.join("a/x.mov"), b"mov").unwrap();
        fs::write(root.join("notes.txt"), b"n").unwrap();
        // Symlinked entries are excluded on every platform.
        symlink_file(&root.join("b/z.JPG"), &root.join("link.jpg"));
        symlink_dir(&root.join("a"), &root.join("linkdir"));
        fs::write(root.join(".pixmov/evil.jpg"), b"evil").unwrap();
        fs::write(root.join(".pixmov/sub/other.mp4"), b"other").unwrap();
        let entries = scan_destination(root).unwrap();
        assert_eq!(entries.len(), 2);
        let rels: Vec<&Path> = entries.iter().map(|e| e.relative_path.as_path()).collect();
        assert_eq!(rels, vec![Path::new("a/x.mov"), Path::new("b/z.JPG")]);
        for entry in &entries {
            let expected = signature_of_regular_file(&root.join(&entry.relative_path)).unwrap();
            assert_eq!(entry.signature, expected);
        }
    }

    #[test]
    fn scan_destination_missing_root_is_error() {
        let dir = tempdir().unwrap();
        let result = scan_destination(&dir.path().join("missing"));
        assert!(result.is_err());
        assert!(!result.unwrap_err().is_empty());
    }

    #[test]
    fn scan_destination_unreadable_dir_is_error() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("locked")).unwrap();
        fs::write(root.join("locked/a.jpg"), b"a").unwrap();
        fs::write(root.join("ok.jpg"), b"o").unwrap();
        let locked = root.join("locked");
        let guard = unreadable_dir(&locked);
        let result = scan_destination(root);
        drop(guard);
        assert!(result.is_err());
        assert!(!result.unwrap_err().is_empty());
    }

    #[test]
    fn scan_destination_empty() {
        let dir = tempdir().unwrap();
        let entries = scan_destination(dir.path()).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn scan_destination_skips_os_sidecars_and_junk() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.jpg"), b"jpg").unwrap();
        fs::write(root.join("._a.jpg"), b"sidecar").unwrap();
        fs::write(root.join("._.pixmov"), b"sidecar").unwrap();
        fs::write(root.join(".DS_Store"), b"junk").unwrap();
        let entries = scan_destination(root).unwrap();
        let rels: Vec<&Path> = entries.iter().map(|e| e.relative_path.as_path()).collect();
        assert_eq!(rels, vec![Path::new("a.jpg")]);
    }
}
