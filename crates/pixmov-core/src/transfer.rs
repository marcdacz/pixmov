//! Name-collision handling and case-sensitivity probing for transfers.

use std::collections::HashSet;
use std::fs;
use std::fs::{File, FileTimes};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::duplicate::hash_file;
use crate::platform_path::{path_from_bytes, path_to_bytes};
use crate::report::IndexDiagnostics;
use crate::scan::DestinationEntry;
use crate::scan::{signature_of_regular_file, FileSignature};

/// Errors that can occur while preparing or publishing a transfer.
#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    /// The source file changed between hashing and copying.
    #[error("Source file changed during copy: {0}")]
    SourceChanged(String),
    /// The publication target already exists.
    #[error("Target path already exists: {0}")]
    TargetExists(String),
    /// The parent directory of the target is unsafe (e.g. a symlink).
    #[error("Unsafe target parent path: {0}")]
    UnsafeTargetParent(String),
    /// The staged copy does not match the verified source digest.
    #[error("Staged copy verification failed for {0}")]
    StagedVerificationMismatch(String),
    /// The platform cannot guarantee atomic no-clobber publication.
    #[error("Atomic no-clobber publication is unsupported: {0}")]
    PublishUnsupported(String),
    /// Underlying filesystem error.
    #[error("I/O error: {0}")]
    Io(String),
}

/// Result of a verified copy: the file's SHA-256 digest and size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyResult {
    /// SHA-256 digest of the copied file.
    pub digest: [u8; 32],
    /// Size of the copied file in bytes.
    pub size_bytes: u64,
}

/// Build a collision-avoiding sibling name for `relative`.
///
/// The file name is split on the last `.` into stem and extension. With an
/// extension the result is `<stem>__<n>.<ext>`; without one it is
/// `<stem>__<n>`. The suffix is applied to the file name only; parent
/// directories are preserved. The result is normalized to portable
/// forward-slash separators (on Windows the path rewrite turns backslash
/// joins into `/`; on Unix it is a no-op).
pub fn with_collision_suffix(relative: &Path, n: u32) -> PathBuf {
    let name = relative
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_string(), Some(ext)),
        None => (name.to_string(), None),
    };
    let new_name = match ext {
        Some(ext) => format!("{stem}__{n}.{ext}"),
        None => format!("{stem}__{n}"),
    };
    crate::platform_path::portable_relative_path(relative.with_file_name(new_name))
}

/// Probe whether the destination filesystem is case-insensitive.
///
/// For each known destination entry, flip the case of the first ASCII
/// alphabetic byte in its relative path and check whether a matching entry
/// exists at the destination. If any probe hits, the filesystem is
/// case-insensitive. If no probe is conclusive, fall back to `true` on macOS
/// (whose default APFS volumes are case-insensitive) and `false` elsewhere.
pub fn detect_case_insensitive(dest_root: &Path, entries: &[DestinationEntry]) -> bool {
    for entry in entries {
        // Flip the first ASCII alphabetic byte of the platform path bytes.
        // ASCII bytes are single-byte, self-synchronizing units in both the
        // Unix raw-byte and the Windows WTF-8 encodings, so flipping one is
        // safe and never corrupts a multi-byte sequence.
        let bytes = path_to_bytes(&entry.relative_path);
        if let Some(pos) = bytes.iter().position(|b| b.is_ascii_alphabetic()) {
            let mut flipped = bytes;
            flipped[pos] = if flipped[pos].is_ascii_uppercase() {
                flipped[pos].to_ascii_lowercase()
            } else {
                flipped[pos].to_ascii_uppercase()
            };
            let flipped = path_from_bytes(&flipped);
            if fs::symlink_metadata(dest_root.join(&flipped)).is_ok() {
                return true;
            }
        }
    }
    cfg!(target_os = "macos")
}

/// Tracks target names already chosen or already present on disk, so that
/// concurrent transfers in one run never claim the same target name.
#[derive(Debug)]
pub struct NameReservations {
    case_insensitive: bool,
    reserved: HashSet<PathBuf>,
}

impl NameReservations {
    /// Create an empty reservation set for a destination with the given
    /// case sensitivity.
    pub fn new(case_insensitive: bool) -> Self {
        Self {
            case_insensitive,
            reserved: HashSet::new(),
        }
    }

    /// Normalize a relative path for case-insensitive comparison.
    ///
    /// On Unix the raw path bytes are ASCII-lowercased byte-for-byte, which
    /// matches what case-insensitive Unix filesystems (such as default APFS
    /// volumes) fold. On Windows the path is lowercased per Unicode
    /// character instead, since Windows folds case per character; see the
    /// bounded limitation documented in that branch.
    fn key(&self, relative: &Path) -> PathBuf {
        if self.case_insensitive {
            #[cfg(unix)]
            {
                let lowered: Vec<u8> = path_to_bytes(relative)
                    .iter()
                    .map(|b| b.to_ascii_lowercase())
                    .collect();
                path_from_bytes(&lowered)
            }
            #[cfg(windows)]
            {
                // Windows file systems fold case per Unicode character, so
                // ASCII-byte lowercasing would miss non-ASCII names such as
                // "Ünïcode.jpg". Bounded limitation: `to_string_lossy` maps
                // unpaired-surrogate code units to U+FFFD, so two distinct
                // names that are lossy-equal could share a reservation key.
                // This only affects in-run reservation bookkeeping for
                // generated target names; the on-disk occupancy check in
                // `reserve_target` still uses the real candidate path.
                // Separators are preserved because the lossy string keeps
                // them and `PathBuf::from` reparses the same components.
                let lowered: String = relative
                    .to_string_lossy()
                    .chars()
                    .flat_map(|c| c.to_lowercase())
                    .collect();
                PathBuf::from(lowered)
            }
        } else {
            relative.to_path_buf()
        }
    }

