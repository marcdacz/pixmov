//! Report records for transfer runs.
//!
//! This module defines the per-item and per-run error records produced during
//! a transfer, their one-line escaped report formats, and log-level filters
//! that decide which records may be reported at a given [`LogLevel`].

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::config::{LogLevel, OperationMode};
use crate::metadata::DateProvenance;

/// The outcome for one source file in a transfer run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemStatus {
    /// The file was copied to `target`.
    Transferred {
        target: PathBuf,
        provenance: DateProvenance,
    },
    /// The file would be copied to `target` (planned, not yet executed).
    WouldTransfer {
        target: PathBuf,
        provenance: DateProvenance,
    },
    /// The file was moved to `target`.
    Moved {
        target: PathBuf,
        provenance: DateProvenance,
    },
    /// The file would be moved to `target` (planned, not yet executed).
    WouldMove {
        target: PathBuf,
        provenance: DateProvenance,
    },
    /// An identical file already exists at `existing`.
    Duplicate { existing: PathBuf },
    /// The duplicate source was removed; the identical file remains at
    /// `existing`.
    DuplicateRemoved { existing: PathBuf },
    /// The duplicate source would be removed; the identical file remains at
    /// `existing` (planned, not yet executed).
    WouldRemoveDuplicate { existing: PathBuf },
    /// The file was skipped by the burst filter in favor of `kept`.
    Burst { kept: PathBuf },
    /// The file was skipped as a similar duplicate in favor of `kept`.
    Similar { kept: PathBuf },
    /// The file type is not supported.
    Unsupported,
    /// No usable capture date could be determined.
    MissingDate,
    /// The file is special and is not eligible for transfer.
    Special,
    /// The transfer failed with an error code and message.
    Failed { code: String, message: String },
}

/// One reportable outcome for a single source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRecord {
    /// The source file this record describes.
    pub source: PathBuf,
    /// The outcome for the source file.
    pub status: ItemStatus,
    /// Size of the source file in bytes.
    pub size_bytes: u64,
}

impl ItemRecord {
    /// Whether this record may be reported at `level`.
    ///
    /// Transfers require [`LogLevel::allows_transfer`]; skipped items
    /// require [`LogLevel::allows_skip`]; failures require
    /// [`LogLevel::allows_error`].
    pub fn allowed_by(&self, level: LogLevel) -> bool {
        match self.status {
            ItemStatus::Transferred { .. }
            | ItemStatus::WouldTransfer { .. }
            | ItemStatus::Moved { .. }
            | ItemStatus::WouldMove { .. } => level.allows_transfer(),
            ItemStatus::Duplicate { .. }
            | ItemStatus::DuplicateRemoved { .. }
            | ItemStatus::WouldRemoveDuplicate { .. }
            | ItemStatus::Burst { .. }
            | ItemStatus::Similar { .. }
            | ItemStatus::Unsupported
            | ItemStatus::MissingDate
            | ItemStatus::Special => level.allows_skip(),
            ItemStatus::Failed { .. } => level.allows_error(),
        }
    }

    /// The one-line escaped report line for this record.
    ///
    /// All paths are escaped with [`escape_path`] and all codes and messages
    /// with [`escape_text`].
    pub fn format_line(&self) -> String {
        let source = escape_path(&self.source);
        match &self.status {
            ItemStatus::Transferred { target, provenance } => format!(
                "COPY {} -> {} [{}]",
                source,
                escape_path(target),
                provenance
            ),
            ItemStatus::WouldTransfer { target, provenance } => format!(
                "PLAN {} -> {} [{}]",
                source,
                escape_path(target),
                provenance
            ),
            ItemStatus::Moved { target, provenance } => format!(
                "MOVE {} -> {} [{}]",
                source,
                escape_path(target),
                provenance
            ),
            ItemStatus::WouldMove { target, provenance } => format!(
                "PLAN MOVE {} -> {} [{}]",
                source,
                escape_path(target),
                provenance
            ),
            ItemStatus::Duplicate { existing } => {
                format!("SKIP {} [duplicate] -> {}", source, escape_path(existing))
            }
            ItemStatus::DuplicateRemoved { existing } => {
                format!("REMOVE-DUPLICATE {} -> {}", source, escape_path(existing))
            }
            ItemStatus::WouldRemoveDuplicate { existing } => {
                format!(
                    "PLAN REMOVE-DUPLICATE {} -> {}",
                    source,
                    escape_path(existing)
                )
            }
            ItemStatus::Burst { kept } => {
                format!("SKIP {} [burst] -> {}", source, escape_path(kept))
            }
            ItemStatus::Similar { kept } => {
                format!("SKIP {} [similar] -> {}", source, escape_path(kept))
            }
            ItemStatus::Unsupported => format!("SKIP {} [unsupported]", source),
            ItemStatus::MissingDate => format!("SKIP {} [missing-date]", source),
            ItemStatus::Special => format!("SKIP {} [special]", source),
            ItemStatus::Failed { code, message } => format!(
                "ERROR {} [{}] {}",
                source,
                escape_text(code),
                escape_text(message)
            ),
        }
    }
}

/// An error recorded outside any single item, such as a fatal run error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunErrorRecord {
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
}

impl RunErrorRecord {
    /// Whether this record may be reported at `level`.
    pub fn allowed_by(&self, level: LogLevel) -> bool {
        level.allows_error()
    }

    /// The one-line escaped report line for this record.
    pub fn format_line(&self) -> String {
        format!(
            "RUN ERROR [{}] {}",
            escape_text(&self.code),
            escape_text(&self.message)
        )
    }
}

