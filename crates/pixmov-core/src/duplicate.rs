//! Duplicate detection primitives: bounded-memory hashing and byte comparison.
//!
//! [`hash_file`] streams a file through BLAKE3 with a fixed 64 KiB stack
//! buffer, so memory use is independent of file size. [`compare_files`]
//! streams two files in lockstep and reports where they first differ.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use std::io::ErrorKind;
use std::path::Component;

use crate::index::Index;
use crate::index::IndexError;
use crate::report::IndexDiagnostics;
use crate::scan::signature_of_regular_file;
use crate::scan::FileSignature;

/// Size of the stack buffer used for streaming reads (64 KiB).
pub const HASH_BUFFER_SIZE: usize = 64 * 1024;

/// Synthetic device id marking virtual (planned dry-run) index entries.
pub const VIRTUAL_DEVICE_ID: u64 = u64::MAX;

/// Synthetic file id marking virtual (planned dry-run) index entries.
pub const VIRTUAL_FILE_ID: u64 = u64::MAX;

/// Build a synthetic [`FileSignature`] for a planned dry-run destination
/// entry. Virtual entries have no real filesystem identity, so their
/// timestamps are zero and their ids are the [`VIRTUAL_DEVICE_ID`] /
/// [`VIRTUAL_FILE_ID`] sentinels.
pub fn virtual_signature(size_bytes: u64) -> FileSignature {
    FileSignature {
        size_bytes,
        device_id: VIRTUAL_DEVICE_ID,
        file_id: VIRTUAL_FILE_ID,
        mtime_sec: 0,
        mtime_nsec: 0,
        ctime_sec: 0,
        ctime_nsec: 0,
    }
}

fn is_virtual_signature(sig: &FileSignature) -> bool {
    sig.device_id == VIRTUAL_DEVICE_ID && sig.file_id == VIRTUAL_FILE_ID
}

/// Result of a lockstep byte comparison of two files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteCompare {
    /// Whether the files were byte-for-byte identical.
    pub equal: bool,
    /// Bytes read from the source (including the differing chunk).
    pub source_bytes_read: u64,
    /// Bytes read from the destination (including the differing chunk).
    pub destination_bytes_read: u64,
}

/// Outcome of checking one candidate file against the destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplicateOutcome {
    /// A duplicate already exists at `existing`.
    Duplicate { existing: PathBuf },
    /// The file is unique; a preflight digest may have been computed.
    Unique { preflight_digest: Option<[u8; 32]> },
}

/// Errors that can occur during duplicate detection.
#[derive(Debug, thiserror::Error)]
pub enum DuplicateError {
    /// The source file changed while it was being hashed or compared.
    #[error("Source file changed during duplicate detection: {0}")]
    SourceChanged(String),
    /// A destination duplicate candidate changed during detection.
    #[error("Destination duplicate candidate changed during duplicate detection: {0}")]
    CandidateChanged(String),
    /// An I/O error occurred during duplicate detection.
    #[error("I/O error during duplicate detection: {0}")]
    Io(String),
    /// The index is unavailable or in an invalid state.
    #[error(transparent)]
    Index(#[from] IndexError),
}

/// Hash the entire contents of `path` with BLAKE3, streaming in 64 KiB chunks.
///
/// Memory use is bounded by [`HASH_BUFFER_SIZE`] regardless of file size.
/// Returns the 32-byte digest and the number of bytes hashed.
pub fn hash_file(path: &Path) -> io::Result<([u8; 32], u64)> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; HASH_BUFFER_SIZE];
    let mut count: u64 = 0;
    loop {
        let read = match file.read(&mut buffer) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        count += read as u64;
    }
    Ok((*hasher.finalize().as_bytes(), count))
}

/// Compare `source` and `destination` byte-for-byte in lockstep, streaming
/// 64 KiB chunks from each.
///
/// Reads a chunk from the source, then from the destination, each iteration
/// (retrying on [`io::ErrorKind::Interrupted`]). Returns as soon as the read
/// lengths differ (one file reached EOF before the other), the chunk contents
/// differ, or both files reach EOF together. The returned counts include the
/// bytes read up to and including the differing chunk. No hashing is done.
pub fn compare_files(source: &Path, destination: &Path) -> io::Result<ByteCompare> {
    let mut source_file = File::open(source)?;
    let mut destination_file = File::open(destination)?;
    let mut source_buffer = [0u8; HASH_BUFFER_SIZE];
    let mut destination_buffer = [0u8; HASH_BUFFER_SIZE];
    let mut source_bytes_read: u64 = 0;
    let mut destination_bytes_read: u64 = 0;
    loop {
        let source_read = match source_file.read(&mut source_buffer) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let destination_read = match destination_file.read(&mut destination_buffer) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        source_bytes_read += source_read as u64;
        destination_bytes_read += destination_read as u64;
        if source_read != destination_read {
            // One file reached EOF before the other.
            return Ok(ByteCompare {
                equal: false,
                source_bytes_read,
                destination_bytes_read,
            });
        }
        if source_read == 0 {
            // Both files reached EOF together.
            return Ok(ByteCompare {
                equal: true,
                source_bytes_read,
                destination_bytes_read,
            });
        }
        if source_buffer[..source_read] != destination_buffer[..destination_read] {
            return Ok(ByteCompare {
                equal: false,
                source_bytes_read,
                destination_bytes_read,
            });
        }
    }
}

/// Number of digests flushed to the index per transaction.
const DIGEST_BATCH: usize = 32;

fn io_err(e: std::io::Error) -> DuplicateError {
    DuplicateError::Io(e.to_string())
}

fn is_safe_relative(relative: &Path) -> bool {
    !relative.as_os_str().is_empty()
        && relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn check_source_unchanged(path: &Path, expected: &FileSignature) -> Result<(), DuplicateError> {
    match signature_of_regular_file(path) {
        Ok(sig) if sig == *expected => Ok(()),
        Ok(_) => Err(DuplicateError::SourceChanged(path.display().to_string())),
        Err(e) => Err(DuplicateError::Io(format!("{}: {}", path.display(), e))),
    }
}

fn candidate_signature(
    index: &mut Index,
    dest_root: &Path,
    relative: &Path,
) -> Result<Option<FileSignature>, DuplicateError> {
    let abs = dest_root.join(relative);
    match signature_of_regular_file(&abs) {
        Ok(sig) => Ok(Some(sig)),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            index.invalidate(relative, None)?;
            Ok(None)
        }
        Err(e) => Err(DuplicateError::Io(format!("{}: {}", abs.display(), e))),
    }
}