    /// Reserve the first free target name at or below `wanted`.
    ///
    /// Tries `wanted` itself first, then `wanted__1`, `wanted__2`, ... until
    /// a name is both unused in this run and absent from the destination
    /// (checked with [`fs::symlink_metadata`], so directories and symlinks
    /// count as occupied). Returns the chosen relative path and records it
    /// as reserved.
    pub fn reserve_target(&mut self, dest_root: &Path, wanted: &Path) -> std::io::Result<PathBuf> {
        for n in 1..=u32::MAX {
            let candidate = if n == 1 {
                wanted.to_path_buf()
            } else {
                with_collision_suffix(wanted, n)
            };
            if self.reserved.contains(&self.key(&candidate)) {
                continue;
            }
            match fs::symlink_metadata(dest_root.join(&candidate)) {
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.reserved.insert(self.key(&candidate));
                    return Ok(candidate);
                }
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "no free collision suffix",
        ))
    }
}

/// Map a raw I/O error into a [`TransferError`].
fn io_transfer(e: io::Error) -> TransferError {
    TransferError::Io(e.to_string())
}

/// Validate that `relative` is a safe relative target path.
///
/// The path must be non-empty, every component must be [`Component::Normal`]
/// (no `..`, absolute prefixes, or root components), and the first component
/// must not be `.pixmov` (ASCII case-insensitive).
pub fn validate_relative_target(relative: &Path) -> Result<(), TransferError> {
    if relative.as_os_str().is_empty() {
        return Err(TransferError::UnsafeTargetParent(
            relative.display().to_string(),
        ));
    }
    for component in relative.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(TransferError::UnsafeTargetParent(
                relative.display().to_string(),
            ));
        }
    }
    if let Some(Component::Normal(name)) = relative.components().next() {
        // `as_encoded_bytes` yields the platform's lossless path bytes
        // (raw bytes on Unix, WTF-8 on Windows); ASCII bytes are identical
        // in both encodings, so the ASCII case-insensitive comparison is
        // unaffected.
        if name.as_encoded_bytes().eq_ignore_ascii_case(b".pixmov") {
            return Err(TransferError::UnsafeTargetParent(
                relative.display().to_string(),
            ));
        }
    }
    Ok(())
}

/// Create the parent directories of `relative` under `dest_root`, one
/// component at a time, rejecting symlinks.
///
/// Returns the deepest existing-or-created parent directory. Uses
/// [`fs::symlink_metadata`] per component so a symlinked intermediate
/// directory is rejected instead of followed.
pub fn prepare_target_parent(dest_root: &Path, relative: &Path) -> Result<PathBuf, TransferError> {
    validate_relative_target(relative)?;
    let mut cur = dest_root.to_path_buf();
    if let Some(parent) = relative.parent() {
        for component in parent.components() {
            cur.push(component);
            match fs::symlink_metadata(&cur) {
                Ok(meta) if meta.file_type().is_dir() && !meta.file_type().is_symlink() => {
                    continue;
                }
                Ok(_) => {
                    return Err(TransferError::UnsafeTargetParent(cur.display().to_string()));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&cur).map_err(io_transfer)?;
                }
                Err(e) => return Err(io_transfer(e)),
            }
        }
    }
    Ok(cur)
}

/// Validate that the existing parent directories of `relative` under
/// `dest_root` are real directories, without creating anything.
///
/// Stops at the first missing component: everything below it is assumed to
/// be created later by [`prepare_target_parent`].
pub fn validate_target_parent_existing(
    dest_root: &Path,
    relative: &Path,
) -> Result<(), TransferError> {
    validate_relative_target(relative)?;
    let mut cur = dest_root.to_path_buf();
    if let Some(parent) = relative.parent() {
        for component in parent.components() {
            cur.push(component);
            match fs::symlink_metadata(&cur) {
                Ok(meta) if meta.file_type().is_dir() && !meta.file_type().is_symlink() => {
                    continue;
                }
                Ok(_) => {
                    return Err(TransferError::UnsafeTargetParent(cur.display().to_string()));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(e) => return Err(io_transfer(e)),
            }
        }
    }
    Ok(())
}

/// Flush directory metadata for `path` to stable storage.
///
/// On Unix the directory is opened read-only and flushed with `sync_all`.
/// On Windows, opening a directory handle requires
/// `FILE_FLAG_BACKUP_SEMANTICS`, and `FlushFileBuffers` (which backs
/// `sync_all`) requires the handle to have `GENERIC_WRITE` access; the
/// directory is therefore opened for writing and flushed with `sync_all`.
pub fn sync_dir(path: &Path) -> Result<(), TransferError> {
    #[cfg(unix)]
    {
        fs::File::open(path)
            .and_then(|f| f.sync_all())
            .map_err(io_transfer)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        // `fs::File::open` cannot open directories on Windows; the
        // backup-semantics flag is required to obtain a directory handle.
        // `FlushFileBuffers` (backing `sync_all`) requires GENERIC_WRITE on
        // the handle, so the directory is opened for writing, not reading.
        fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .and_then(|f| f.sync_all())
            .map_err(io_transfer)
    }
}

/// Copy from `reader` to `writer` in 64 KiB chunks, hashing with BLAKE3 as
/// data flows through.
///
/// Returns the 32-byte digest and the number of bytes copied.
pub fn copy_source_to_writer<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
) -> io::Result<([u8; 32], u64)> {
    let mut buffer = [0u8; 64 * 1024];
    let mut hasher = blake3::Hasher::new();
    let mut count: u64 = 0;
    loop {
        match reader.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buffer[..n]);
                writer.write_all(&buffer[..n])?;
                count += n as u64;
            }
        }
    }
    Ok((*hasher.finalize().as_bytes(), count))
}

/// Re-hash a staged file and compare against the expected digest and size,
/// counting bytes read into `diagnostics`.
pub fn verify_staged_file(
    stage_path: &Path,
    expected_digest: &[u8; 32],
    expected_size: u64,
    diagnostics: &mut IndexDiagnostics,
) -> Result<(), TransferError> {
    let (digest, bytes) = hash_file(stage_path).map_err(io_transfer)?;
    diagnostics.copy_verify_bytes_read += bytes;
    if bytes != expected_size || digest != *expected_digest {
        return Err(TransferError::StagedVerificationMismatch(
            stage_path.display().to_string(),
        ));
    }
    Ok(())
}