/// One candidate frame considered during best-shot selection.
#[derive(Debug, Clone, PartialEq)]
pub struct BestShotFrameRecord {
    /// Source file of the candidate frame.
    pub source: PathBuf,
    /// Quality score assigned to the frame.
    pub score: f64,
    /// Model confidence for the frame.
    pub confidence: f64,
    /// Human-readable reasons behind the frame's score.
    pub reasons: Vec<String>,
    /// Compact per-face log lines from smart analysis; empty for basic/fallback.
    pub face_details: Vec<String>,
}

/// The best-shot selection outcome for one run.
#[derive(Debug, Clone, PartialEq)]
pub struct BestShotRecord {
    /// Selection mode that produced this record.
    pub mode: String,
    /// Selection profile that produced this record.
    pub profile: String,
    /// Version of the scoring model used.
    pub model_version: String,
    /// Source of the selected best-shot frame.
    pub selected_source: PathBuf,
    /// Destination path of the selected best-shot frame.
    pub target: PathBuf,
    /// Ranked candidate frames, best first.
    pub ranked: Vec<BestShotFrameRecord>,
}

/// Format `value` for report output, mapping non-finite values to `0.0` so
/// the rendered line stays deterministic.
fn finite_for_report(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

impl BestShotRecord {
    /// The one-line escaped report line for this record.
    ///
    /// Paths are escaped with [`escape_path`] and mode, profile, model
    /// version, reasons, and the selected frame's face details with
    /// [`escape_text`]. Score and confidence come from the ranked frame whose
    /// source equals [`selected_source`][Self::selected_source]; when no such
    /// frame exists they fall back to `0.0`. Non-finite values are formatted
    /// as `0.0` to keep the output deterministic. When the selected frame has
    /// face details, a trailing ` faces=[...]` segment lists them (escaped,
    /// joined by ` | `); the segment is omitted entirely when they are empty.
    pub fn format_line(&self) -> String {
        let selected = self
            .ranked
            .iter()
            .find(|frame| frame.source == self.selected_source);
        let (score, confidence, reasons, face_details) = match selected {
            Some(frame) => (
                finite_for_report(frame.score),
                finite_for_report(frame.confidence),
                frame.reasons.clone(),
                frame.face_details.clone(),
            ),
            None => (0.0, 0.0, Vec::new(), Vec::new()),
        };
        let ranking: Vec<String> = self
            .ranked
            .iter()
            .map(|frame| {
                format!(
                    "{}={:.1}",
                    escape_path(&frame.source),
                    finite_for_report(frame.score)
                )
            })
            .collect();
        let reasons_escaped: Vec<String> =
            reasons.iter().map(|reason| escape_text(reason)).collect();
        let faces_escaped: Vec<String> = face_details
            .iter()
            .map(|detail| escape_text(detail))
            .collect();
        let line = format!(
            "BEST-SHOT mode={} profile={} model={} selected={} target={} \
             score={:.1} confidence={:.2} ranking=[{}] reasons=[{}]",
            escape_text(&self.mode),
            escape_text(&self.profile),
            escape_text(&self.model_version),
            escape_path(&self.selected_source),
            escape_path(&self.target),
            score,
            confidence,
            ranking.join(", "),
            reasons_escaped.join("; ")
        );
        if faces_escaped.is_empty() {
            line
        } else {
            format!("{line} faces=[{}]", faces_escaped.join(" | "))
        }
    }
}

/// Escape `path` for single-line report output.
///
/// The path is serialized with [`crate::platform_path::path_to_bytes`], so
/// raw platform bytes (Unix OS bytes, Windows WTF-8) are handled identically.
/// Valid UTF-8 text (including Unicode and spaces) is preserved. Backslash is
/// escaped as `\\`, newline as `\n`, carriage return as `\r`, and tab as
/// `\t`; other control characters (below 0x20 or 0x7f) and every invalid
/// UTF-8 byte are escaped as `\xNN` with lowercase hex. The result is a
/// reversible escaped representation.
pub fn escape_path(path: &Path) -> String {
    let bytes = crate::platform_path::path_to_bytes(path);
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes.as_slice();
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                out.push_str(&escape_text(valid));
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    let valid = std::str::from_utf8(&rest[..valid_len])
                        .expect("valid prefix from Utf8Error");
                    out.push_str(&escape_text(valid));
                    rest = &rest[valid_len..];
                } else {
                    let _ = write!(out, "\\x{:02x}", rest[0]);
                    rest = &rest[1..];
                }
            }
        }
    }
    out
}

/// Escape `text` for single-line report output.
///
/// Backslash is escaped as `\\`, newline as `\n`, carriage return as `\r`,
/// and tab as `\t`; other control characters (below 0x20 or 0x7f) are
/// escaped as `\xNN` with lowercase hex. Unicode text is preserved unchanged.
pub fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' || c == '\x7f' => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Part 2: run counters, index diagnostics, timings, and report summaries.
// ---------------------------------------------------------------------------

use chrono::{DateTime, SecondsFormat, Utc};
use std::time::Duration;

/// Aggregate counters for one transfer run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunCounters {
    /// Total source files inspected.
    pub scanned: u64,
    /// Files copied to the destination.
    pub transferred: u64,
    /// Files planned for copy in a dry run.
    pub would_transfer: u64,
    /// Files moved to the destination.
    pub moved: u64,
    /// Files planned for move in a dry run.
    pub would_move: u64,
    /// Files skipped as duplicates.
    pub duplicates: u64,
    /// Duplicate sources removed from the source tree (subset of
    /// `duplicates`).
    pub duplicates_removed: u64,
    /// Duplicate sources planned for removal in a dry run (subset of
    /// `duplicates`).
    pub would_remove_duplicate: u64,
    /// Files skipped by the burst filter.
    pub bursts: u64,
    /// Files skipped as similar duplicates.
    pub similars: u64,
    /// Files skipped as unsupported types.
    pub unsupported: u64,
    /// Files skipped for a missing capture date.
    pub missing_date: u64,
    /// Files skipped as special.
    pub special: u64,
    /// Files whose transfer failed.
    pub failed: u64,
    /// Run-level errors recorded outside any item.
    pub run_errors: u64,
    /// Payload bytes actually transferred.
    pub bytes_transferred: u64,
    /// Payload bytes planned for transfer in a dry run.
    pub bytes_planned: u64,
}

