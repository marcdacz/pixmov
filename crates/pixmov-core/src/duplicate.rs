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
        if candidate_digest != source_digest {
            continue;
        }
        if verify_candidate_match(
            source_path,
            source_signature,
            &candidate_abs,
            &current_sig,
            verify_duplicates,
            diagnostics,
        )? {
            flush_pending(index, &mut pending)?;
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
        if candidate_digest != source_digest {
            continue;
        }
        if verify_candidate_match(
            source_path,
            source_signature,
            &candidate_abs,
            &current_sig,
            verify_duplicates,
            diagnostics,
        )? {
            flush_pending(index, &mut pending)?;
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