/// Publish a staged file onto `target_path` without clobbering an existing
/// target.
///
/// Fails with [`TransferError::TargetExists`] if the target is already
/// present, and with [`TransferError::PublishUnsupported`] on Windows where
/// the operation cannot guarantee no-clobber publication.
///
/// On Unix the staged file is hard-linked onto the target, which is atomic
/// and fails if the target already exists. Filesystems without hard-link
/// support (for example FAT32 and exFAT volumes, and some network shares)
/// fall back to [`publish_by_exclusive_copy`]: an exclusive-create verified
/// copy that preserves no-clobber, but the target content is visible while
/// the copy runs and a crash mid-copy can leave a partial target (errors
/// detected by Pixmov remove it). On Windows a hard link is tried first and,
/// when the volume does not support hard links, a same-volume `MoveFileExW`
/// move without `MOVEFILE_REPLACE_EXISTING` is used instead. No path ever
/// replaces an existing target, and no path deletes the staged file; staging
/// cleanup stays with the caller.
pub fn publish_no_clobber(stage_path: &Path, target_path: &Path) -> Result<(), TransferError> {
    #[cfg(unix)]
    {
        match fs::hard_link(stage_path, target_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(TransferError::TargetExists(
                target_path.display().to_string(),
            )),
            // Hard links are unavailable on some filesystems (for example
            // FAT32 and exFAT volumes, and some network shares; macOS
            // reports EPERM, ENOTSUP and Linux EOPNOTSUPP here). Fall back
            // to an exclusive-create verified copy, which keeps the
            // no-clobber guarantee at the cost of atomic visibility.
            Err(e)
                if matches!(e.raw_os_error(), Some(1) | Some(45) | Some(95))
                    || e.kind() == io::ErrorKind::Unsupported =>
            {
                publish_by_exclusive_copy(stage_path, target_path)
            }
            Err(e) => Err(io_transfer(e)),
        }
    }
    #[cfg(windows)]
    {
        match fs::hard_link(stage_path, target_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(TransferError::TargetExists(
                target_path.display().to_string(),
            )),
            // Hard links are unavailable on some volumes (for example FAT or
            // exFAT, or some network shares). Fall back to a same-volume
            // move that refuses to replace an existing target.
            Err(_) => move_file_ex_no_replace(stage_path, target_path),
        }
    }
}

/// Publish a staged file onto `target_path` by exclusive-create verified
/// copy.
///
/// This is the fallback for filesystems without hard-link support (for
/// example FAT32 and exFAT volumes on Unix). The target is claimed
/// atomically with `create_new`, so an existing target is never replaced;
/// the staged bytes are then copied into the target, the target's modified
/// time is set from the staged file, and the copied content is verified by
/// re-hashing the target. Unlike a hard link or a same-volume move, the
/// target content is visible while the copy runs and a crash mid-copy can
/// leave a partial target; errors detected here remove the partial target
/// so none remains. The staged file is only read and left untouched;
/// staging cleanup stays with the caller, matching the hard-link contract.
// Only the Unix publication path calls this; the Windows path uses
// `move_file_ex_no_replace` instead, so silence the dead-code lint there
// while the unit tests still exercise it on every platform.
#[cfg_attr(windows, allow(dead_code))]
fn publish_by_exclusive_copy(stage_path: &Path, target_path: &Path) -> Result<(), TransferError> {
    // Read the staged file's metadata and open it for reading first, so a
    // missing or unreadable stage fails before the target is created.
    let stage_meta = fs::metadata(stage_path).map_err(io_transfer)?;
    let modified = stage_meta.modified().ok();
    let mut stage = File::open(stage_path).map_err(io_transfer)?;

    // Atomic no-clobber claim: `create_new` fails if the target exists.
    let mut target = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target_path)
        .map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                TransferError::TargetExists(target_path.display().to_string())
            } else {
                io_transfer(e)
            }
        })?;

    // Copy the staged bytes, preserve the staged modified time, and flush
    // everything to stable storage before verifying the result.
    let copy_result = (|| -> Result<([u8; 32], u64), TransferError> {
        let (digest, size) = copy_source_to_writer(&mut stage, &mut target).map_err(io_transfer)?;
        if let Some(modified) = modified {
            target
                .set_times(FileTimes::new().set_modified(modified))
                .map_err(io_transfer)?;
        }
        target.flush().map_err(io_transfer)?;
        target.sync_all().map_err(io_transfer)?;
        Ok((digest, size))
    })();
    // Release the write handle before re-reading the target for verification.
    drop(target);

    // Any error after the target was created must remove the partial target;
    // the original error is returned regardless of whether cleanup succeeds.
    let result = match copy_result {
        Ok((digest, size)) => {
            let (verified_digest, verified_size) = hash_file(target_path).map_err(io_transfer)?;
            if verified_digest != digest || verified_size != size {
                Err(TransferError::StagedVerificationMismatch(
                    target_path.display().to_string(),
                ))
            } else {
                Ok(())
            }
        }
        Err(e) => Err(e),
    };
    if result.is_err() {
        let _ = fs::remove_file(target_path);
    }
    result
}

/// Move `stage_path` onto `target_path` with `MoveFileExW`, never replacing
/// an existing target.
///
/// The flags argument is `0`, so `MOVEFILE_REPLACE_EXISTING` is not set and
/// an existing target makes the call fail with `ERROR_ALREADY_EXISTS`
/// instead of being overwritten.
#[cfg(windows)]
fn move_file_ex_no_replace(stage_path: &Path, target_path: &Path) -> Result<(), TransferError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    // MoveFileExW takes null-terminated wide strings.
    let src: Vec<u16> = stage_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst: Vec<u16> = target_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) };
    if ok != 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        // ERROR_ALREADY_EXISTS: the target appeared between the failed hard
        // link and this move. Never overwrite it.
        Some(183) => Err(TransferError::TargetExists(
            target_path.display().to_string(),
        )),
        // ERROR_INVALID_FUNCTION (1), ERROR_ACCESS_DENIED (5),
        // ERROR_NOT_SUPPORTED (50) and ERROR_INVALID_PARAMETER (87) mean
        // this filesystem cannot guarantee no-clobber publication here.
        // Fail closed with PublishUnsupported rather than risk an unsafe
        // retry; a permission denial is treated the same way because the
        // operation cannot be completed or proven safe.
        Some(1) | Some(5) | Some(50) | Some(87) => {
            Err(TransferError::PublishUnsupported(e.to_string()))
        }
        _ => Err(io_transfer(e)),
    }
}