impl RunCounters {
    /// Record one item outcome, incrementing `scanned` and the matching
    /// counter. Transfers also add `size_bytes` to `bytes_transferred`;
    /// planned transfers add it to `bytes_planned`.
    pub fn record_item(&mut self, status: &ItemStatus, size_bytes: u64) {
        self.scanned += 1;
        match status {
            ItemStatus::Transferred { .. } => {
                self.transferred += 1;
                self.bytes_transferred += size_bytes;
            }
            ItemStatus::WouldTransfer { .. } => {
                self.would_transfer += 1;
                self.bytes_planned += size_bytes;
            }
            ItemStatus::Moved { .. } => {
                self.moved += 1;
                self.bytes_transferred += size_bytes;
            }
            ItemStatus::WouldMove { .. } => {
                self.would_move += 1;
                self.bytes_planned += size_bytes;
            }
            ItemStatus::Duplicate { .. } => self.duplicates += 1,
            ItemStatus::DuplicateRemoved { .. } => {
                self.duplicates += 1;
                self.duplicates_removed += 1;
            }
            ItemStatus::WouldRemoveDuplicate { .. } => {
                self.duplicates += 1;
                self.would_remove_duplicate += 1;
            }
            ItemStatus::Burst { .. } => self.bursts += 1,
            ItemStatus::Similar { .. } => self.similars += 1,
            ItemStatus::Unsupported => self.unsupported += 1,
            ItemStatus::MissingDate => self.missing_date += 1,
            ItemStatus::Special => self.special += 1,
            ItemStatus::Failed { .. } => self.failed += 1,
        }
    }

    /// Record one run-level error.
    pub fn record_run_error(&mut self) {
        self.run_errors += 1;
    }

    /// Whether `scanned` equals the sum of all outcome counters.
    pub fn arithmetic_valid(&self) -> bool {
        self.scanned
            == self.transferred
                + self.would_transfer
                + self.moved
                + self.would_move
                + self.duplicates
                + self.bursts
                + self.similars
                + self.unsupported
                + self.missing_date
                + self.special
                + self.failed
    }
}

/// Diagnostics describing the work done while building the destination index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexDiagnostics {
    /// Destination media paths inspected.
    pub destination_paths_inspected: u64,
    /// Cached destination digests reused during refresh.
    pub cached_digests_reused: u64,
    /// Destination digests newly computed.
    pub destination_digests_computed: u64,
    /// Source payload bytes read for preflight hashing.
    pub source_hash_bytes_read: u64,
    /// Destination payload bytes read for duplicate hashing.
    pub destination_hash_bytes_read: u64,
    /// Strict comparison bytes read from the destination.
    pub strict_compare_bytes_read: u64,
    /// New copy verification bytes read.
    pub copy_verify_bytes_read: u64,
}

/// Wall-clock durations measured during a transfer run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timings {
    /// Time spent refreshing the destination index.
    pub index_refresh: Duration,
    /// Time spent detecting duplicates.
    pub duplicate_detection: Duration,
    /// Time spent extracting metadata.
    pub metadata_extraction: Duration,
    /// Time spent transferring files.
    pub transfer: Duration,
    /// Total run time.
    pub total: Duration,
}

/// Outcome of a transfer run as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// The run completed without errors.
    Completed,
    /// The run completed but recorded errors.
    PartialError,
    /// The run was interrupted before completion.
    Interrupted,
}

impl RunStatus {
    /// The canonical lowercase name of this run status.
    pub fn as_str(&self) -> &'static str {
        match self {
            RunStatus::Completed => "completed",
            RunStatus::PartialError => "partial-error",
            RunStatus::Interrupted => "interrupted",
        }
    }
}

/// The phase of a transfer run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPhase {
    /// Initial setup before any work begins.
    Setup,
    /// Refreshing the destination index.
    IndexRefresh,
    /// Scanning the source tree.
    SourceScan,
    /// Planning the transfer.
    Planning,
    /// Processing (transferring) items.
    Processing,
    /// Finishing up the run.
    Finishing,
}

impl RunPhase {
    /// The human-readable name of this run phase.
    pub fn as_str(&self) -> &'static str {
        match self {
            RunPhase::Setup => "Initialising",
            RunPhase::IndexRefresh => "Index refresh",
            RunPhase::SourceScan => "Scanning source",
            RunPhase::Planning => "Planning",
            RunPhase::Processing => "Processing",
            RunPhase::Finishing => "Finishing",
        }
    }
}

impl std::fmt::Display for RunPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The full summary of one transfer run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    /// Outcome of the run as a whole.
    pub status: RunStatus,
    /// Whether the run was a dry run.
    pub dry_run: bool,
    /// The operation mode the run was configured for (`Copy` or `Move`).
    pub operation: OperationMode,
    /// Aggregate item counters.
    pub counters: RunCounters,
    /// Destination index diagnostics.
    pub diagnostics: IndexDiagnostics,
    /// Measured run durations.
    pub timings: Timings,
    /// When the run started (UTC).
    pub started_at: DateTime<Utc>,
    /// When the run finished (UTC).
    pub finished_at: DateTime<Utc>,
}

impl RunSummary {
    /// Process exit code for this run: 130 when interrupted, 1 on a partial
    /// error, and 0 when completed.
    pub fn exit_code(&self) -> i32 {
        match self.status {
            RunStatus::Interrupted => 130,
            RunStatus::PartialError => 1,
            RunStatus::Completed => 0,
        }
    }