fn flush_pending(
    index: &mut Index,
    pending: &mut Vec<(PathBuf, FileSignature, [u8; 32])>,
) -> Result<(), DuplicateError> {
    if pending.is_empty() {
        return Ok(());
    }
    index.cache_digests_batch(pending)?;
    pending.clear();
    Ok(())
}

fn verify_candidate_match(
    source_path: &Path,
    source_signature: &FileSignature,
    candidate_abs: &Path,
    candidate_sig: &FileSignature,
    verify_duplicates: bool,
    diagnostics: &mut IndexDiagnostics,
) -> Result<bool, DuplicateError> {
    if verify_duplicates {
        check_source_unchanged(source_path, source_signature)?;
        let cmp = compare_files(source_path, candidate_abs).map_err(io_err)?;
        diagnostics.strict_compare_bytes_read += cmp.destination_bytes_read;
        check_source_unchanged(source_path, source_signature)?;
        let after = signature_of_regular_file(candidate_abs)
            .map_err(|e| DuplicateError::Io(format!("{}: {}", candidate_abs.display(), e)))?;
        if after != *candidate_sig {
            return Err(DuplicateError::CandidateChanged(
                candidate_abs.display().to_string(),
            ));
        }
        Ok(cmp.equal)
    } else {
        let after = signature_of_regular_file(candidate_abs)
            .map_err(|e| DuplicateError::Io(format!("{}: {}", candidate_abs.display(), e)))?;
        if after != *candidate_sig {
            return Err(DuplicateError::CandidateChanged(
                candidate_abs.display().to_string(),
            ));
        }
        check_source_unchanged(source_path, source_signature)?;
        Ok(true)
    }
}

/// Shared candidate match decision used by both discovery loops in
/// [`check_duplicate`]: when the candidate digest equals the source digest
/// and [`verify_candidate_match`] confirms the match, flush any pending
/// digest writes first so the caller's early duplicate return persists them.
/// Returns `Ok(false)` when the digests differ or strict verification finds
/// unequal bytes.
#[allow(clippy::too_many_arguments)]
fn candidate_matches_source(
    index: &mut Index,
    pending: &mut Vec<(PathBuf, FileSignature, [u8; 32])>,
    source_path: &Path,
    source_signature: &FileSignature,
    candidate_abs: &Path,
    candidate_sig: &FileSignature,
    candidate_digest: [u8; 32],
    source_digest: [u8; 32],
    verify_duplicates: bool,
    diagnostics: &mut IndexDiagnostics,
) -> Result<bool, DuplicateError> {
    if candidate_digest != source_digest {
        return Ok(false);
    }
    if verify_candidate_match(
        source_path,
        source_signature,
        candidate_abs,
        candidate_sig,
        verify_duplicates,
        diagnostics,
    )? {
        flush_pending(index, pending)?;
        return Ok(true);
    }
    Ok(false)
}

/// Check whether `source_path` duplicates any file already in the destination.
///
/// The size prefilter runs first: when no indexed file shares the source's
/// size, the source is reported unique without reading any bytes. Otherwise
/// the source is hashed twice (around the hash, guarded by
/// [`check_source_unchanged`]) and compared against indexed candidates,
/// first those with a cached digest matching the source, then those with no
/// cached digest at all. Newly computed digests are batched into the index
/// ([`DIGEST_BATCH`] at a time) under the candidates' current signatures.
///
/// When `verify_duplicates` is set, digest matches are confirmed with a
/// strict lockstep byte comparison ([`compare_files`]); otherwise a matching
/// digest plus stable signatures is accepted. Candidate files that change
/// during detection yield [`DuplicateError::CandidateChanged`], as does a
/// changed source ([`DuplicateError::SourceChanged`]). Files that vanish are
/// invalidated in the index and skipped.
pub fn check_duplicate(
    dest_root: &Path,
    source_path: &Path,
    source_signature: &FileSignature,
    index: &mut Index,
    verify_duplicates: bool,
    diagnostics: &mut IndexDiagnostics,
) -> Result<DuplicateOutcome, DuplicateError> {
    let size = source_signature.size_bytes;
    if !index.has_size(size)? {
        return Ok(DuplicateOutcome::Unique {
            preflight_digest: None,
        });
    }

    check_source_unchanged(source_path, source_signature)?;
    let (source_digest, bytes) = hash_file(source_path).map_err(io_err)?;
    diagnostics.source_hash_bytes_read += bytes;
    check_source_unchanged(source_path, source_signature)?;

    let mut pending: Vec<(PathBuf, FileSignature, [u8; 32])> = Vec::new();

    // Candidates with a cached digest equal to the source digest.
    for relative in index.paths_with_digest(size, &source_digest)? {
        if !is_safe_relative(&relative) {
            index.invalidate(&relative, None)?;
            continue;
        }
        let Some(row) = index.row_for_path(&relative)? else {
            continue;
        };
        // Virtual entries represent planned dry-run targets: no filesystem
        // validation or byte comparison is possible, so a digest match is
        // authoritative.
        if is_virtual_signature(&row.signature) {
            let Some(candidate_digest) = row.digest else {
                continue;
            };
            if candidate_digest == source_digest {
                flush_pending(index, &mut pending)?;
                return Ok(DuplicateOutcome::Duplicate { existing: relative });
            }
            continue;
        }
        let candidate_abs = dest_root.join(&relative);
        let Some(current_sig) = candidate_signature(index, dest_root, &relative)? else {
            continue;
        };
        let candidate_digest = if current_sig == row.signature {
            match row.digest {
                Some(d) => d,
                None => continue,
            }
        } else {
            // Candidate changed since inventory: invalidate and recompute
            // before accepting.
            check_source_unchanged(source_path, source_signature)?;
            let (digest, bytes) = hash_file(&candidate_abs).map_err(io_err)?;
            diagnostics.destination_hash_bytes_read += bytes;
            diagnostics.destination_digests_computed += 1;
            let after = signature_of_regular_file(&candidate_abs)
                .map_err(|e| DuplicateError::Io(format!("{}: {}", candidate_abs.display(), e)))?;
            if after != current_sig {
                return Err(DuplicateError::CandidateChanged(
                    candidate_abs.display().to_string(),
                ));
            }
            pending.push((relative.clone(), current_sig.clone(), digest));
            if pending.len() >= DIGEST_BATCH {
                flush_pending(index, &mut pending)?;
            }
            digest
        };
        if candidate_matches_source(
            index,
            &mut pending,
            source_path,
            source_signature,
            &candidate_abs,
            &current_sig,
            candidate_digest,
            source_digest,
            verify_duplicates,
            diagnostics,
        )? {
            return Ok(DuplicateOutcome::Duplicate { existing: relative });
        }
        // Strict compare unequal: not a duplicate after all.
    }

    // Candidates with no cached digest: hash them now.
    for relative in index.paths_uncached_for_size(size)? {
        if !is_safe_relative(&relative) {
            index.invalidate(&relative, None)?;
            continue;
        }
        let Some(row) = index.row_for_path(&relative)? else {
            continue;
        };
        if row.digest.is_some() {
            // Never hash known-different digests.
            continue;
        }
        let candidate_abs = dest_root.join(&relative);
        let Some(current_sig) = candidate_signature(index, dest_root, &relative)? else {
            continue;
        };
        check_source_unchanged(source_path, source_signature)?;
        let (candidate_digest, bytes) = hash_file(&candidate_abs).map_err(io_err)?;
        diagnostics.destination_hash_bytes_read += bytes;
        diagnostics.destination_digests_computed += 1;
        let after = signature_of_regular_file(&candidate_abs)
            .map_err(|e| DuplicateError::Io(format!("{}: {}", candidate_abs.display(), e)))?;
        if after != current_sig {
            return Err(DuplicateError::CandidateChanged(
                candidate_abs.display().to_string(),
            ));
        }
        pending.push((relative.clone(), current_sig.clone(), candidate_digest));
        if pending.len() >= DIGEST_BATCH {
            flush_pending(index, &mut pending)?;
        }
        if candidate_matches_source(
            index,
            &mut pending,
            source_path,
            source_signature,
            &candidate_abs,
            &current_sig,
            candidate_digest,
            source_digest,
            verify_duplicates,
            diagnostics,
        )? {
            return Ok(DuplicateOutcome::Duplicate { existing: relative });
        }
    }

    flush_pending(index, &mut pending)?;
    Ok(DuplicateOutcome::Unique {
        preflight_digest: Some(source_digest),
    })
}