/// Copy `source_path` to a staged temporary file inside `target_parent`,
/// verify the staged copy, then publish it onto `target_path` atomically
/// without clobbering an existing target.
///
/// This is the staged variant: it writes to a `.pixmov-stage-*` temp file
/// first and publishes afterwards. Its in-place sibling
/// [`copy_file_verified_inplace`] skips staging and writes directly onto
/// the target with an exclusive create.
///
/// The source signature is checked before reading and again after copying;
/// if it changed, the copy is aborted with [`TransferError::SourceChanged`]
/// and the staging file is removed. When `preflight_digest` is given, the
/// digest observed during the copy must also match it. On success the source
/// modification time is preserved and the target parent is synced. Any error
/// before publication leaves the target untouched and removes the staging
/// file.
pub fn copy_file_verified(
    source_path: &Path,
    target_parent: &Path,
    target_path: &Path,
    source_signature: &FileSignature,
    preflight_digest: Option<&[u8; 32]>,
    diagnostics: &mut IndexDiagnostics,
) -> Result<CopyResult, TransferError> {
    match signature_of_regular_file(source_path) {
        Ok(sig) if sig == *source_signature => {}
        Ok(_) => {
            return Err(TransferError::SourceChanged(
                source_path.display().to_string(),
            ));
        }
        Err(e) => return Err(io_transfer(e)),
    }

    let mut stage = tempfile::Builder::new()
        .prefix(".pixmov-stage-")
        .suffix(".tmp")
        .tempfile_in(target_parent)
        .map_err(io_transfer)?;

    let mut src = File::open(source_path).map_err(io_transfer)?;
    let (digest, size) =
        copy_source_to_writer(&mut src, stage.as_file_mut()).map_err(io_transfer)?;

    match signature_of_regular_file(source_path) {
        Ok(sig) if sig == *source_signature => {}
        Ok(_) => {
            return Err(TransferError::SourceChanged(
                source_path.display().to_string(),
            ));
        }
        Err(e) => return Err(io_transfer(e)),
    }
    if let Some(pre) = preflight_digest {
        if pre != &digest {
            return Err(TransferError::SourceChanged(format!(
                "{} (preflight digest mismatch)",
                source_path.display()
            )));
        }
    }

    if let Some(t) = source_signature.modified_system_time() {
        stage
            .as_file()
            .set_times(FileTimes::new().set_modified(t))
            .map_err(io_transfer)?;
    }

    stage.as_file_mut().flush().map_err(io_transfer)?;
    stage.as_file().sync_all().map_err(io_transfer)?;

    verify_staged_file(stage.path(), &digest, size, diagnostics)?;
    publish_no_clobber(stage.path(), target_path)?;
    // Removing the staged file completes publication. On Unix the target is
    // a hard link or an exclusive-create copy, so the stage entry still
    // exists here and `close()` removes it. On Windows the `MoveFileExW`
    // fallback moves the stage file onto the target, so the stage path is
    // already gone and `close()` reports NotFound, which is the expected
    // outcome of a successful move.
    match stage.close() {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_transfer(e)),
    }
    sync_dir(target_parent)?;

    Ok(CopyResult {
        digest,
        size_bytes: size,
    })
}

/// Copy `source_path` directly onto `target_path` in place, verifying the
/// result by re-hashing the target.
///
/// This is the in-place sibling of [`copy_file_verified`]: no staging temp
/// file is written and there is no hard-link or rename publication. The
/// target is claimed atomically with an exclusive create, so an existing
/// target is never replaced ([`TransferError::TargetExists`]). The source
/// bytes are then copied straight into the target, the source modification
/// time is preserved, and the copied content is verified by re-hashing the
/// target, counting the bytes read into `diagnostics`.
///
/// The source signature is checked before reading and again after copying;
/// if it changed, the copy is aborted with [`TransferError::SourceChanged`].
/// When `preflight_digest` is given, the digest observed during the copy
/// must also match it. Any error during the write or verify phase after the
/// target was created removes the partial target, so no partial file remains
/// and the source is never touched. On success the target parent is synced;
/// a `sync_dir` failure here behaves like the staged copy's, leaving the
/// verified target in place.
pub fn copy_file_verified_inplace(
    source_path: &Path,
    target_parent: &Path,
    target_path: &Path,
    source_signature: &FileSignature,
    preflight_digest: Option<&[u8; 32]>,
    diagnostics: &mut IndexDiagnostics,
) -> Result<CopyResult, TransferError> {
    match signature_of_regular_file(source_path) {
        Ok(sig) if sig == *source_signature => {}
        Ok(_) => {
            return Err(TransferError::SourceChanged(
                source_path.display().to_string(),
            ));
        }
        Err(e) => return Err(io_transfer(e)),
    }

    // Atomic no-clobber claim: `create_new` fails if the target exists.
    let mut target = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target_path)
        .map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                TransferError::TargetExists(target_path.display().to_string())
            } else {
                io_transfer(e)
            }
        })?;

    // Copy the source bytes, re-check the source signature, preserve the
    // source modified time, and flush everything to stable storage.
    let copy_result = (|| -> Result<([u8; 32], u64), TransferError> {
        let mut src = File::open(source_path).map_err(io_transfer)?;
        let (digest, size) = copy_source_to_writer(&mut src, &mut target).map_err(io_transfer)?;

        match signature_of_regular_file(source_path) {
            Ok(sig) if sig == *source_signature => {}
            Ok(_) => {
                return Err(TransferError::SourceChanged(
                    source_path.display().to_string(),
                ));
            }
            Err(e) => return Err(io_transfer(e)),
        }
        if let Some(pre) = preflight_digest {
            if pre != &digest {
                return Err(TransferError::SourceChanged(format!(
                    "{} (preflight digest mismatch)",
                    source_path.display()
                )));
            }
        }

        if let Some(t) = source_signature.modified_system_time() {
            target
                .set_times(FileTimes::new().set_modified(t))
                .map_err(io_transfer)?;
        }

        target.flush().map_err(io_transfer)?;
        target.sync_all().map_err(io_transfer)?;
        Ok((digest, size))
    })();
    // Release the write handle before re-reading the target for verification.
    drop(target);

    // Verify by re-hashing the target and comparing against the copy result.
    let result = match copy_result {
        Ok((digest, size)) => {
            let (actual_digest, actual_size) = hash_file(target_path).map_err(io_transfer)?;
            diagnostics.copy_verify_bytes_read += actual_size;
            if actual_size != size || actual_digest != digest {
                Err(TransferError::StagedVerificationMismatch(
                    target_path.display().to_string(),
                ))
            } else {
                Ok((digest, size))
            }
        }
        Err(e) => Err(e),
    };
    // Any error after the target was created must remove the partial target;
    // the original error is returned regardless of whether cleanup succeeds.
    if result.is_err() {
        let _ = fs::remove_file(target_path);
    }
    let (digest, size) = result?;
    sync_dir(target_parent)?;

    Ok(CopyResult {
        digest,
        size_bytes: size,
    })
}