    /// The multi-line summary block for this run, with no trailing newline.
    ///
    /// In move mode an extra `Moved` line follows the `Scanned` line; copy
    /// mode output is unchanged. When any duplicate source was removed or is
    /// planned for removal, a `Duplicates removed` line follows the
    /// `Duplicates` line; otherwise the output is unchanged.
    pub fn format_summary(&self) -> String {
        let head = format!(
            "Status: {}\nScanned: {}  Transferred: {}  Would transfer: {}\n",
            self.status.as_str(),
            self.counters.scanned,
            self.counters.transferred,
            self.counters.would_transfer
        );
        let moved_line = match self.operation {
            OperationMode::Copy => String::new(),
            OperationMode::Move => format!(
                "Moved: {}  Would move: {}\n",
                self.counters.moved, self.counters.would_move
            ),
        };
        let duplicates_line = format!(
            "Duplicates: {}  Unsupported: {}  Missing date: {}  Special: {}\n",
            self.counters.duplicates,
            self.counters.unsupported,
            self.counters.missing_date,
            self.counters.special
        );
        let duplicates_removed_line =
            if self.counters.duplicates_removed > 0 || self.counters.would_remove_duplicate > 0 {
                format!(
                    "Duplicates removed: {}  Would remove: {}\n",
                    self.counters.duplicates_removed, self.counters.would_remove_duplicate
                )
            } else {
                String::new()
            };
        let tail = format!(
            concat!(
                "Bursts: {}\n",
                "Similar: {}\n",
                "Failed: {}  Run errors: {}\n",
                "Bytes transferred: {}  Bytes planned: {}\n",
                "Elapsed: {:.3}s"
            ),
            self.counters.bursts,
            self.counters.similars,
            self.counters.failed,
            self.counters.run_errors,
            self.counters.bytes_transferred,
            self.counters.bytes_planned,
            self.timings.total.as_secs_f64()
        );
        format!("{head}{moved_line}{duplicates_line}{duplicates_removed_line}{tail}")
    }

    /// The multi-line diagnostics block for this run, with no trailing
    /// newline.
    pub fn format_diagnostics(&self) -> String {
        format!(
            concat!(
                "Index diagnostics\n",
                "Destination media paths inspected: {}\n",
                "Cached digests reused during refresh: {}\n",
                "Destination digests newly computed: {}\n",
                "Source payload bytes read for preflight hashing: {}\n",
                "Destination payload bytes read for duplicate hashing: {}\n",
                "Strict comparison bytes read from destination: {}\n",
                "New copy verification bytes read: {}\n",
                "Elapsed (index refresh): {:.3}s\n",
                "Elapsed (duplicate detection): {:.3}s\n",
                "Elapsed (metadata extraction): {:.3}s\n",
                "Elapsed (transfer): {:.3}s"
            ),
            self.diagnostics.destination_paths_inspected,
            self.diagnostics.cached_digests_reused,
            self.diagnostics.destination_digests_computed,
            self.diagnostics.source_hash_bytes_read,
            self.diagnostics.destination_hash_bytes_read,
            self.diagnostics.strict_compare_bytes_read,
            self.diagnostics.copy_verify_bytes_read,
            self.timings.index_refresh.as_secs_f64(),
            self.timings.duplicate_detection.as_secs_f64(),
            self.timings.metadata_extraction.as_secs_f64(),
            self.timings.transfer.as_secs_f64()
        )
    }
}

/// Header information for a report.
pub struct ReportHeader<'a> {
    /// Whether the run is a dry run.
    pub dry_run: bool,
    /// Verbosity of reporting during the run.
    pub log_level: crate::config::LogLevel,
    /// When the run started (UTC).
    pub start_time: DateTime<Utc>,
    /// The source root of the run.
    pub source: &'a std::path::Path,
    /// The destination root of the run.
    pub destination: &'a std::path::Path,
}

/// The multi-line report header for `header`, with no trailing newline.
pub fn format_report_header(header: &ReportHeader<'_>) -> String {
    [
        "Pixmov report".to_string(),
        if header.dry_run { "dry-run" } else { "real" }.to_string(),
        format!("Log level: {}", header.log_level),
        format!(
            "Start: {}",
            header.start_time.to_rfc3339_opts(SecondsFormat::Secs, true)
        ),
        format!("Source: {}", escape_path(header.source)),
        format!("Destination: {}", escape_path(header.destination)),
    ]
    .join("\n")
}

/// The report footer for `summary`: the end timestamp followed by the summary
/// and diagnostics blocks.
pub fn format_report_footer(summary: &RunSummary) -> String {
    format!(
        "End: {}\n{}\n{}",
        summary
            .finished_at
            .to_rfc3339_opts(SecondsFormat::Secs, true),
        summary.format_summary(),
        summary.format_diagnostics()
    )
}

#[cfg(test)]
mod tests_items {
    use super::*;

    fn item(source: &str, status: ItemStatus) -> ItemRecord {
        ItemRecord {
            source: source.into(),
            status,
            size_bytes: 7,
        }
    }

    #[test]
    fn escape_text_preserves_and_escapes() {
        assert_eq!(escape_text("a b.txt"), "a b.txt");
        assert_eq!(escape_text("line\nbreak\t\\x\r"), "line\\nbreak\\t\\\\x\\r");
        assert_eq!(escape_text("\u{1}\u{7f}"), "\\x01\\x7f");
        assert_eq!(escape_text("café 日本"), "café 日本");
    }

    #[test]
    fn escape_path_handles_text_and_unicode() {
        // Valid UTF-8 text (including Unicode, spaces and newlines) is
        // preserved or escaped identically on every platform.
        assert_eq!(escape_path(Path::new("a/b\nc.txt")), "a/b\\nc.txt");
        assert_eq!(escape_path(Path::new("日本/café x.jpg")), "日本/café x.jpg");
    }