#[cfg(test)]
mod tests_hash {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    fn write_file(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, data).unwrap();
        path
    }

    #[test]
    fn hash_file_streams_and_counts() {
        let dir = tempdir().unwrap();
        let path = write_file(dir.path(), "hello.txt", b"hello world");
        let (digest, bytes) = hash_file(&path).unwrap();
        assert_eq!(digest, *blake3::hash(b"hello world").as_bytes());
        assert_eq!(bytes, 11);

        let empty = write_file(dir.path(), "empty.txt", b"");
        let (digest, bytes) = hash_file(&empty).unwrap();
        assert_eq!(digest, *blake3::hash(b"").as_bytes());
        assert_eq!(bytes, 0);

        let missing = dir.path().join("missing.txt");
        assert!(hash_file(&missing).is_err());
    }

    #[test]
    fn hash_file_large_bounded() {
        let dir = tempdir().unwrap();
        let pattern = [1u8, 2, 3, 4, 5];
        let data: Vec<u8> = (0..200_000).map(|i| pattern[i % pattern.len()]).collect();
        let path = write_file(dir.path(), "large.bin", &data);
        let (digest, bytes) = hash_file(&path).unwrap();
        assert_eq!(digest, *blake3::hash(&data).as_bytes());
        assert_eq!(bytes, 200_000);
    }

    #[test]
    fn compare_files_equal_and_different() {
        let dir = tempdir().unwrap();
        let src = write_file(dir.path(), "src.bin", b"abcdef");

        let dst_same = write_file(dir.path(), "dst_same.bin", b"abcdef");
        let cmp = compare_files(&src, &dst_same).unwrap();
        assert!(cmp.equal);
        assert_eq!(cmp.source_bytes_read, 6);
        assert_eq!(cmp.destination_bytes_read, 6);

        let dst_diff = write_file(dir.path(), "dst_diff.bin", b"abcdeg");
        let cmp_diff = compare_files(&src, &dst_diff).unwrap();
        assert!(!cmp_diff.equal);
        assert_eq!(cmp_diff.source_bytes_read, 6);
        assert_eq!(cmp_diff.destination_bytes_read, 6);

        let dst_short = write_file(dir.path(), "dst_short.bin", b"abc");
        let cmp_short = compare_files(&src, &dst_short).unwrap();
        assert!(!cmp_short.equal);
        assert_eq!(cmp_short.source_bytes_read, 6);
        assert_eq!(cmp_short.destination_bytes_read, 3);

        let empty_src = write_file(dir.path(), "empty_src.bin", b"");
        let empty_dst = write_file(dir.path(), "empty_dst.bin", b"");
        let cmp_empty = compare_files(&empty_src, &empty_dst).unwrap();
        assert!(cmp_empty.equal);
        assert_eq!(cmp_empty.source_bytes_read, 0);
        assert_eq!(cmp_empty.destination_bytes_read, 0);

        let missing = dir.path().join("missing_src.bin");
        assert!(compare_files(&missing, &src).is_err());

        // Buffer-boundary cases: two full compare chunks plus a 17-byte tail.
        let b = HASH_BUFFER_SIZE;
        let n = 2 * b + 17;
        let pattern: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();

        // Equal files across buffer boundaries: the trailing chunk is read on
        // both sides, proving the comparison runs to EOF on both files.
        let boundary_src = write_file(dir.path(), "boundary_src.bin", &pattern);
        let boundary_dst = write_file(dir.path(), "boundary_dst.bin", &pattern);
        let cmp_boundary = compare_files(&boundary_src, &boundary_dst).unwrap();
        assert!(cmp_boundary.equal);
        assert_eq!(cmp_boundary.source_bytes_read, n as u64);
        assert_eq!(cmp_boundary.destination_bytes_read, n as u64);

        // Difference inside the second chunk: comparison stops at the differing
        // chunk, so the trailing 17-byte chunk is never read.
        let mut flipped = pattern.clone();
        flipped[b + 10] ^= 0xFF;
        let boundary_flipped = write_file(dir.path(), "boundary_flipped.bin", &flipped);
        let cmp_flipped = compare_files(&boundary_src, &boundary_flipped).unwrap();
        assert!(!cmp_flipped.equal);
        assert_eq!(cmp_flipped.source_bytes_read, (2 * b) as u64);
        assert_eq!(cmp_flipped.destination_bytes_read, (2 * b) as u64);

        // Destination ends after a shared prefix spanning chunks (two full
        // chunks plus 5 bytes of the third chunk): the final read lengths
        // differ, so both counts include that partial chunk.
        let prefix_len = 2 * b + 5;
        let boundary_prefix = write_file(dir.path(), "boundary_prefix.bin", &pattern[..prefix_len]);
        let cmp_prefix = compare_files(&boundary_src, &boundary_prefix).unwrap();
        assert!(!cmp_prefix.equal);
        assert_eq!(cmp_prefix.source_bytes_read, n as u64);
        assert_eq!(cmp_prefix.destination_bytes_read, prefix_len as u64);
    }

    #[test]
    fn directory_reads_fail_on_hash_and_compare() {
        let dir = tempdir().unwrap();
        // Opening a directory succeeds on Unix, but reading from it fails
        // (EISDIR), which exercises the read-error arms of the streaming loops.
        assert!(hash_file(dir.path()).is_err());

        let src = write_file(dir.path(), "src.bin", b"abcdef");
        // Source-side read error: the destination opens fine, the source read
        // fails first.
        assert!(compare_files(dir.path(), &src).is_err());
        // Destination-side read error: the source read succeeds, then the
        // destination read fails.
        assert!(compare_files(&src, dir.path()).is_err());
    }
}

