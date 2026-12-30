//! Platform-portable helpers for unit tests that need symlinks or
//! permission-blocked files and directories. Keeping these behind small
//! helpers lets the test bodies stay platform-neutral.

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

/// Create a runnable helper script named `name` inside `dir` and return its
/// path.
///
/// On Unix the script is written as a POSIX shell file (`#!/bin/sh` plus
/// `unix_body`) and made executable with mode `0o755`. On Windows a batch
/// file is written instead: a `name` ending in `.sh` becomes `.cmd` and any
/// other name gets `.cmd` appended; the file contains `@echo off` plus
/// `windows_body`. Pass the returned path to the process under test.
pub(crate) fn script(dir: &Path, name: &str, unix_body: &str, windows_body: &str) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // `windows_body` compiles away on Unix; touch it so the shared
        // signature stays warning-free on every platform.
        let _ = windows_body;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{unix_body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    #[cfg(windows)]
    {
        // `unix_body` compiles away on Windows; touch it so the shared
        // signature stays warning-free on every platform.
        let _ = unix_body;
        let file_name = match name.strip_suffix(".sh") {
            Some(stem) => format!("{stem}.cmd"),
            None => format!("{name}.cmd"),
        };
        let path = dir.join(file_name);
        std::fs::write(&path, format!("@echo off\r\n{windows_body}\r\n")).unwrap();
        path
    }
}

/// Build a Windows cmd body that writes the exact bytes of `path` to stdout,
/// for fake exiftool scripts that serve preview files. The string is built
/// on every platform so call sites stay platform-neutral; only the Windows
/// script body actually runs it.
pub(crate) fn windows_stdout_file_body(path: &Path) -> String {
    format!(
        "powershell -NoProfile -Command \"$b=[IO.File]::ReadAllBytes('{}'); [Console]::OpenStandardOutput().Write($b,0,$b.Length)\"",
        path.display()
    )
}

/// Move `path`'s modification time 10 seconds into the future so a freshly
/// rewritten file always yields a new [`crate::scan::FileSignature`].
///
/// Filesystems with coarse timestamp granularity (notably NTFS, whose ticks
/// can swallow rapid same-length overwrites) may report an unchanged mtime
/// for an immediate rewrite. Advancing the timestamp makes signature-change
/// tests deterministic everywhere.
pub(crate) fn advance_mtime(path: &Path) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    let modified = file.metadata().unwrap().modified().unwrap();
    file.set_times(
        std::fs::FileTimes::new().set_modified(modified + std::time::Duration::from_secs(10)),
    )
    .unwrap();
}

/// How a [`RestoreGuard`] restores access on Windows.
#[cfg(windows)]
enum RestoreAction {
    /// Remove the `*S-1-1-0` (Everyone) deny ACEs from this path with
    /// `icacls /remove:d`.
    Acl(PathBuf),
    /// A held file handle; dropping it closes the handle and releases the
    /// delete block. The field is intentionally never read: the guard only
    /// exists to keep the handle open until drop.
    #[allow(dead_code)]
    File(std::fs::File),
}

/// Guard that blocks access to a path until it is dropped.
///
/// On Unix the affected permissions are captured and restored on drop. On
/// Windows the guard either removes an `icacls` deny ACE or drops a held
/// file handle, depending on how access was blocked.
pub(crate) struct RestoreGuard {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(unix)]
    mode: u32,
    #[cfg(windows)]
    restore: RestoreAction,
}

/// Make `path` unreadable and return a guard restoring access on drop.
///
/// On Unix the directory permissions are set to mode `0o000` and the
/// captured permissions are restored on drop. On Windows an `icacls` deny
/// ACE blocks read-data and traverse access for Everyone: metadata and
/// canonicalize on the directory itself still succeed, while listing its
/// contents and traversing into it fail (matching Unix mode `0o000`).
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
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg("*S-1-1-0:(RD,X)")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "icacls deny failed for {}",
            path.display()
        );
        RestoreGuard {
            restore: RestoreAction::Acl(path.to_path_buf()),
        }
    }
}

/// Make `path` inaccessible for metadata probes and return a guard
/// restoring access on drop.
///
/// On Unix the directory permissions are set to mode `0o000`, matching
/// [`unreadable_dir`]. On Windows an `icacls` deny ACE blocks read
/// attributes/access for Everyone on the directory itself; metadata probes
/// inside it then fail, and drop removes the deny ACE. Unlike
/// [`unreadable_dir`], traversal is not denied, so the exact probe error
/// kind may vary by platform; callers should derive expectations from a
/// native probe when it matters.
pub(crate) fn inaccessible_dir(path: &Path) -> RestoreGuard {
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
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg("*S-1-1-0:(R)")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "icacls deny failed for {}",
            path.display()
        );
        RestoreGuard {
            restore: RestoreAction::Acl(path.to_path_buf()),
        }
    }
}

/// Make `path` undeletable and return a guard restoring deletion on drop.
///
/// On Unix the parent directory is locked to mode `0o555` so removing the
/// file fails; the captured permissions are restored on drop. On Windows the
/// file is held open with `FILE_SHARE_READ | FILE_SHARE_WRITE` but without
/// `FILE_SHARE_DELETE`, so reads and copies succeed while deletion fails;
/// dropping the guard closes the handle.
pub(crate) fn undeletable_file(path: &Path) -> RestoreGuard {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let parent = path.parent().unwrap();
        let mode = std::fs::metadata(parent).unwrap().permissions().mode();
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        RestoreGuard {
            path: parent.to_path_buf(),
            mode,
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_WRITE: u32 = 0x2;
        // Without FILE_SHARE_DELETE any open requesting delete access
        // (including `fs::remove_file`) fails while the handle is held.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)
            .unwrap();
        RestoreGuard {
            restore: RestoreAction::File(file),
        }
    }
}

/// Block syncing of `path` while keeping child removal possible, and return
/// a guard restoring access on drop.
///
/// On Unix the directory is locked to mode `0o333`: removal inside still
/// succeeds, but `sync_dir`'s read-only open of the directory fails. On
/// Windows an `icacls` deny ACE blocks write access for Everyone, so
/// `sync_dir`'s `GENERIC_WRITE` directory open fails while removal of
/// existing children succeeds; drop removes the deny ACE.
pub(crate) fn sync_blocked_dir(path: &Path) -> RestoreGuard {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o333)).unwrap();
        RestoreGuard {
            path: path.to_path_buf(),
            mode,
        }
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg("*S-1-1-0:(W)")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "icacls deny failed for {}",
            path.display()
        );
        RestoreGuard {
            restore: RestoreAction::Acl(path.to_path_buf()),
        }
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
        match &self.restore {
            RestoreAction::Acl(path) => {
                let _ = std::process::Command::new("icacls")
                    .arg(path)
                    .arg("/remove:d")
                    .arg("*S-1-1-0")
                    .status();
            }
            RestoreAction::File(_) => {
                // Dropping the held File closes the handle and releases the
                // delete block; nothing else to restore.
            }
        }
    }
}