    #[test]
    fn escape_path_escapes_invalid_utf8_bytes() {
        // Paths whose platform bytes are not valid UTF-8 are escaped as
        // \xNN. Building such a path needs a platform-specific API.
        #[cfg(unix)]
        {
            // Unix paths are arbitrary byte strings.
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            let p = |b: &'static [u8]| escape_path(Path::new(OsStr::from_bytes(b)));
            assert_eq!(p(b"bad\xffname.jpg"), "bad\\xffname.jpg");
        }
        #[cfg(windows)]
        {
            // Windows paths are UTF-16; the WTF-8 bytes 0xED 0xA0 0x80
            // reconstruct the unpaired surrogate U+D800, which re-encodes
            // back to the same three bytes and is escaped as \xNN.
            let path = crate::platform_path::path_from_bytes(&[
                b'b', b'a', b'd', b'/', 0xED, 0xA0, 0x80, b'.', b'j', b'p', b'g',
            ]);
            assert_eq!(escape_path(&path), "bad/\\xed\\xa0\\x80.jpg");
        }
    }

    #[test]
    fn format_line_for_each_status() {
        let cases: [(ItemRecord, &str); 14] = [
            (
                item(
                    "src/IMG.JPG",
                    ItemStatus::Transferred {
                        target: "2012/09_Sep/a.jpg".into(),
                        provenance: DateProvenance::ExifOriginal,
                    },
                ),
                "COPY src/IMG.JPG -> 2012/09_Sep/a.jpg [exif-original]",
            ),
            (
                item(
                    "src/clip.MOV",
                    ItemStatus::WouldTransfer {
                        target: "x.jpg".into(),
                        provenance: DateProvenance::QuicktimeKeys,
                    },
                ),
                "PLAN src/clip.MOV -> x.jpg [quicktime-keys]",
            ),
            (
                item(
                    "src/a\tb.JPG",
                    ItemStatus::Moved {
                        target: "2012/09_Sep/a\nb.jpg".into(),
                        provenance: DateProvenance::ExifOriginal,
                    },
                ),
                "MOVE src/a\\tb.JPG -> 2012/09_Sep/a\\nb.jpg [exif-original]",
            ),
            (
                item(
                    "src/clip.MOV",
                    ItemStatus::WouldMove {
                        target: "x\\ty.jpg".into(),
                        provenance: DateProvenance::QuicktimeKeys,
                    },
                ),
                "PLAN MOVE src/clip.MOV -> x\\\\ty.jpg [quicktime-keys]",
            ),
            (
                item(
                    "b/old.mp4",
                    ItemStatus::Duplicate {
                        existing: "misc/archived.mp4".into(),
                    },
                ),
                "SKIP b/old.mp4 [duplicate] -> misc/archived.mp4",
            ),
            (
                item(
                    "b/old\tnew.mp4",
                    ItemStatus::DuplicateRemoved {
                        existing: "misc/archived\n1.mp4".into(),
                    },
                ),
                "REMOVE-DUPLICATE b/old\\tnew.mp4 -> misc/archived\\n1.mp4",
            ),
            (
                item(
                    "b/old.mp4",
                    ItemStatus::WouldRemoveDuplicate {
                        existing: "misc/archived.mp4".into(),
                    },
                ),
                "PLAN REMOVE-DUPLICATE b/old.mp4 -> misc/archived.mp4",
            ),
            (
                item(
                    "burst2.jpg",
                    ItemStatus::Burst {
                        kept: "kept.jpg".into(),
                    },
                ),
                "SKIP burst2.jpg [burst] -> kept.jpg",
            ),
            (
                item(
                    "sim3.jpg",
                    ItemStatus::Similar {
                        kept: "kept.jpg".into(),
                    },
                ),
                "SKIP sim3.jpg [similar] -> kept.jpg",
            ),
            (
                item("notes.txt", ItemStatus::Unsupported),
                "SKIP notes.txt [unsupported]",
            ),
            (
                item("unknown.png", ItemStatus::MissingDate),
                "SKIP unknown.png [missing-date]",
            ),
            (item("link", ItemStatus::Special), "SKIP link [special]"),
            (
                item(
                    "b/x.jpg",
                    ItemStatus::Failed {
                        code: "COPY_FAILED".into(),
                        message: "disk\tfull".into(),
                    },
                ),
                "ERROR b/x.jpg [COPY_FAILED] disk\\tfull",
            ),
            (
                item(
                    "b\nx.jpg",
                    ItemStatus::Failed {
                        code: "E".into(),
                        message: "m".into(),
                    },
                ),
                "ERROR b\\nx.jpg [E] m",
            ),
        ];
        for (rec, expected) in cases {
            assert_eq!(rec.format_line(), expected);
        }
    }

