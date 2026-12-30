//! Platform-portable helpers for unit tests that need symlinks or
//! unreadable directories. Keeping these behind small helpers lets the
//! test bodies stay platform-neutral.

use std::path::{Path, PathBuf};

/// Create a symlink `link` pointing at `original` (a file target).
pub(crate) fn symlink_file(original: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(original, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(original, link).unwrap();
}

/// Create a symlink `link` pointing at `original` (a directory target).
pub(crate) fn symlink_dir(original: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(original, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(original, link).unwrap();
}

/// Guard that makes a directory unreadable until it is dropped.
///
/// On Unix the directory permissions are set to mode `0o000` and the
/// captured permissions are restored on drop. On Windows an exclusive
/// read handle to the directory is held open, so other opens (including
/// directory traversal) fail until the guard is dropped and the handle
/// is closed.
pub(crate) struct RestoreGuard {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(unix)]
    mode: u32,
    #[cfg(windows)]
    _file: std::fs::File,
}

/// Make `path` unreadable and return a guard restoring access on drop.
pub(crate) fn unreadable_dir(path: &Path) -> RestoreGuard {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        RestoreGuard {
            path: path.to_path_buf(),
            mode,
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS is required to open a directory handle;
        // share_mode(0) blocks every other open of the directory.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap();
        RestoreGuard { _file: file }
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
        }
        #[cfg(windows)]
        {
            // Dropping the held File closes the handle and releases the
            // directory; nothing else to restore.
        }
    }
}