#[cfg(test)]
mod tests_names {
    use super::*;
    use crate::scan::{DestinationEntry, FileSignature};

    /// Create a file symlink at `dst` pointing to `src`.
    ///
    /// Unix has a single `symlink` entry point for files and directories;
    /// Windows splits symlink creation into the typed `symlink_file` and
    /// `symlink_dir` calls. Windows symlink creation requires
    /// `SeCreateSymbolicLinkPrivilege` or Developer Mode; GitHub-hosted
    /// Windows runners run as administrators with UAC disabled, so the
    /// privilege is held there.
    #[cfg(unix)]
    fn symlink_file(src: &Path, dst: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(src, dst)
    }
    #[cfg(windows)]
    fn symlink_file(src: &Path, dst: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_file(src, dst)
    }

    /// Create a directory symlink at `dst` pointing to the `src` directory.
    #[cfg(unix)]
    fn symlink_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(src, dst)
    }
    #[cfg(windows)]
    fn symlink_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_dir(src, dst)
    }

    #[test]
    fn collision_suffixes() {
        assert_eq!(
            with_collision_suffix(Path::new("2012/09/name.jpg"), 2),
            Path::new("2012/09/name__2.jpg")
        );
        assert_eq!(
            with_collision_suffix(Path::new("folder/a.tar.gz"), 3),
            Path::new("folder/a.tar__3.gz")
        );
        assert_eq!(
            with_collision_suffix(Path::new("noext"), 2),
            Path::new("noext__2")
        );
        // Nested collision targets keep exact forward-slash separators in
        // their platform bytes on every platform: portable_relative_path
        // rewrites Windows backslash joins to `/`, and Unix bytes are
        // already slash-separated and unchanged by the rewrite.
        let nested = with_collision_suffix(Path::new("2012/09/name.jpg"), 2);
        assert_eq!(path_to_bytes(&nested), b"2012/09/name__2.jpg".to_vec());
        assert!(!path_to_bytes(&nested).contains(&b'\\'));
        let nested_tar = with_collision_suffix(Path::new("folder/a.tar.gz"), 3);
        assert_eq!(path_to_bytes(&nested_tar), b"folder/a.tar__3.gz".to_vec());
        assert!(!path_to_bytes(&nested_tar).contains(&b'\\'));
    }

    #[test]
    fn case_sensitivity_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        fs::write(dest.join("a.jpg"), b"x").unwrap();
        let entries = vec![DestinationEntry {
            relative_path: "a.jpg".into(),
            signature: FileSignature {
                size_bytes: 1,
                device_id: 1,
                file_id: 2,
                mtime_sec: 0,
                mtime_nsec: 0,
                ctime_sec: 0,
                ctime_nsec: 0,
            },
        }];
        // Derive the expectation from the actual temp filesystem instead of
        // assuming a platform default: the probe flips the first ASCII
        // alphabetic byte of "a.jpg" and checks whether "A.jpg" exists. A
        // case-insensitive filesystem matches the file just written (true);
        // a case-sensitive filesystem does not (false).
        let expected = fs::symlink_metadata(dest.join("A.jpg")).is_ok();
        assert_eq!(detect_case_insensitive(dest, &entries), expected);
        assert_eq!(
            detect_case_insensitive(dest, &[]),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn reservations_choose_smallest_free_and_respect_case() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        fs::write(dest.join("a.jpg"), b"x").unwrap();
        fs::create_dir(dest.join("d.jpg")).unwrap();
        fs::write(dest.join("b.jpg"), b"x").unwrap();
        fs::write(dest.join("b__2.jpg"), b"x").unwrap();
        // Symlinks count as occupied on every platform.
        symlink_file(&dest.join("a.jpg"), &dest.join("link.jpg")).unwrap();

        let mut r = NameReservations::new(true);
        assert_eq!(
            r.reserve_target(dest, Path::new("a.jpg")).unwrap(),
            Path::new("a__2.jpg")
        );
        assert_eq!(
            r.reserve_target(dest, Path::new("a.jpg")).unwrap(),
            Path::new("a__3.jpg")
        );
        assert_eq!(
            r.reserve_target(dest, Path::new("b.jpg")).unwrap(),
            Path::new("b__3.jpg")
        );
        assert_eq!(
            r.reserve_target(dest, Path::new("link.jpg")).unwrap(),
            Path::new("link__2.jpg")
        );
        assert_eq!(
            r.reserve_target(dest, Path::new("C.jpg")).unwrap(),
            Path::new("C.jpg")
        );
        assert_eq!(
            r.reserve_target(dest, Path::new("c.jpg")).unwrap(),
            Path::new("c__2.jpg")
        );

        let mut r2 = NameReservations::new(false);
        assert_eq!(
            r2.reserve_target(dest, Path::new("C.jpg")).unwrap(),
            Path::new("C.jpg")
        );
        assert_eq!(
            r2.reserve_target(dest, Path::new("c.jpg")).unwrap(),
            Path::new("c.jpg")
        );
    }

    #[test]
    fn relative_target_validation() {
        assert!(validate_relative_target(Path::new("2012/09/a.jpg")).is_ok());
        for bad in [
            "",
            "../x.jpg",
            "/abs/x.jpg",
            ".pixmov/x.jpg",
            ".PIXMOV/x.jpg",
        ] {
            assert!(matches!(
                validate_relative_target(Path::new(bad)),
                Err(TransferError::UnsafeTargetParent(_))
            ));
        }
    }

    #[test]
    fn prepare_and_validate_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let parent = prepare_target_parent(dest, Path::new("a/b/c.jpg")).unwrap();
        assert_eq!(parent, dest.join("a").join("b"));
        assert!(dest.join("a").join("b").is_dir());

        fs::write(dest.join("f"), b"x").unwrap();
        assert!(matches!(
            prepare_target_parent(dest, Path::new("f/x.jpg")),
            Err(TransferError::UnsafeTargetParent(_))
        ));
        // Symlinked intermediate directories are rejected on every platform.
        symlink_dir(&dest.join("a"), &dest.join("link")).unwrap();
        assert!(matches!(
            prepare_target_parent(dest, Path::new("link/x.jpg")),
            Err(TransferError::UnsafeTargetParent(_))
        ));

        assert!(validate_target_parent_existing(dest, Path::new("missing/dir/c.jpg")).is_ok());
        assert!(!dest.join("missing").exists());
        assert!(validate_target_parent_existing(dest, Path::new("a/b/c.jpg")).is_ok());
        assert!(matches!(
            validate_target_parent_existing(dest, Path::new("f/x.jpg")),
            Err(TransferError::UnsafeTargetParent(_))
        ));
        assert!(matches!(
            validate_target_parent_existing(dest, Path::new("link/x.jpg")),
            Err(TransferError::UnsafeTargetParent(_))
        ));
    }
}