    #[test]
    fn allowed_by_matrix_across_levels() {
        let levels = [
            LogLevel::Info,
            LogLevel::Skipped,
            LogLevel::Error,
            LogLevel::Issues,
        ];
        let cases: [(ItemRecord, [bool; 4]); 11] = [
            (
                item(
                    "a",
                    ItemStatus::Transferred {
                        target: "t".into(),
                        provenance: DateProvenance::ExifOriginal,
                    },
                ),
                [true, false, false, false],
            ),
            (
                item(
                    "a",
                    ItemStatus::WouldTransfer {
                        target: "t".into(),
                        provenance: DateProvenance::QuicktimeKeys,
                    },
                ),
                [true, false, false, false],
            ),
            (
                item(
                    "a",
                    ItemStatus::Moved {
                        target: "t".into(),
                        provenance: DateProvenance::ExifOriginal,
                    },
                ),
                [true, false, false, false],
            ),
            (
                item(
                    "a",
                    ItemStatus::WouldMove {
                        target: "t".into(),
                        provenance: DateProvenance::QuicktimeKeys,
                    },
                ),
                [true, false, false, false],
            ),
            (
                item(
                    "a",
                    ItemStatus::Duplicate {
                        existing: "e".into(),
                    },
                ),
                [true, true, false, true],
            ),
            (
                item(
                    "a",
                    ItemStatus::DuplicateRemoved {
                        existing: "e".into(),
                    },
                ),
                [true, true, false, true],
            ),
            (
                item(
                    "a",
                    ItemStatus::WouldRemoveDuplicate {
                        existing: "e".into(),
                    },
                ),
                [true, true, false, true],
            ),
            (
                item("a", ItemStatus::Burst { kept: "e".into() }),
                [true, true, false, true],
            ),
            (
                item("a", ItemStatus::Similar { kept: "e".into() }),
                [true, true, false, true],
            ),
            (
                item("a", ItemStatus::MissingDate),
                [true, true, false, true],
            ),
            (
                item(
                    "a",
                    ItemStatus::Failed {
                        code: "C".into(),
                        message: "m".into(),
                    },
                ),
                [true, false, true, true],
            ),
        ];
        for (rec, want) in cases {
            for (i, level) in levels.iter().enumerate() {
                assert_eq!(rec.allowed_by(*level), want[i], "level {level}");
            }
        }
    }

    #[test]
    fn run_error_record_line_and_levels() {
        let err = RunErrorRecord {
            code: "FATAL".into(),
            message: "bad\tpath".into(),
        };
        assert_eq!(err.format_line(), "RUN ERROR [FATAL] bad\\tpath");
        assert!(err.allowed_by(LogLevel::Info));
        assert!(err.allowed_by(LogLevel::Error));
        assert!(err.allowed_by(LogLevel::Issues));
        assert!(!err.allowed_by(LogLevel::Skipped));
    }

    fn best_shot_record(selected: &str) -> BestShotRecord {
        BestShotRecord {
            mode: "basic".into(),
            profile: "auto".into(),
            model_version: "basic-technical-v1".into(),
            selected_source: selected.into(),
            target: "2012/09/one.jpg".into(),
            ranked: vec![
                BestShotFrameRecord {
                    source: "a/one.jpg".into(),
                    score: 92.34,
                    confidence: 0.95,
                    reasons: vec!["good technical quality".into()],
                    face_details: vec![],
                },
                BestShotFrameRecord {
                    source: "b/two.jpg".into(),
                    score: 81.2,
                    confidence: 0.8,
                    reasons: vec![],
                    face_details: vec![],
                },
            ],
        }
    }

    #[test]
    fn best_shot_record_format_line_exact() {
        let record = best_shot_record("a/one.jpg");
        assert_eq!(
            record.format_line(),
            "BEST-SHOT mode=basic profile=auto model=basic-technical-v1 \
             selected=a/one.jpg target=2012/09/one.jpg score=92.3 \
             confidence=0.95 ranking=[a/one.jpg=92.3, b/two.jpg=81.2] \
             reasons=[good technical quality]"
        );
    }

    #[test]
    fn best_shot_record_missing_selected_frame_falls_back_to_zero() {
        let record = best_shot_record("a/missing.jpg");
        assert_eq!(
            record.format_line(),
            "BEST-SHOT mode=basic profile=auto model=basic-technical-v1 \
             selected=a/missing.jpg target=2012/09/one.jpg score=0.0 \
             confidence=0.00 ranking=[a/one.jpg=92.3, b/two.jpg=81.2] reasons=[]"
        );
    }

    #[test]
    fn best_shot_record_escapes_paths_and_text() {
        let record = BestShotRecord {
            mode: "basic".into(),
            profile: "auto".into(),
            model_version: "basic-technical-v1".into(),
            selected_source: "a/one\t.jpg".into(),
            target: "2012/09/one x.jpg".into(),
            ranked: vec![
                BestShotFrameRecord {
                    source: "a/one\t.jpg".into(),
                    score: 92.34,
                    confidence: 0.95,
                    reasons: vec!["good\nquality".into(), "sharp".into()],
                    face_details: vec![],
                },
                BestShotFrameRecord {
                    source: "b/two.jpg".into(),
                    score: 81.2,
                    confidence: 0.8,
                    reasons: vec![],
                    face_details: vec![],
                },
            ],
        };
        // Spaces are preserved by escape_path; tabs and newlines are escaped.
        assert_eq!(
            record.format_line(),
            "BEST-SHOT mode=basic profile=auto model=basic-technical-v1 \
             selected=a/one\\t.jpg target=2012/09/one x.jpg score=92.3 \
             confidence=0.95 ranking=[a/one\\t.jpg=92.3, b/two.jpg=81.2] \
             reasons=[good\\nquality; sharp]"
        );
    }

    #[test]
    fn best_shot_record_non_finite_numbers_format_as_zero() {
        let mut record = best_shot_record("a/one.jpg");
        record.ranked[0].score = f64::NAN;
        record.ranked[0].confidence = f64::INFINITY;
        record.ranked[1].score = f64::NEG_INFINITY;
        assert!(record
            .format_line()
            .contains("score=0.0 confidence=0.00 ranking=[a/one.jpg=0.0, b/two.jpg=0.0]"));
    }