#[cfg(test)]
mod tests_lookup {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    #[test]
    fn no_same_size_candidates_skip_hashing() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("a.jpg"), b"abc").unwrap();
        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"hello").unwrap();

        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(&crate::scan::scan_destination(dest.path()).unwrap(), false)
            .unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();

        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Unique {
                preflight_digest: None
            }
        );
        assert_eq!(diag.source_hash_bytes_read, 0);
        assert_eq!(diag.destination_hash_bytes_read, 0);
        assert_eq!(diag.destination_digests_computed, 0);
        assert_eq!(idx.count_rows().unwrap(), 1);
    }

    #[test]
    fn warm_cached_duplicate_default_and_strict() {
        let dest = tempdir().unwrap();
        fs::create_dir_all(dest.path().join("stored")).unwrap();
        fs::write(dest.path().join("stored/x.jpg"), b"hello world").unwrap();

        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(&crate::scan::scan_destination(dest.path()).unwrap(), false)
            .unwrap();
        let d = *blake3::hash(b"hello world").as_bytes();
        let stored_sig = idx
            .row_for_path(Path::new("stored/x.jpg"))
            .unwrap()
            .unwrap()
            .signature;
        idx.cache_digest(Path::new("stored/x.jpg"), &stored_sig, &d)
            .unwrap();

        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"hello world").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();

        let mut diag = IndexDiagnostics::default();
        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Duplicate {
                existing: PathBuf::from("stored/x.jpg")
            }
        );
        assert_eq!(diag.source_hash_bytes_read, 11);
        assert_eq!(diag.destination_hash_bytes_read, 0);
        assert_eq!(diag.destination_digests_computed, 0);
        assert_eq!(diag.strict_compare_bytes_read, 0);

        let mut diag2 = IndexDiagnostics::default();
        let outcome2 =
            check_duplicate(dest.path(), &source, &sig, &mut idx, true, &mut diag2).unwrap();
        assert_eq!(
            outcome2,
            DuplicateOutcome::Duplicate {
                existing: PathBuf::from("stored/x.jpg")
            }
        );
        assert_eq!(diag2.strict_compare_bytes_read, 11);
        assert_eq!(diag2.destination_hash_bytes_read, 0);
        assert_eq!(diag2.destination_digests_computed, 0);
    }

    #[test]
    fn missing_and_unsafe_digest_candidates_are_invalidated() {
        let dest = tempdir().unwrap();
        let mut idx = Index::open_in_memory().unwrap();
        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"abc").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let d = *blake3::hash(b"abc").as_bytes();
        let fake = FileSignature {
            size_bytes: 3,
            device_id: 1,
            file_id: 2,
            mtime_sec: 1,
            mtime_nsec: 0,
            ctime_sec: 1,
            ctime_nsec: 0,
        };
        idx.cache_digest(Path::new("bad/../x.jpg"), &fake, &d)
            .unwrap();
        idx.cache_digest(Path::new("gone/x.jpg"), &fake, &d)
            .unwrap();

        let mut diag = IndexDiagnostics::default();
        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Unique {
                preflight_digest: Some(d)
            }
        );
        assert_eq!(idx.count_rows().unwrap(), 0);
        assert_eq!(diag.source_hash_bytes_read, 3);
    }
}