#[cfg(test)]
mod tests_primitives {
    use super::*;
    use std::io::ErrorKind;

    struct ChunkReader {
        data: Vec<u8>,
        pos: usize,
        interrupted: bool,
    }
    struct ShortWriter {
        out: Vec<u8>,
    }
    struct FailingWriter {
        written: usize,
        out: Vec<u8>,
    }
    struct FailingReader;

    impl Read for ChunkReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(io::Error::new(ErrorKind::Interrupted, "once"));
            }
            let n = (self.data.len() - self.pos).min(5).min(buf.len());
            if n == 0 {
                return Ok(0);
            }
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl Write for ShortWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = buf.len().min(3);
            self.out.extend_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Write for FailingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = buf.len().min(4usize.saturating_sub(self.written));
            if n == 0 {
                return Err(io::Error::other("write failed"));
            }
            self.out.extend_from_slice(&buf[..n]);
            self.written += n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read failed"))
        }
    }

    #[test]
    fn copy_writer_handles_short_reads_and_interrupt() {
        let data = b"abcdefghijklmnopqrstuvwxyz";
        let mut reader = ChunkReader {
            data: data.to_vec(),
            pos: 0,
            interrupted: false,
        };
        let mut writer = ShortWriter { out: Vec::new() };
        let (digest, size) = copy_source_to_writer(&mut reader, &mut writer).unwrap();
        assert_eq!(size, 26);
        assert_eq!(digest, *blake3::hash(data).as_bytes());
        assert_eq!(writer.out, data);
    }

    #[test]
    fn copy_writer_returns_read_error() {
        let mut fr = FailingReader;
        let mut writer = ShortWriter { out: Vec::new() };
        let err = copy_source_to_writer(&mut fr, &mut writer).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Other);
        assert_eq!(err.to_string(), "read failed");
        assert!(writer.out.is_empty());
    }

    #[test]
    fn copy_writer_stops_after_partial_write_failure() {
        let data = b"abcdefghijklmnopqrstuvwxyz";
        let mut reader = ChunkReader {
            data: data.to_vec(),
            pos: 0,
            interrupted: false,
        };
        let mut fw = FailingWriter {
            written: 0,
            out: Vec::new(),
        };
        let err = copy_source_to_writer(&mut reader, &mut fw).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Other);
        assert_eq!(err.to_string(), "write failed");
        assert_eq!(fw.out, b"abcd");
        assert_eq!(fw.written, 4);
    }

    #[test]
    fn verify_staged_file_ok_mismatch_and_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("staged.bin");
        fs::write(&f, b"hello").unwrap();
        let d = *blake3::hash(b"hello").as_bytes();
        let mut diag = IndexDiagnostics::default();
        assert!(verify_staged_file(&f, &d, 5, &mut diag).is_ok());
        assert_eq!(diag.copy_verify_bytes_read, 5);
        let e = verify_staged_file(&f, &[0u8; 32], 5, &mut diag).unwrap_err();
        assert!(matches!(e, TransferError::StagedVerificationMismatch(_)));
        let e = verify_staged_file(&f, &d, 4, &mut diag).unwrap_err();
        assert!(matches!(e, TransferError::StagedVerificationMismatch(_)));
        assert_eq!(diag.copy_verify_bytes_read, 15);
        let e = verify_staged_file(&tmp.path().join("missing"), &d, 5, &mut diag).unwrap_err();
        assert!(matches!(e, TransferError::Io(_)));
    }

    #[test]
    fn publish_no_clobber_no_replace() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let stage1 = dir.join("stage1");
        fs::write(&stage1, b"data").unwrap();
        let target = dir.join("target.jpg");
        assert!(publish_no_clobber(&stage1, &target).is_ok());
        assert_eq!(fs::read(&target).unwrap(), b"data");
        // The target is a hard link, so the stage file remains in place.
        // Windows also hard-links successfully on normal NTFS volumes; the
        // MoveFileExW fallback only applies to volumes without hard-link
        // support (documented fallback semantics, not the path under test
        // here), so the stage presence assertion is active everywhere.
        assert!(stage1.exists());

        let stage2 = dir.join("stage2");
        fs::write(&stage2, b"other").unwrap();
        let e = publish_no_clobber(&stage2, &target).unwrap_err();
        assert!(matches!(e, TransferError::TargetExists(_)));
        assert_eq!(fs::read(&target).unwrap(), b"data");

        // A missing source fails on both platforms without touching the
        // target directory: Unix maps ENOENT to Io, Windows maps the failed
        // hard link and MoveFileExW fallback (ERROR_FILE_NOT_FOUND) to Io.
        let e = publish_no_clobber(&dir.join("nope"), &dir.join("new.jpg")).unwrap_err();
        assert!(matches!(e, TransferError::Io(_)));
        assert!(!dir.join("new.jpg").exists());
    }

    #[test]
    fn publish_by_exclusive_copy_no_replace_and_preserves_mtime() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let stage = dir.join("stage.bin");
        let target = dir.join("target.bin");
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&stage)
            .unwrap();
        f.write_all(b"payload").unwrap();
        f.flush().unwrap();
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_400_000_000);
        f.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        drop(f);

        publish_by_exclusive_copy(&stage, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"payload");
        // The stage file is only read, so it remains in place and cleanup
        // stays with the caller, matching the hard-link contract.
        assert!(stage.exists());
        assert_eq!(fs::read(&stage).unwrap(), b"payload");
        assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), modified);

        // An existing target is never replaced, even with different content.
        let stage2 = dir.join("stage2.bin");
        fs::write(&stage2, b"other").unwrap();
        let e = publish_by_exclusive_copy(&stage2, &target).unwrap_err();
        assert!(matches!(e, TransferError::TargetExists(_)));
        assert_eq!(fs::read(&target).unwrap(), b"payload");
        assert!(stage2.exists());

        // A missing stage fails with an I/O error and never creates a target.
        let e =
            publish_by_exclusive_copy(&dir.join("missing.bin"), &dir.join("new.bin")).unwrap_err();
        assert!(matches!(e, TransferError::Io(_)));
        assert!(!dir.join("new.bin").exists());
    }

    #[test]
    fn sync_dir_ok_and_missing() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(sync_dir(tmp.path()).is_ok());
        let e = sync_dir(&tmp.path().join("missing")).unwrap_err();
        assert!(matches!(e, TransferError::Io(_)));
    }
}