    #[test]
    fn best_shot_record_face_details_appended_for_selected_frame() {
        let record = BestShotRecord {
            mode: "smart".into(),
            profile: "auto".into(),
            model_version: "smart-face-v1".into(),
            selected_source: "a/one.jpg".into(),
            target: "2012/09/one.jpg".into(),
            ranked: vec![
                BestShotFrameRecord {
                    source: "a/one.jpg".into(),
                    score: 92.34,
                    confidence: 0.95,
                    reasons: vec!["good technical quality".into()],
                    face_details: vec![
                        "face 1: score=90.0\nsmiling\tok".into(),
                        "face 2: score=80.0 looking_away=true".into(),
                    ],
                },
                BestShotFrameRecord {
                    source: "b/two.jpg".into(),
                    score: 81.2,
                    confidence: 0.8,
                    reasons: vec![],
                    face_details: vec!["face 1: nonselected detail".into()],
                },
            ],
        };
        let line = record.format_line();
        // Selected frame details are escaped (newline/tab) and joined by " | ".
        assert!(line.contains(
            "reasons=[good technical quality] faces=[face 1: score=90.0\\nsmiling\\tok \
             | face 2: score=80.0 looking_away=true]"
        ));
        // The non-selected frame's details never appear.
        assert!(!line.contains("nonselected detail"));
    }

    #[test]
    fn best_shot_record_empty_face_details_omit_faces_segment() {
        // Basic/fallback frames carry no face details: no ` faces=` segment.
        let line = best_shot_record("a/one.jpg").format_line();
        assert!(!line.contains(" faces="));
        assert!(line.ends_with("reasons=[good technical quality]"));
        // A missing selected frame also falls back to no faces segment.
        let line = best_shot_record("a/missing.jpg").format_line();
        assert!(!line.contains(" faces="));
        assert!(line.ends_with("reasons=[]"));
    }
}

#[cfg(test)]
mod tests_summary {
    use super::*;

    fn ts() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-22T09:42:12Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn summary(status: RunStatus) -> RunSummary {
        RunSummary {
            status,
            dry_run: false,
            operation: OperationMode::Copy,
            counters: RunCounters::default(),
            diagnostics: IndexDiagnostics::default(),
            timings: Timings::default(),
            started_at: ts(),
            finished_at: ts(),
        }
    }

    #[test]
    fn record_item_and_run_error_counters() {
        let mut c = RunCounters::default();
        c.record_item(
            &ItemStatus::Transferred {
                target: "t".into(),
                provenance: DateProvenance::ExifOriginal,
            },
            1000,
        );
        c.record_item(
            &ItemStatus::WouldTransfer {
                target: "t".into(),
                provenance: DateProvenance::QuicktimeKeys,
            },
            500,
        );
        c.record_item(
            &ItemStatus::Duplicate {
                existing: "e".into(),
            },
            0,
        );
        c.record_item(&ItemStatus::Burst { kept: "k".into() }, 0);
        c.record_item(&ItemStatus::Similar { kept: "k".into() }, 0);
        c.record_item(&ItemStatus::Unsupported, 0);
        c.record_item(&ItemStatus::MissingDate, 0);
        c.record_item(&ItemStatus::Special, 0);
        c.record_item(
            &ItemStatus::Failed {
                code: "C".into(),
                message: "m".into(),
            },
            0,
        );
        c.record_run_error();
        assert_eq!(
            c,
            RunCounters {
                scanned: 9,
                transferred: 1,
                would_transfer: 1,
                moved: 0,
                would_move: 0,
                duplicates: 1,
                duplicates_removed: 0,
                would_remove_duplicate: 0,
                bursts: 1,
                similars: 1,
                unsupported: 1,
                missing_date: 1,
                special: 1,
                failed: 1,
                run_errors: 1,
                bytes_transferred: 1000,
                bytes_planned: 500,
            }
        );
        assert!(c.arithmetic_valid());
        c.duplicates += 1;
        assert!(!c.arithmetic_valid());
    }

    #[test]
    fn record_duplicate_removal_counters() {
        let mut c = RunCounters::default();
        c.record_item(
            &ItemStatus::Duplicate {
                existing: "e".into(),
            },
            0,
        );
        c.record_item(
            &ItemStatus::DuplicateRemoved {
                existing: "e".into(),
            },
            10,
        );
        c.record_item(
            &ItemStatus::WouldRemoveDuplicate {
                existing: "e".into(),
            },
            20,
        );
        assert_eq!(c.scanned, 3);
        // Each duplicate outcome counts once toward `duplicates`; the
        // removal subcounters refine it without adding to the total.
        assert_eq!(c.duplicates, 3);
        assert_eq!(c.duplicates_removed, 1);
        assert_eq!(c.would_remove_duplicate, 1);
        // Subcounters are not part of the arithmetic sum, so they never
        // invalidate it on their own.
        assert!(c.arithmetic_valid());
        c.duplicates_removed += 1;
        c.would_remove_duplicate += 1;
        assert!(c.arithmetic_valid());
        c.duplicates += 1;
        assert!(!c.arithmetic_valid());
    }

    #[test]
    fn record_moved_and_would_move_counters() {
        let mut c = RunCounters::default();
        c.record_item(
            &ItemStatus::Moved {
                target: "t".into(),
                provenance: DateProvenance::ExifOriginal,
            },
            1200,
        );
        c.record_item(
            &ItemStatus::WouldMove {
                target: "t".into(),
                provenance: DateProvenance::QuicktimeKeys,
            },
            300,
        );
        assert_eq!(c.scanned, 2);
        assert_eq!(c.moved, 1);
        assert_eq!(c.would_move, 1);
        assert_eq!(c.bytes_transferred, 1200);
        assert_eq!(c.bytes_planned, 300);
        assert!(c.arithmetic_valid());
        c.would_move += 1;
        assert!(!c.arithmetic_valid());
    }