#[cfg(test)]
mod tests_cold {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    #[test]
    fn cold_uncached_stops_at_match_and_caches() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("a.jpg"), b"aaaa").unwrap();
        fs::write(dest.path().join("b.jpg"), b"bbbb").unwrap();
        fs::write(dest.path().join("c.jpg"), b"cccc").unwrap();

        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(&crate::scan::scan_destination(dest.path()).unwrap(), false)
            .unwrap();

        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"bbbb").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();

        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Duplicate {
                existing: PathBuf::from("b.jpg")
            }
        );
        assert_eq!(diag.source_hash_bytes_read, 4);
        assert_eq!(diag.destination_hash_bytes_read, 8);
        assert_eq!(diag.destination_digests_computed, 2);

        let row_a = idx.row_for_path(Path::new("a.jpg")).unwrap().unwrap();
        assert_eq!(row_a.digest, Some(*blake3::hash(b"aaaa").as_bytes()));
        let row_b = idx.row_for_path(Path::new("b.jpg")).unwrap().unwrap();
        assert_eq!(row_b.digest, Some(*blake3::hash(b"bbbb").as_bytes()));
        let row_c = idx.row_for_path(Path::new("c.jpg")).unwrap().unwrap();
        assert_eq!(row_c.digest, None);
    }

    #[test]
    fn uncached_early_duplicate_return_persists_pending_digests() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("a.bin"), b"aaaa").unwrap();
        fs::write(dest.path().join("b.bin"), b"bbbb").unwrap();

        let mut idx = Index::open_in_memory().unwrap();
        // Index the .bin candidates directly: scan_destination only indexes
        // recognized media extensions, while this test targets the uncached
        // duplicate loop regardless of file naming.
        let entries = ["a.bin", "b.bin"]
            .iter()
            .map(|name| crate::scan::DestinationEntry {
                relative_path: PathBuf::from(name),
                signature: signature_of_regular_file(&dest.path().join(name)).unwrap(),
            })
            .collect::<Vec<_>>();
        idx.reconcile(&entries, false).unwrap();

        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.bin");
        fs::write(&source, b"bbbb").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();

        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Duplicate {
                existing: PathBuf::from("b.bin")
            }
        );
        assert_eq!(diag.source_hash_bytes_read, 4);
        assert_eq!(diag.destination_hash_bytes_read, 8);
        assert_eq!(diag.destination_digests_computed, 2);
        // a.bin's digest was still pending when b.bin matched the source: the
        // early duplicate return must have flushed both computed digests.
        let row_a = idx.row_for_path(Path::new("a.bin")).unwrap().unwrap();
        assert_eq!(row_a.digest, Some(*blake3::hash(b"aaaa").as_bytes()));
        let row_b = idx.row_for_path(Path::new("b.bin")).unwrap().unwrap();
        assert_eq!(row_b.digest, Some(*blake3::hash(b"bbbb").as_bytes()));
    }

    #[test]
    fn cold_unique_hashes_all_uncached_then_warm() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("a.jpg"), b"aaaa").unwrap();
        fs::write(dest.path().join("b.jpg"), b"bbbb").unwrap();

        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(&crate::scan::scan_destination(dest.path()).unwrap(), false)
            .unwrap();

        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"zzzz").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let d = *blake3::hash(b"zzzz").as_bytes();

        let mut diag = IndexDiagnostics::default();
        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Unique {
                preflight_digest: Some(d)
            }
        );
        assert_eq!(diag.destination_hash_bytes_read, 8);
        assert_eq!(diag.destination_digests_computed, 2);
        let row_a = idx.row_for_path(Path::new("a.jpg")).unwrap().unwrap();
        assert_eq!(row_a.digest, Some(*blake3::hash(b"aaaa").as_bytes()));
        let row_b = idx.row_for_path(Path::new("b.jpg")).unwrap().unwrap();
        assert_eq!(row_b.digest, Some(*blake3::hash(b"bbbb").as_bytes()));

        let mut diag2 = IndexDiagnostics::default();
        let outcome2 =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag2).unwrap();
        assert_eq!(
            outcome2,
            DuplicateOutcome::Unique {
                preflight_digest: Some(d)
            }
        );
        assert_eq!(diag2.source_hash_bytes_read, 4);
        assert_eq!(diag2.destination_hash_bytes_read, 0);
        assert_eq!(diag2.destination_digests_computed, 0);
    }
}