#[cfg(test)]
mod tests_pipeline {
    use super::*;
    use crate::report::IndexDiagnostics;
    use crate::scan::{signature_of_regular_file, FileSignature};
    use tempfile::tempdir;

    fn dummy_sig() -> FileSignature {
        FileSignature {
            size_bytes: 1,
            device_id: 1,
            file_id: 2,
            mtime_sec: 0,
            mtime_nsec: 0,
            ctime_sec: 0,
            ctime_nsec: 0,
        }
    }

    fn dir_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn copy_publishes_verified_file_preserves_mtime_and_cleans_stage() {
        let tmp = tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dest = tmp.path().join("dest");
        fs::create_dir(&src_dir).unwrap();
        fs::create_dir(&dest).unwrap();
        let src = src_dir.join("pic.jpg");
        fs::write(&src, b"hello world").unwrap();
        let sig = signature_of_regular_file(&src).unwrap();
        let d = *blake3::hash(b"hello world").as_bytes();
        let parent = prepare_target_parent(&dest, Path::new("2012/pic.jpg")).unwrap();
        let target = parent.join("pic.jpg");
        let mut diag = IndexDiagnostics::default();
        let result = copy_file_verified(&src, &parent, &target, &sig, Some(&d), &mut diag).unwrap();
        assert_eq!(
            result,
            CopyResult {
                digest: d,
                size_bytes: 11
            }
        );
        assert_eq!(fs::read(&target).unwrap(), b"hello world");
        assert_eq!(
            fs::metadata(&target).unwrap().modified().unwrap(),
            sig.modified_system_time().unwrap()
        );
        assert_eq!(dir_names(&parent), vec!["pic.jpg".to_string()]);
        assert_eq!(diag.copy_verify_bytes_read, 11);
        assert_eq!(fs::read(&src).unwrap(), b"hello world");
    }