    #[test]
    fn run_phase_names_and_display() {
        let cases: [(RunPhase, &str); 6] = [
            (RunPhase::Setup, "Initialising"),
            (RunPhase::IndexRefresh, "Index refresh"),
            (RunPhase::SourceScan, "Scanning source"),
            (RunPhase::Planning, "Planning"),
            (RunPhase::Processing, "Processing"),
            (RunPhase::Finishing, "Finishing"),
        ];
        for (phase, expected) in cases {
            assert_eq!(phase.as_str(), expected);
            assert_eq!(phase.to_string(), expected);
        }
    }

    #[test]
    fn status_names_and_exit_codes() {
        assert_eq!(RunStatus::Completed.as_str(), "completed");
        assert_eq!(RunStatus::PartialError.as_str(), "partial-error");
        assert_eq!(RunStatus::Interrupted.as_str(), "interrupted");
        assert_eq!(summary(RunStatus::Completed).exit_code(), 0);
        assert_eq!(summary(RunStatus::PartialError).exit_code(), 1);
        assert_eq!(summary(RunStatus::Interrupted).exit_code(), 130);
    }

    #[test]
    fn format_summary_exact() {
        let mut s = summary(RunStatus::Completed);
        s.counters = RunCounters {
            scanned: 7,
            transferred: 3,
            duplicates: 2,
            unsupported: 1,
            missing_date: 1,
            bytes_transferred: 17000,
            ..RunCounters::default()
        };
        s.timings.total = Duration::from_millis(12);
        assert_eq!(
            s.format_summary(),
            "Status: completed\nScanned: 7  Transferred: 3  Would transfer: 0\n\
             Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0\n\
             Bursts: 0\n\
             Similar: 0\n\
             Failed: 0  Run errors: 0\nBytes transferred: 17000  Bytes planned: 0\n\
             Elapsed: 0.012s"
        );
    }

    #[test]
    fn format_summary_move_mode_inserts_moved_line() {
        let mut s = summary(RunStatus::Completed);
        s.operation = OperationMode::Move;
        s.counters = RunCounters {
            scanned: 5,
            moved: 3,
            would_move: 2,
            bytes_transferred: 900,
            ..RunCounters::default()
        };
        s.timings.total = Duration::from_millis(5);
        assert_eq!(
            s.format_summary(),
            "Status: completed\nScanned: 5  Transferred: 0  Would transfer: 0\n\
             Moved: 3  Would move: 2\n\
             Duplicates: 0  Unsupported: 0  Missing date: 0  Special: 0\n\
             Bursts: 0\n\
             Similar: 0\n\
             Failed: 0  Run errors: 0\nBytes transferred: 900  Bytes planned: 0\n\
             Elapsed: 0.005s"
        );
    }

    #[test]
    fn format_summary_duplicate_removal_line() {
        let mut s = summary(RunStatus::Completed);
        s.counters = RunCounters {
            scanned: 4,
            duplicates: 2,
            duplicates_removed: 1,
            would_remove_duplicate: 1,
            ..RunCounters::default()
        };
        s.timings.total = Duration::from_millis(3);
        assert_eq!(
            s.format_summary(),
            "Status: completed\nScanned: 4  Transferred: 0  Would transfer: 0\n\
             Duplicates: 2  Unsupported: 0  Missing date: 0  Special: 0\n\
             Duplicates removed: 1  Would remove: 1\n\
             Bursts: 0\n\
             Similar: 0\n\
             Failed: 0  Run errors: 0\nBytes transferred: 0  Bytes planned: 0\n\
             Elapsed: 0.003s"
        );
        // In move mode the new line still follows the Duplicates line.
        s.operation = OperationMode::Move;
        assert!(s
            .format_summary()
            .contains("Duplicates removed: 1  Would remove: 1\n"));
    }

    #[test]
    fn format_diagnostics_exact() {
        let mut s = summary(RunStatus::Completed);
        s.diagnostics = IndexDiagnostics {
            destination_paths_inspected: 1,
            cached_digests_reused: 2,
            destination_digests_computed: 3,
            source_hash_bytes_read: 4,
            destination_hash_bytes_read: 5,
            strict_compare_bytes_read: 6,
            copy_verify_bytes_read: 7,
        };
        s.timings = Timings {
            index_refresh: Duration::from_millis(1),
            duplicate_detection: Duration::from_millis(2),
            metadata_extraction: Duration::from_millis(3),
            transfer: Duration::from_millis(4),
            ..Timings::default()
        };
        let expected = [
            "Index diagnostics",
            "Destination media paths inspected: 1",
            "Cached digests reused during refresh: 2",
            "Destination digests newly computed: 3",
            "Source payload bytes read for preflight hashing: 4",
            "Destination payload bytes read for duplicate hashing: 5",
            "Strict comparison bytes read from destination: 6",
            "New copy verification bytes read: 7",
            "Elapsed (index refresh): 0.001s",
            "Elapsed (duplicate detection): 0.002s",
            "Elapsed (metadata extraction): 0.003s",
            "Elapsed (transfer): 0.004s",
        ]
        .join("\n");
        assert_eq!(s.format_diagnostics(), expected);
    }

    #[test]
    fn report_header_modes_and_footer() {
        for (dry_run, mode) in [(false, "real"), (true, "dry-run")] {
            let got = format_report_header(&ReportHeader {
                dry_run,
                log_level: LogLevel::Info,
                start_time: ts(),
                source: Path::new("src\nline"),
                destination: Path::new("dst"),
            });
            assert_eq!(
                got,
                format!(
                    "Pixmov report\n{mode}\nLog level: info\nStart: 2026-12-22T09:42:12Z\n\
                    Source: src\\nline\nDestination: dst"
                )
            );
        }
        let footer = format_report_footer(&summary(RunStatus::Completed));
        assert!(footer.starts_with("End: 2026-12-22T09:42:12Z"));
        assert!(footer.contains(&summary(RunStatus::Completed).format_summary()));
        assert!(footer.contains(&summary(RunStatus::Completed).format_diagnostics()));
    }
}