#[cfg(test)]
mod tests_stale {
    use super::*;
    use crate::index::Index;
    use crate::report::IndexDiagnostics;
    use crate::scan::scan_destination;
    use crate::test_support::advance_mtime;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn stale_digest_candidate_is_recomputed() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("x.jpg"), b"old!").unwrap();
        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(&scan_destination(dest.path()).unwrap(), false)
            .unwrap();
        let d_old = *blake3::hash(b"old!").as_bytes();
        let old_row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        idx.cache_digest(Path::new("x.jpg"), &old_row.signature, &d_old)
            .unwrap();
        fs::write(dest.path().join("x.jpg"), b"new!").unwrap();
        // Coarse timestamp filesystems may keep the signature identical for a
        // rapid same-length overwrite; advance mtime so the new signature
        // differs deterministically before the refresh.
        advance_mtime(&dest.path().join("x.jpg"));
        idx.refresh_destination(&scan_destination(dest.path()).unwrap())
            .unwrap();
        let new_sig = signature_of_regular_file(&dest.path().join("x.jpg")).unwrap();
        assert_ne!(new_sig, old_row.signature);
        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"new!").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();
        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Duplicate {
                existing: PathBuf::from("x.jpg")
            }
        );
        assert_eq!(diag.destination_hash_bytes_read, 4);
        assert_eq!(diag.destination_digests_computed, 1);
        let row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        assert_eq!(row.signature, new_sig);
        assert_eq!(row.digest, Some(*blake3::hash(b"new!").as_bytes()));
    }

    #[test]
    fn stale_candidate_recomputed_to_different_digest_is_unique() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("x.jpg"), b"old!").unwrap();
        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(&scan_destination(dest.path()).unwrap(), false)
            .unwrap();
        let d_old = *blake3::hash(b"old!").as_bytes();
        let old_row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        idx.cache_digest(Path::new("x.jpg"), &old_row.signature, &d_old)
            .unwrap();
        fs::write(dest.path().join("x.jpg"), b"zzz!").unwrap();
        // Advance mtime so the rewritten file's signature differs
        // deterministically even on coarse timestamp filesystems.
        advance_mtime(&dest.path().join("x.jpg"));
        idx.refresh_destination(&scan_destination(dest.path()).unwrap())
            .unwrap();
        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"new!").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();
        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Unique {
                preflight_digest: Some(*blake3::hash(b"new!").as_bytes())
            }
        );
        assert_eq!(diag.destination_hash_bytes_read, 4);
        assert_eq!(diag.destination_digests_computed, 1);
        let row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        assert_eq!(row.digest, Some(*blake3::hash(b"zzz!").as_bytes()));
        assert_eq!(
            row.signature,
            signature_of_regular_file(&dest.path().join("x.jpg")).unwrap()
        );
    }

    #[test]
    fn candidate_changed_after_reconcile_is_recomputed() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("x.jpg"), b"new!").unwrap();
        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(&scan_destination(dest.path()).unwrap(), false)
            .unwrap();
        let d_new = *blake3::hash(b"new!").as_bytes();
        let old_row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        idx.cache_digest(Path::new("x.jpg"), &old_row.signature, &d_new)
            .unwrap();
        fs::write(dest.path().join("x.jpg"), b"old!").unwrap();
        // Advance mtime so the rewritten file's signature differs
        // deterministically even on coarse timestamp filesystems.
        advance_mtime(&dest.path().join("x.jpg"));
        let new_sig = signature_of_regular_file(&dest.path().join("x.jpg")).unwrap();
        assert_ne!(new_sig, old_row.signature);
        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"new!").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();
        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Unique {
                preflight_digest: Some(d_new)
            }
        );
        assert_eq!(diag.destination_hash_bytes_read, 4);
        assert_eq!(diag.destination_digests_computed, 1);
        let row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        assert_eq!(row.signature, new_sig);
        assert_eq!(row.digest, Some(*blake3::hash(b"old!").as_bytes()));
    }

    #[test]
    fn cached_duplicate_match_flushes_recomputed_pending_digest() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("x.bin"), b"src").unwrap();
        fs::write(dest.path().join("y.bin"), b"src").unwrap();

        let mut idx = Index::open_in_memory().unwrap();
        // Index the .bin candidates directly: scan_destination only indexes
        // recognized media extensions, while this test targets the cached
        // duplicate loop regardless of file naming.
        let entries = ["x.bin", "y.bin"]
            .iter()
            .map(|name| crate::scan::DestinationEntry {
                relative_path: PathBuf::from(name),
                signature: signature_of_regular_file(&dest.path().join(name)).unwrap(),
            })
            .collect::<Vec<_>>();
        idx.reconcile(&entries, false).unwrap();
        let d_src = *blake3::hash(b"src").as_bytes();
        for name in ["x.bin", "y.bin"] {
            let row = idx.row_for_path(Path::new(name)).unwrap().unwrap();
            idx.cache_digest(Path::new(name), &row.signature, &d_src)
                .unwrap();
        }
        // x.bin changes after inventory, so its cached signature is stale and
        // the cached-digest loop must recompute it before accepting a match.
        fs::write(dest.path().join("x.bin"), b"diff").unwrap();
        let new_x_sig = signature_of_regular_file(&dest.path().join("x.bin")).unwrap();

        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.bin");
        fs::write(&source, b"src").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();

        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Duplicate {
                existing: PathBuf::from("y.bin")
            }
        );
        assert_eq!(diag.source_hash_bytes_read, 3);
        assert_eq!(diag.destination_hash_bytes_read, 4);
        assert_eq!(diag.destination_digests_computed, 1);
        // x.bin's recomputed digest was held in pending while y.bin matched:
        // the early duplicate return must have persisted it.
        let row_x = idx.row_for_path(Path::new("x.bin")).unwrap().unwrap();
        assert_eq!(row_x.digest, Some(*blake3::hash(b"diff").as_bytes()));
        assert_eq!(row_x.signature, new_x_sig);
        let row_y = idx.row_for_path(Path::new("y.bin")).unwrap().unwrap();
        assert_eq!(row_y.digest, Some(d_src));
    }

    #[test]
    fn strict_verification_rejects_different_bytes_with_matching_digest() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("x.jpg"), b"abcd").unwrap();
        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(&scan_destination(dest.path()).unwrap(), false)
            .unwrap();
        let row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        let d_src = *blake3::hash(b"zzzz").as_bytes();
        idx.cache_digest(Path::new("x.jpg"), &row.signature, &d_src)
            .unwrap();
        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"zzzz").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();
        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, true, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Unique {
                preflight_digest: Some(d_src)
            }
        );
        assert_eq!(diag.strict_compare_bytes_read, 4);
        assert_eq!(diag.destination_hash_bytes_read, 0);
        assert_eq!(diag.destination_digests_computed, 0);
        let row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        assert_eq!(row.digest, Some(d_src));
    }
}

#[cfg(test)]
mod tests_virtual {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    #[test]
    fn virtual_entry_digest_match_is_authoritative() {
        let mut idx = Index::open_in_memory().unwrap();
        let d = *blake3::hash(b"abc").as_bytes();
        idx.cache_digest(Path::new("2012/planned.jpg"), &virtual_signature(3), &d)
            .unwrap();

        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"abc").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let dest = tempdir().unwrap();

        let mut diag = IndexDiagnostics::default();
        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Duplicate {
                existing: PathBuf::from("2012/planned.jpg")
            }
        );
        assert_eq!(diag.source_hash_bytes_read, 3);
        assert_eq!(diag.destination_hash_bytes_read, 0);

        let mut diag2 = IndexDiagnostics::default();
        let outcome2 =
            check_duplicate(dest.path(), &source, &sig, &mut idx, true, &mut diag2).unwrap();
        assert_eq!(
            outcome2,
            DuplicateOutcome::Duplicate {
                existing: PathBuf::from("2012/planned.jpg")
            }
        );
        assert_eq!(diag2.strict_compare_bytes_read, 0);
    }
}