    #[test]
    fn preflight_digest_mismatch_fails_and_cleans_stage() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src.bin");
        let dest = tmp.path().join("dest");
        fs::write(&src, b"hello").unwrap();
        fs::create_dir(&dest).unwrap();
        let sig = signature_of_regular_file(&src).unwrap();
        let parent = prepare_target_parent(&dest, Path::new("out/x.bin")).unwrap();
        let target = parent.join("x.bin");
        let mut diag = IndexDiagnostics::default();
        let e = copy_file_verified(&src, &parent, &target, &sig, Some(&[0u8; 32]), &mut diag)
            .unwrap_err();
        assert!(matches!(e, TransferError::SourceChanged(_)));
        assert!(!target.exists());
        assert!(dir_names(&parent).is_empty());
        assert_eq!(fs::read(&src).unwrap(), b"hello");
    }

    #[test]
    fn existing_target_not_overwritten_and_stage_cleaned() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src.bin");
        let dest = tmp.path().join("dest");
        fs::write(&src, b"newdata").unwrap();
        fs::create_dir(&dest).unwrap();
        let sig = signature_of_regular_file(&src).unwrap();
        let parent = prepare_target_parent(&dest, Path::new("out/x.bin")).unwrap();
        let target = parent.join("x.bin");
        fs::write(&target, b"existing").unwrap();
        let d = *blake3::hash(b"newdata").as_bytes();
        let mut diag = IndexDiagnostics::default();
        let e = copy_file_verified(&src, &parent, &target, &sig, Some(&d), &mut diag).unwrap_err();
        assert!(matches!(e, TransferError::TargetExists(_)));
        assert_eq!(fs::read(&target).unwrap(), b"existing");
        assert_eq!(dir_names(&parent), vec!["x.bin".to_string()]);
    }

    #[test]
    fn changed_source_before_copy_fails() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src.bin");
        let dest = tmp.path().join("dest");
        fs::write(&src, b"aaaa").unwrap();
        fs::create_dir(&dest).unwrap();
        let sig = signature_of_regular_file(&src).unwrap();
        fs::write(&src, b"bbbb").unwrap();
        // Advance mtime so the rewritten source's signature differs
        // deterministically even on coarse timestamp filesystems.
        crate::test_support::advance_mtime(&src);
        let parent = prepare_target_parent(&dest, Path::new("out/x.bin")).unwrap();
        let target = parent.join("x.bin");
        let mut diag = IndexDiagnostics::default();
        let e = copy_file_verified(&src, &parent, &target, &sig, None, &mut diag).unwrap_err();
        assert!(matches!(e, TransferError::SourceChanged(_)));
        assert!(!target.exists());
        assert_eq!(fs::read(&src).unwrap(), b"bbbb");
    }

    #[test]
    fn missing_source_is_io_error() {
        let tmp = tempdir().unwrap();
        let dest = tmp.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let parent = prepare_target_parent(&dest, Path::new("out/x.bin")).unwrap();
        let target = parent.join("x.bin");
        let mut diag = IndexDiagnostics::default();
        let e = copy_file_verified(
            &tmp.path().join("missing.bin"),
            &parent,
            &target,
            &dummy_sig(),
            None,
            &mut diag,
        )
        .unwrap_err();
        assert!(matches!(e, TransferError::Io(_)));
    }

    #[test]
    fn copy_inplace_writes_directly_verifies_and_preserves_mtime() {
        let tmp = tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dest = tmp.path().join("dest");
        fs::create_dir(&src_dir).unwrap();
        fs::create_dir(&dest).unwrap();
        let src = src_dir.join("pic.jpg");
        fs::write(&src, b"hello world").unwrap();
        // Pin the source mtime so preservation is checked against a known
        // value; whole seconds survive coarse timestamp filesystems.
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_400_000_000);
        let f = fs::OpenOptions::new().write(true).open(&src).unwrap();
        f.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        drop(f);
        let sig = signature_of_regular_file(&src).unwrap();
        let d = *blake3::hash(b"hello world").as_bytes();
        let parent = prepare_target_parent(&dest, Path::new("2012/pic.jpg")).unwrap();
        let target = parent.join("pic.jpg");
        let mut diag = IndexDiagnostics::default();
        let result =
            copy_file_verified_inplace(&src, &parent, &target, &sig, Some(&d), &mut diag).unwrap();
        assert_eq!(
            result,
            CopyResult {
                digest: d,
                size_bytes: 11
            }
        );
        assert_eq!(fs::read(&target).unwrap(), b"hello world");
        assert_eq!(
            fs::metadata(&target).unwrap().modified().unwrap(),
            fs::metadata(&src).unwrap().modified().unwrap()
        );
        // No staging temp file is ever created: the parent holds only the
        // target, with no `.pixmov-stage-*` entry.
        assert_eq!(dir_names(&parent), vec!["pic.jpg".to_string()]);
        assert_eq!(diag.copy_verify_bytes_read, 11);
        assert_eq!(fs::read(&src).unwrap(), b"hello world");
    }

    #[test]
    fn copy_inplace_existing_target_not_overwritten() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src.bin");
        let dest = tmp.path().join("dest");
        fs::write(&src, b"newdata").unwrap();
        fs::create_dir(&dest).unwrap();
        let sig = signature_of_regular_file(&src).unwrap();
        let parent = prepare_target_parent(&dest, Path::new("out/x.bin")).unwrap();
        let target = parent.join("x.bin");
        fs::write(&target, b"existing").unwrap();
        let d = *blake3::hash(b"newdata").as_bytes();
        let mut diag = IndexDiagnostics::default();
        let e = copy_file_verified_inplace(&src, &parent, &target, &sig, Some(&d), &mut diag)
            .unwrap_err();
        assert!(matches!(e, TransferError::TargetExists(_)));
        assert_eq!(fs::read(&target).unwrap(), b"existing");
        assert_eq!(dir_names(&parent), vec!["x.bin".to_string()]);
    }

    #[test]
    fn copy_inplace_preflight_mismatch_removes_partial_target() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src.bin");
        let dest = tmp.path().join("dest");
        fs::write(&src, b"hello").unwrap();
        fs::create_dir(&dest).unwrap();
        let sig = signature_of_regular_file(&src).unwrap();
        let parent = prepare_target_parent(&dest, Path::new("out/x.bin")).unwrap();
        let target = parent.join("x.bin");
        let mut diag = IndexDiagnostics::default();
        let e =
            copy_file_verified_inplace(&src, &parent, &target, &sig, Some(&[0u8; 32]), &mut diag)
                .unwrap_err();
        assert!(matches!(e, TransferError::SourceChanged(_)));
        // The partial target created by the exclusive create is removed, so
        // the parent is left empty.
        assert!(!target.exists());
        assert!(dir_names(&parent).is_empty());
        assert_eq!(fs::read(&src).unwrap(), b"hello");
    }

    #[test]
    fn copy_inplace_changed_or_missing_source_errors_without_target() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src.bin");
        let dest = tmp.path().join("dest");
        fs::write(&src, b"aaaa").unwrap();
        fs::create_dir(&dest).unwrap();
        let sig = signature_of_regular_file(&src).unwrap();
        fs::write(&src, b"bbbb").unwrap();
        // Advance mtime so the rewritten source's signature differs
        // deterministically even on coarse timestamp filesystems.
        crate::test_support::advance_mtime(&src);
        let parent = prepare_target_parent(&dest, Path::new("out/x.bin")).unwrap();
        let target = parent.join("x.bin");
        let mut diag = IndexDiagnostics::default();
        let e =
            copy_file_verified_inplace(&src, &parent, &target, &sig, None, &mut diag).unwrap_err();
        assert!(matches!(e, TransferError::SourceChanged(_)));
        assert!(!target.exists());

        // A missing source fails the pre-copy signature check with an I/O
        // error and never creates a target.
        let e = copy_file_verified_inplace(
            &tmp.path().join("missing.bin"),
            &parent,
            &target,
            &dummy_sig(),
            None,
            &mut diag,
        )
        .unwrap_err();
        assert!(matches!(e, TransferError::Io(_)));
        assert!(!target.exists());
    }
}