#[cfg(test)]
mod tests_helpers {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    fn write_bytes(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, data).unwrap();
        path
    }

    #[test]
    fn io_err_wraps_io_error_message() {
        let err = io_err(io::Error::other("boom"));
        match err {
            DuplicateError::Io(text) => assert!(text.contains("boom")),
            other => panic!("expected Io variant, got {other:?}"),
        }
    }

    #[test]
    fn check_source_unchanged_accepts_stable_signature() {
        let dir = tempdir().unwrap();
        let path = write_bytes(dir.path(), "stable.bin", b"abc");
        let sig = signature_of_regular_file(&path).unwrap();
        assert!(check_source_unchanged(&path, &sig).is_ok());
    }

    #[test]
    fn check_source_unchanged_detects_modified_file() {
        let dir = tempdir().unwrap();
        let path = write_bytes(dir.path(), "modified.bin", b"abc");
        let sig = signature_of_regular_file(&path).unwrap();
        fs::write(&path, b"abcdef").unwrap();
        match check_source_unchanged(&path, &sig) {
            Err(DuplicateError::SourceChanged(text)) => {
                assert!(text.contains("modified.bin"));
            }
            other => panic!("expected SourceChanged variant, got {other:?}"),
        }
    }

    #[test]
    fn check_source_unchanged_detects_missing_file() {
        let dir = tempdir().unwrap();
        let path = write_bytes(dir.path(), "missing.bin", b"abc");
        let sig = signature_of_regular_file(&path).unwrap();
        fs::remove_file(&path).unwrap();
        match check_source_unchanged(&path, &sig) {
            Err(DuplicateError::Io(text)) => assert!(text.contains("missing.bin")),
            other => panic!("expected Io variant, got {other:?}"),
        }
    }

    #[test]
    fn candidate_signature_returns_existing_signature() {
        let dest = tempdir().unwrap();
        let path = write_bytes(dest.path(), "x.jpg", b"abc");
        let mut idx = Index::open_in_memory().unwrap();
        let sig = candidate_signature(&mut idx, dest.path(), Path::new("x.jpg"))
            .unwrap()
            .expect("existing file must produce a signature");
        assert_eq!(sig, signature_of_regular_file(&path).unwrap());
    }

    #[test]
    fn candidate_signature_missing_file_invalidates_row() {
        let dest = tempdir().unwrap();
        let path = write_bytes(dest.path(), "gone.jpg", b"abc");
        let mut idx = Index::open_in_memory().unwrap();
        let sig = signature_of_regular_file(&path).unwrap();
        let digest = *blake3::hash(b"abc").as_bytes();
        idx.cache_digest(Path::new("gone.jpg"), &sig, &digest)
            .unwrap();
        assert_eq!(idx.count_rows().unwrap(), 1);
        fs::remove_file(&path).unwrap();
        assert_eq!(
            candidate_signature(&mut idx, dest.path(), Path::new("gone.jpg")).unwrap(),
            None
        );
        assert_eq!(idx.count_rows().unwrap(), 0);
    }

    #[test]
    fn candidate_signature_under_regular_file_errors() {
        let dest = tempdir().unwrap();
        fs::write(dest.path().join("blocker"), b"abc").unwrap();
        let mut idx = Index::open_in_memory().unwrap();
        // A path component below a regular file fails differently per
        // platform (e.g. ENOTDIR on Unix, possibly NotFound on Windows).
        // Derive the expected outcome from the native probe error kind so
        // the branch mapping stays exact.
        let probe = dest.path().join("blocker").join("child.jpg");
        let probe_kind = fs::symlink_metadata(&probe).unwrap_err().kind();
        let result = candidate_signature(&mut idx, dest.path(), Path::new("blocker/child.jpg"));
        if probe_kind == ErrorKind::NotFound {
            assert_eq!(result.unwrap(), None);
        } else {
            match result {
                Err(DuplicateError::Io(text)) => assert!(text.contains("child.jpg")),
                other => panic!("expected Io variant, got {other:?}"),
            }
        }

        // A path component with an embedded NUL byte is rejected by the OS
        // on every platform with a non-NotFound error, so the error is
        // wrapped as DuplicateError::Io naming the path.
        let nul = Path::new("bad\0child.jpg");
        match candidate_signature(&mut idx, dest.path(), nul) {
            Err(DuplicateError::Io(text)) => assert!(text.contains("child"), "{text}"),
            other => panic!("expected Io variant, got {other:?}"),
        }
    }

    #[test]
    fn verify_match_strict_equal_files_succeed() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let candidate = write_bytes(dir.path(), "c.bin", b"same");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate_sig = signature_of_regular_file(&candidate).unwrap();
        let mut diag = IndexDiagnostics::default();
        let matched = verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            true,
            &mut diag,
        )
        .unwrap();
        assert!(matched);
        assert_eq!(diag.strict_compare_bytes_read, 4);
    }

    #[test]
    fn verify_match_strict_unequal_files_with_fresh_signatures() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let candidate = write_bytes(dir.path(), "c.bin", b"diff");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate_sig = signature_of_regular_file(&candidate).unwrap();
        let mut diag = IndexDiagnostics::default();
        let matched = verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            true,
            &mut diag,
        )
        .unwrap();
        assert!(!matched);
        assert_eq!(diag.strict_compare_bytes_read, 4);
    }

    #[test]
    fn verify_match_strict_stale_candidate_signature_errors() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let candidate = write_bytes(dir.path(), "c.bin", b"same");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate_sig = signature_of_regular_file(&candidate).unwrap();
        fs::write(&candidate, b"different").unwrap();
        let mut diag = IndexDiagnostics::default();
        match verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            true,
            &mut diag,
        ) {
            Err(DuplicateError::CandidateChanged(text)) => assert!(text.contains("c.bin")),
            other => panic!("expected CandidateChanged variant, got {other:?}"),
        }
    }

    #[test]
    fn verify_match_strict_missing_candidate_errors() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate = dir.path().join("c.bin");
        let candidate_sig = source_sig.clone();
        let mut diag = IndexDiagnostics::default();
        // The lockstep compare fails to open the missing candidate first, so
        // the failure surfaces as DuplicateError::Io. io_err wraps only the
        // OS message, so no path is included here.
        match verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            true,
            &mut diag,
        ) {
            Err(DuplicateError::Io(_)) => {}
            other => panic!("expected Io variant, got {other:?}"),
        }
    }

    #[test]
    fn verify_match_strict_non_regular_candidate_errors() {
        // A symlink whose target matches the source: the lockstep compare
        // follows the link and succeeds, but signature_of_regular_file
        // rejects the symlink entry itself (not a regular file).
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let target = write_bytes(dir.path(), "target.bin", b"same");
        let candidate = dir.path().join("link.bin");
        crate::test_support::symlink_file(&target, &candidate);
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate_sig = signature_of_regular_file(&target).unwrap();
        let mut diag = IndexDiagnostics::default();
        match verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            true,
            &mut diag,
        ) {
            Err(DuplicateError::Io(text)) => assert!(text.contains("link.bin")),
            other => panic!("expected Io variant, got {other:?}"),
        }
    }

    #[test]
    fn verify_match_strict_source_changed_errors() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let candidate = write_bytes(dir.path(), "c.bin", b"same");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate_sig = signature_of_regular_file(&candidate).unwrap();
        fs::write(&source, b"different").unwrap();
        let mut diag = IndexDiagnostics::default();
        match verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            true,
            &mut diag,
        ) {
            Err(DuplicateError::SourceChanged(text)) => assert!(text.contains("s.bin")),
            other => panic!("expected SourceChanged variant, got {other:?}"),
        }
    }

    #[test]
    fn verify_match_without_duplicates_accepts_fresh_signatures() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let candidate = write_bytes(dir.path(), "c.bin", b"same");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate_sig = signature_of_regular_file(&candidate).unwrap();
        let mut diag = IndexDiagnostics::default();
        let matched = verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            false,
            &mut diag,
        )
        .unwrap();
        assert!(matched);
        assert_eq!(diag.strict_compare_bytes_read, 0);
    }

    #[test]
    fn verify_match_without_duplicates_stale_candidate_errors() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let candidate = write_bytes(dir.path(), "c.bin", b"same");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate_sig = signature_of_regular_file(&candidate).unwrap();
        fs::write(&candidate, b"different").unwrap();
        let mut diag = IndexDiagnostics::default();
        match verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            false,
            &mut diag,
        ) {
            Err(DuplicateError::CandidateChanged(text)) => assert!(text.contains("c.bin")),
            other => panic!("expected CandidateChanged variant, got {other:?}"),
        }
    }

    #[test]
    fn verify_match_without_duplicates_missing_candidate_errors() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate = dir.path().join("c.bin");
        let candidate_sig = source_sig.clone();
        let mut diag = IndexDiagnostics::default();
        match verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            false,
            &mut diag,
        ) {
            Err(DuplicateError::Io(text)) => assert!(text.contains("c.bin")),
            other => panic!("expected Io variant, got {other:?}"),
        }
    }

    #[test]
    fn verify_match_without_duplicates_source_changed_errors() {
        let dir = tempdir().unwrap();
        let source = write_bytes(dir.path(), "s.bin", b"same");
        let candidate = write_bytes(dir.path(), "c.bin", b"same");
        let source_sig = signature_of_regular_file(&source).unwrap();
        let candidate_sig = signature_of_regular_file(&candidate).unwrap();
        fs::write(&source, b"different").unwrap();
        let mut diag = IndexDiagnostics::default();
        match verify_candidate_match(
            &source,
            &source_sig,
            &candidate,
            &candidate_sig,
            false,
            &mut diag,
        ) {
            Err(DuplicateError::SourceChanged(text)) => assert!(text.contains("s.bin")),
            other => panic!("expected SourceChanged variant, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests_batch {
    use super::*;
    use crate::scan::scan_destination;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn stale_cached_candidates_flush_digest_batch() {
        let dest = tempdir().unwrap();
        let mut idx = Index::open_in_memory().unwrap();
        for i in 0..DIGEST_BATCH {
            fs::write(dest.path().join(format!("f{i:02}.jpg")), b"aaaa").unwrap();
        }
        idx.reconcile(&scan_destination(dest.path()).unwrap(), false)
            .unwrap();
        let source_digest = *blake3::hash(b"zzzz").as_bytes();
        for i in 0..DIGEST_BATCH {
            let relative = format!("f{i:02}.jpg");
            let row = idx
                .row_for_path(Path::new(&relative))
                .unwrap()
                .expect("reconciled row");
            idx.cache_digest(Path::new(&relative), &row.signature, &source_digest)
                .unwrap();
        }
        // Every indexed candidate grows from 4 to 5 bytes, so each cached
        // signature is stale and must be recomputed before acceptance.
        for i in 0..DIGEST_BATCH {
            fs::write(dest.path().join(format!("f{i:02}.jpg")), b"bbbbb").unwrap();
        }

        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"zzzz").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();

        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Unique {
                preflight_digest: Some(source_digest)
            }
        );
        assert_eq!(diag.source_hash_bytes_read, 4);
        assert_eq!(diag.destination_digests_computed, DIGEST_BATCH as u64);
        assert_eq!(diag.destination_hash_bytes_read, (DIGEST_BATCH * 5) as u64);
        let recomputed = *blake3::hash(b"bbbbb").as_bytes();
        for i in 0..DIGEST_BATCH {
            let row = idx
                .row_for_path(Path::new(&format!("f{i:02}.jpg")))
                .unwrap()
                .expect("recomputed row");
            assert_eq!(row.digest, Some(recomputed));
            assert_eq!(row.signature.size_bytes, 5);
        }
    }

    #[test]
    fn uncached_candidates_flush_digest_batch() {
        let dest = tempdir().unwrap();
        // One more than DIGEST_BATCH so the batch flush fires mid-loop and a
        // leftover entry remains for the final flush.
        let count = DIGEST_BATCH + 1;
        let mut idx = Index::open_in_memory().unwrap();
        for i in 0..count {
            fs::write(
                dest.path().join(format!("g{i:02}.jpg")),
                format!("{i:04}").as_bytes(),
            )
            .unwrap();
        }
        idx.reconcile(&scan_destination(dest.path()).unwrap(), false)
            .unwrap();

        let srcdir = tempdir().unwrap();
        let source = srcdir.path().join("s.jpg");
        fs::write(&source, b"zzzz").unwrap();
        let sig = signature_of_regular_file(&source).unwrap();
        let mut diag = IndexDiagnostics::default();

        let outcome =
            check_duplicate(dest.path(), &source, &sig, &mut idx, false, &mut diag).unwrap();
        assert_eq!(
            outcome,
            DuplicateOutcome::Unique {
                preflight_digest: Some(*blake3::hash(b"zzzz").as_bytes())
            }
        );
        assert_eq!(diag.destination_digests_computed, count as u64);
        assert_eq!(diag.destination_hash_bytes_read, (count * 4) as u64);
        for i in 0..count {
            let relative = format!("g{i:02}.jpg");
            let row = idx
                .row_for_path(Path::new(&relative))
                .unwrap()
                .expect("hashed row");
            assert_eq!(
                row.digest,
                Some(*blake3::hash(format!("{i:04}").as_bytes()).as_bytes())
            );
        }
    }
}
