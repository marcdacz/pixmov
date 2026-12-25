#![allow(dead_code)]

//! NDJSON event sink: emits one JSON object per line to the terminal writer
//! and mirrors itemized report lines (header, records, footer) to an optional
//! report file, honoring the configured report log level.

use std::fs::File;
use std::io::{self, Write};

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::json;

use pixmov_core::config::{LogLevel, OperationMode};
use pixmov_core::engine::EventSink;
use pixmov_core::report::{
    escape_path, escape_text, format_report_footer, format_report_header, BestShotRecord,
    ItemRecord, ItemStatus, ReportHeader, RunErrorRecord, RunPhase, RunSummary,
};

/// An [`EventSink`] that writes newline-delimited JSON events to `out` and,
/// when a report file is configured, the classic escaped report lines to it.
pub struct JsonSink<W: Write> {
    out: W,
    report_file: Option<File>,
    log_level: LogLevel,
}

impl<W: Write> JsonSink<W> {
    /// Create a sink writing JSON events to `out`, report lines to
    /// `report_file` when present, filtering reports at `log_level`.
    pub fn new(out: W, report_file: Option<File>, log_level: LogLevel) -> Self {
        Self {
            out,
            report_file,
            log_level,
        }
    }

    /// Write the report-file header (when a report file is open) and the
    /// `start` JSON event announcing the run.
    pub fn write_start(
        &mut self,
        dry_run: bool,
        operation: OperationMode,
        source: &std::path::Path,
        destination: &std::path::Path,
        started_at: DateTime<Utc>,
    ) -> io::Result<()> {
        if let Some(file) = &mut self.report_file {
            let header = format_report_header(&ReportHeader {
                dry_run,
                log_level: self.log_level,
                start_time: started_at,
                source,
                destination,
            });
            writeln!(file, "{header}")?;
            file.flush()?;
        }
        self.write_json(&json!({
            "type": "start",
            "version": pixmov_core::version(),
            "mode": if dry_run { "dry-run" } else { "real" },
            "operation": operation.as_str(),
            "log_level": self.log_level.as_str(),
            "source": escape_path(source),
            "destination": escape_path(destination),
            "started_at": started_at.to_rfc3339_opts(SecondsFormat::Secs, true),
        }))
    }

    /// Write the report-file footer (when a report file is open), then the
    /// `summary` JSON event, flushing both writers.
    pub fn write_summary(&mut self, summary: &RunSummary) -> io::Result<()> {
        if let Some(file) = &mut self.report_file {
            let footer = format_report_footer(summary);
            file.write_all(footer.as_bytes())?;
            file.write_all(b"\n")?;
            file.flush()?;
        }
        let counters = &summary.counters;
        let diagnostics = &summary.diagnostics;
        let timings = &summary.timings;
        self.write_json(&json!({
            "type": "summary",
            "status": summary.status.as_str(),
            "exit_code": summary.exit_code(),
            "dry_run": summary.dry_run,
            "operation": summary.operation.as_str(),
            "counters": {
                "scanned": counters.scanned,
                "transferred": counters.transferred,
                "would_transfer": counters.would_transfer,
                "moved": counters.moved,
                "would_move": counters.would_move,
                "duplicates": counters.duplicates,
                "duplicates_removed": counters.duplicates_removed,
                "would_remove_duplicate": counters.would_remove_duplicate,
                "bursts": counters.bursts,
                "similars": counters.similars,
                "unsupported": counters.unsupported,
                "missing_date": counters.missing_date,
                "special": counters.special,
                "failed": counters.failed,
                "run_errors": counters.run_errors,
                "bytes_transferred": counters.bytes_transferred,
                "bytes_planned": counters.bytes_planned,
            },
            "diagnostics": {
                "destination_paths_inspected": diagnostics.destination_paths_inspected,
                "cached_digests_reused": diagnostics.cached_digests_reused,
                "destination_digests_computed": diagnostics.destination_digests_computed,
                "source_hash_bytes_read": diagnostics.source_hash_bytes_read,
                "destination_hash_bytes_read": diagnostics.destination_hash_bytes_read,
                "strict_compare_bytes_read": diagnostics.strict_compare_bytes_read,
                "copy_verify_bytes_read": diagnostics.copy_verify_bytes_read,
            },
            "timings": {
                "index_refresh": timings.index_refresh.as_secs_f64(),
                "duplicate_detection": timings.duplicate_detection.as_secs_f64(),
                "metadata_extraction": timings.metadata_extraction.as_secs_f64(),
                "transfer": timings.transfer.as_secs_f64(),
                "total": timings.total.as_secs_f64(),
            },
            "started_at": summary
                .started_at
                .to_rfc3339_opts(SecondsFormat::Secs, true),
            "finished_at": summary
                .finished_at
                .to_rfc3339_opts(SecondsFormat::Secs, true),
        }))?;
        self.out.flush()
    }

    /// Append one escaped report line to the report file when `allowed` and
    /// a report file is open, flushing after the write.
    fn write_report_line(&mut self, line: &str, allowed: bool) -> io::Result<()> {
        if allowed {
            if let Some(file) = &mut self.report_file {
                file.write_all(line.as_bytes())?;
                file.write_all(b"\n")?;
                file.flush()?;
            }
        }
        Ok(())
    }

    /// Serialize `value` to one JSON line and write it to `out`. Serialization
    /// failures are mapped to a generic I/O error.
    fn write_json(&mut self, value: &serde_json::Value) -> io::Result<()> {
        let text = serde_json::to_string(value).map_err(|e| io::Error::other(e.to_string()))?;
        writeln!(self.out, "{text}")
    }
}

impl<W: Write> EventSink for JsonSink<W> {
    fn on_item(&mut self, record: &ItemRecord) -> io::Result<()> {
        let mut value = json!({
            "type": "item",
            "source": escape_path(&record.source),
            "size_bytes": record.size_bytes,
        });
        match &record.status {
            ItemStatus::Transferred { target, provenance } => {
                value["status"] = json!("copy");
                value["target"] = json!(escape_path(target));
                value["provenance"] = json!(provenance.as_str());
            }
            ItemStatus::WouldTransfer { target, provenance } => {
                value["status"] = json!("plan");
                value["target"] = json!(escape_path(target));
                value["provenance"] = json!(provenance.as_str());
            }
            ItemStatus::Moved { target, provenance } => {
                value["status"] = json!("move");
                value["target"] = json!(escape_path(target));
                value["provenance"] = json!(provenance.as_str());
            }
            ItemStatus::WouldMove { target, provenance } => {
                value["status"] = json!("would_move");
                value["target"] = json!(escape_path(target));
                value["provenance"] = json!(provenance.as_str());
            }
            ItemStatus::Duplicate { existing } => {
                value["status"] = json!("duplicate");
                value["existing"] = json!(escape_path(existing));
            }
            ItemStatus::DuplicateRemoved { existing } => {
                value["status"] = json!("duplicate_removed");
                value["existing"] = json!(escape_path(existing));
            }
            ItemStatus::WouldRemoveDuplicate { existing } => {
                value["status"] = json!("would_remove_duplicate");
                value["existing"] = json!(escape_path(existing));
            }
            ItemStatus::Burst { kept } => {
                value["status"] = json!("burst");
                value["kept"] = json!(escape_path(kept));
            }
            ItemStatus::Similar { kept } => {
                value["status"] = json!("similar");
                value["kept"] = json!(escape_path(kept));
            }
            ItemStatus::Unsupported => value["status"] = json!("unsupported"),
            ItemStatus::MissingDate => value["status"] = json!("missing-date"),
            ItemStatus::Special => value["status"] = json!("special"),
            ItemStatus::Failed { code, message } => {
                value["status"] = json!("error");
                value["code"] = json!(code);
                value["message"] = json!(escape_text(message));
            }
        }
        self.write_json(&value)?;
        self.write_report_line(&record.format_line(), record.allowed_by(self.log_level))
    }

    fn on_run_error(&mut self, record: &RunErrorRecord) -> io::Result<()> {
        self.write_json(&json!({
            "type": "run_error",
            "code": record.code,
            "message": escape_text(&record.message),
        }))?;
        self.write_report_line(&record.format_line(), record.allowed_by(self.log_level))
    }

    fn on_best_shot(&mut self, record: &BestShotRecord) -> io::Result<()> {
        let ranked: Vec<serde_json::Value> = record
            .ranked
            .iter()
            .map(|f| {
                json!({
                    "source": escape_path(&f.source),
                    "score": f.score,
                    "confidence": f.confidence,
                    "reasons": f.reasons.iter().map(|r| escape_text(r)).collect::<Vec<_>>(),
                    "faces": f.face_details.iter().map(|d| escape_text(d)).collect::<Vec<_>>(),
                })
            })
            .collect();
        self.write_json(&json!({
            "type": "best_shot",
            "mode": record.mode,
            "profile": record.profile,
            "model_version": record.model_version,
            "selected_source": escape_path(&record.selected_source),
            "target": escape_path(&record.target),
            "ranked": ranked,
        }))?;
        self.write_report_line(&record.format_line(), self.log_level.allows_transfer())
    }

    fn on_phase(&mut self, phase: RunPhase) -> io::Result<()> {
        self.write_json(&json!({
            "type": "phase",
            "phase": phase.as_str(),
        }))
    }

    fn on_source_scanned(&mut self, total_entries: usize, photo_entries: usize) -> io::Result<()> {
        self.write_json(&json!({
            "type": "source_scanned",
            "total_entries": total_entries,
            "photo_entries": photo_entries,
        }))
    }

    fn on_planning_progress(&mut self, done: usize, total: usize) -> io::Result<()> {
        self.write_json(&json!({
            "type": "planning_progress",
            "done": done,
            "total": total,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use pixmov_core::metadata::DateProvenance;
    use pixmov_core::report::{
        BestShotFrameRecord, IndexDiagnostics, RunCounters, RunStatus, Timings,
    };
    use std::path::Path;
    use std::time::Duration;

    fn ts() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 22, 9, 42, 12).unwrap()
    }

    fn item(source: &str, status: ItemStatus, size: u64) -> ItemRecord {
        ItemRecord {
            source: source.into(),
            status,
            size_bytes: size,
        }
    }

    /// A writer whose every write fails, used to exercise error propagation.
    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("down"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn summary() -> RunSummary {
        RunSummary {
            status: RunStatus::Completed,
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
    fn write_errors_propagate() {
        // A failing terminal writer propagates through start and summary.
        let mut sink = JsonSink::new(FailingWriter, None, LogLevel::Info);
        assert!(sink
            .write_start(
                false,
                OperationMode::Copy,
                Path::new("/src"),
                Path::new("/dst"),
                ts()
            )
            .is_err());
        assert!(sink.write_summary(&summary()).is_err());

        // A read-only report file fails the header write as well.
        let named = tempfile::NamedTempFile::new().unwrap();
        let read_only = File::open(named.path()).unwrap();
        let mut sink2 = JsonSink::new(Vec::new(), Some(read_only), LogLevel::Info);
        assert!(sink2
            .write_start(
                false,
                OperationMode::Copy,
                Path::new("/src"),
                Path::new("/dst"),
                ts()
            )
            .is_err());
    }

    #[test]
    fn writes_ndjson_events_and_summary() {
        let started = ts();
        let mut buf = Vec::new();
        {
            let mut sink = JsonSink::new(&mut buf, None, LogLevel::Info);
            sink.write_start(
                false,
                OperationMode::Copy,
                Path::new("/src"),
                Path::new("/dst"),
                started,
            )
            .unwrap();
            sink.on_phase(RunPhase::Planning).unwrap();
            sink.on_source_scanned(5, 2).unwrap();
            sink.on_planning_progress(1, 2).unwrap();
            sink.on_item(&item(
                "a.jpg",
                ItemStatus::Transferred {
                    target: "x.jpg".into(),
                    provenance: DateProvenance::ExifOriginal,
                },
                10,
            ))
            .unwrap();
            sink.on_item(&item(
                "b.jpg",
                ItemStatus::Failed {
                    code: "BAD".into(),
                    message: "x\ny".into(),
                },
                0,
            ))
            .unwrap();
            sink.on_run_error(&RunErrorRecord {
                code: "RUNX".into(),
                message: "bad".into(),
            })
            .unwrap();
            sink.write_summary(&RunSummary {
                status: RunStatus::Completed,
                dry_run: false,
                operation: OperationMode::Copy,
                counters: RunCounters {
                    scanned: 2,
                    transferred: 1,
                    failed: 1,
                    bytes_transferred: 10,
                    ..Default::default()
                },
                diagnostics: IndexDiagnostics::default(),
                timings: Timings {
                    total: Duration::from_millis(1500),
                    ..Default::default()
                },
                started_at: started,
                finished_at: started,
            })
            .unwrap();
        }
        let events: Vec<serde_json::Value> = String::from_utf8(buf)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 8);
        assert_eq!(events[0]["type"], json!("start"));
        assert_eq!(events[0]["version"], json!("0.1.0"));
        assert_eq!(events[0]["mode"], json!("real"));
        assert_eq!(events[0]["log_level"], json!("info"));
        assert_eq!(events[0]["source"], json!("/src"));
        assert_eq!(events[1]["phase"], json!("Planning"));
        assert_eq!(events[2]["total_entries"], json!(5));
        assert_eq!(events[3]["done"], json!(1));
        assert_eq!(events[3]["total"], json!(2));
        assert_eq!(events[4]["status"], json!("copy"));
        assert_eq!(events[4]["target"], json!("x.jpg"));
        assert_eq!(events[4]["provenance"], json!("exif-original"));
        assert_eq!(events[4]["size_bytes"], json!(10));
        assert_eq!(events[5]["status"], json!("error"));
        assert_eq!(events[5]["code"], json!("BAD"));
        assert_eq!(events[5]["message"], json!("x\\ny"));
        assert_eq!(events[6]["type"], json!("run_error"));
        assert_eq!(events[6]["code"], json!("RUNX"));
        assert_eq!(events[7]["type"], json!("summary"));
        assert_eq!(events[7]["status"], json!("completed"));
        assert_eq!(events[7]["exit_code"], json!(0));
        assert_eq!(events[7]["counters"]["transferred"], json!(1));
        assert_eq!(events[7]["counters"]["bytes_transferred"], json!(10));
        assert_eq!(events[7]["timings"]["total"].as_f64().unwrap(), 1.5);
        assert_eq!(events[7]["dry_run"], json!(false));
        assert_eq!(events[7]["operation"], json!("copy"));
    }

    #[test]
    fn move_mode_events_and_summary() {
        // Move-mode runs report "operation": "move" in the start and summary
        // events, item events carry "move"/"would_move" statuses, and the
        // moved/would_move counters are emitted.
        let started = ts();
        let mut buf = Vec::new();
        {
            let mut sink = JsonSink::new(&mut buf, None, LogLevel::Info);
            sink.write_start(
                true,
                OperationMode::Move,
                Path::new("/src"),
                Path::new("/dst"),
                started,
            )
            .unwrap();
            sink.on_item(&item(
                "a.jpg",
                ItemStatus::Moved {
                    target: "x.jpg".into(),
                    provenance: DateProvenance::ExifOriginal,
                },
                10,
            ))
            .unwrap();
            sink.on_item(&item(
                "b.jpg",
                ItemStatus::WouldMove {
                    target: "y.jpg".into(),
                    provenance: DateProvenance::MtimeUtc,
                },
                20,
            ))
            .unwrap();
            sink.write_summary(&RunSummary {
                status: RunStatus::Completed,
                dry_run: true,
                operation: OperationMode::Move,
                counters: RunCounters {
                    moved: 1,
                    would_move: 1,
                    ..Default::default()
                },
                diagnostics: IndexDiagnostics::default(),
                timings: Timings::default(),
                started_at: started,
                finished_at: started,
            })
            .unwrap();
        }
        let events: Vec<serde_json::Value> = String::from_utf8(buf)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events[0]["type"], json!("start"));
        assert_eq!(events[0]["mode"], json!("dry-run"));
        assert_eq!(events[0]["operation"], json!("move"));
        assert_eq!(events[1]["status"], json!("move"));
        assert_eq!(events[1]["target"], json!("x.jpg"));
        assert_eq!(events[1]["provenance"], json!("exif-original"));
        assert_eq!(events[2]["status"], json!("would_move"));
        assert_eq!(events[2]["target"], json!("y.jpg"));
        assert_eq!(events[2]["provenance"], json!("mtime-utc"));
        assert_eq!(events[3]["operation"], json!("move"));
        assert_eq!(events[3]["counters"]["moved"], json!(1));
        assert_eq!(events[3]["counters"]["would_move"], json!(1));
    }

    #[test]
    fn duplicate_removal_events_and_summary_counters() {
        // Clean-source-duplicates outcomes stream "duplicate_removed" and
        // "would_remove_duplicate" item events with the escaped existing
        // destination path, and the summary carries the new counters.
        let started = ts();
        let mut buf = Vec::new();
        {
            let mut sink = JsonSink::new(&mut buf, None, LogLevel::Info);
            sink.on_item(&item(
                "a.jpg",
                ItemStatus::DuplicateRemoved {
                    existing: "old dir/kept.jpg".into(),
                },
                10,
            ))
            .unwrap();
            sink.on_item(&item(
                "b.jpg",
                ItemStatus::WouldRemoveDuplicate {
                    existing: "new\nline.jpg".into(),
                },
                20,
            ))
            .unwrap();
            sink.write_summary(&RunSummary {
                status: RunStatus::Completed,
                dry_run: true,
                operation: OperationMode::Copy,
                counters: RunCounters {
                    scanned: 2,
                    duplicates: 2,
                    duplicates_removed: 1,
                    would_remove_duplicate: 1,
                    ..Default::default()
                },
                diagnostics: IndexDiagnostics::default(),
                timings: Timings::default(),
                started_at: started,
                finished_at: started,
            })
            .unwrap();
        }
        let events: Vec<serde_json::Value> = String::from_utf8(buf)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["type"], json!("item"));
        assert_eq!(events[0]["source"], json!("a.jpg"));
        assert_eq!(events[0]["status"], json!("duplicate_removed"));
        assert_eq!(events[0]["existing"], json!("old dir/kept.jpg"));
        assert_eq!(events[0]["size_bytes"], json!(10));
        assert_eq!(events[1]["type"], json!("item"));
        assert_eq!(events[1]["source"], json!("b.jpg"));
        assert_eq!(events[1]["status"], json!("would_remove_duplicate"));
        // The existing path is escaped like every other path field.
        assert_eq!(events[1]["existing"], json!("new\\nline.jpg"));
        assert_eq!(events[1]["size_bytes"], json!(20));
        assert_eq!(events[2]["type"], json!("summary"));
        assert_eq!(events[2]["counters"]["duplicates"], json!(2));
        assert_eq!(events[2]["counters"]["duplicates_removed"], json!(1));
        assert_eq!(events[2]["counters"]["would_remove_duplicate"], json!(1));
    }

    #[test]
    fn report_file_filtering_and_footer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.txt");
        let mut buf = Vec::new();
        {
            let mut sink = JsonSink::new(
                &mut buf,
                Some(File::create(&path).unwrap()),
                LogLevel::Skipped,
            );
            sink.write_start(
                true,
                OperationMode::Copy,
                Path::new("src\nline"),
                Path::new("/dst"),
                ts(),
            )
            .unwrap();
            sink.on_item(&item(
                "t.jpg",
                ItemStatus::Transferred {
                    target: "x.jpg".into(),
                    provenance: DateProvenance::ExifOriginal,
                },
                5,
            ))
            .unwrap();
            sink.on_item(&item(
                "a.jpg",
                ItemStatus::Duplicate {
                    existing: "old.jpg".into(),
                },
                3,
            ))
            .unwrap();
            sink.on_run_error(&RunErrorRecord {
                code: "E1".into(),
                message: "oops".into(),
            })
            .unwrap();
            sink.write_summary(&RunSummary {
                status: RunStatus::Completed,
                dry_run: true,
                operation: OperationMode::Copy,
                counters: RunCounters::default(),
                diagnostics: IndexDiagnostics::default(),
                timings: Timings::default(),
                started_at: ts(),
                finished_at: ts(),
            })
            .unwrap();
        }
        let report = std::fs::read_to_string(&path).unwrap();
        assert!(report.contains("Pixmov report\ndry-run\nLog level: skipped"));
        assert!(report.contains("Source: src\\nline"));
        assert!(report.contains("SKIP a.jpg [duplicate] -> old.jpg"));
        assert!(!report.contains("COPY"));
        assert!(!report.contains("RUN ERROR"));
        assert!(report.contains("End: 2026-12-22T09:42:12Z"));
        assert!(report.contains("Status: completed"));
        assert!(report.contains("Index diagnostics"));
        let json_out = String::from_utf8(buf).unwrap();
        assert!(
            json_out.contains("\"type\":\"start\"") && json_out.contains("\"type\":\"summary\"")
        );
    }

    fn best_shot_sample() -> BestShotRecord {
        BestShotRecord {
            mode: "basic".into(),
            profile: "auto".into(),
            model_version: "basic-technical-v1".into(),
            selected_source: Path::new("card/b.jpg").to_path_buf(),
            target: Path::new("2012-09-09 07.36.11.jpg").to_path_buf(),
            ranked: vec![
                BestShotFrameRecord {
                    source: Path::new("card/b.jpg").to_path_buf(),
                    score: 92.34,
                    confidence: 0.95,
                    reasons: vec!["good technical quality".into()],
                    face_details: vec!["face 1: score=90.0\nsmiling\tok".into()],
                },
                BestShotFrameRecord {
                    source: Path::new("card/a.jpg").to_path_buf(),
                    score: 81.2,
                    confidence: 0.8,
                    reasons: vec!["soft focus".into()],
                    face_details: vec![],
                },
            ],
        }
    }

    #[test]
    fn best_shot_event_and_report_line() {
        // Info level: the event streams to stdout and the report line is
        // written to the report file.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.txt");
        let mut buf = Vec::new();
        {
            let mut sink =
                JsonSink::new(&mut buf, Some(File::create(&path).unwrap()), LogLevel::Info);
            sink.on_best_shot(&best_shot_sample()).unwrap();
        }
        let events: Vec<serde_json::Value> = String::from_utf8(buf)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 1);
        let ev = &events[0];
        assert_eq!(ev["type"], json!("best_shot"));
        assert_eq!(ev["mode"], json!("basic"));
        assert_eq!(ev["profile"], json!("auto"));
        assert_eq!(ev["model_version"], json!("basic-technical-v1"));
        assert_eq!(ev["selected_source"], json!("card/b.jpg"));
        assert_eq!(ev["target"], json!("2012-09-09 07.36.11.jpg"));
        // Ranked order, scores, confidences, and reasons are preserved.
        let ranked = ev["ranked"].as_array().unwrap();
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0]["source"], json!("card/b.jpg"));
        assert_eq!(ranked[0]["score"].as_f64().unwrap(), 92.34);
        assert_eq!(ranked[0]["confidence"].as_f64().unwrap(), 0.95);
        assert_eq!(ranked[0]["reasons"], json!(["good technical quality"]));
        // Face details map to escaped "faces" arrays; frames without details
        // carry an empty array.
        assert_eq!(
            ranked[0]["faces"],
            json!(["face 1: score=90.0\\nsmiling\\tok"])
        );
        assert_eq!(ranked[1]["source"], json!("card/a.jpg"));
        assert_eq!(ranked[1]["score"].as_f64().unwrap(), 81.2);
        assert_eq!(ranked[1]["confidence"].as_f64().unwrap(), 0.8);
        assert_eq!(ranked[1]["reasons"], json!(["soft focus"]));
        assert_eq!(ranked[1]["faces"], json!([]));
        let report = std::fs::read_to_string(&path).unwrap();
        assert!(report.contains(
            "BEST-SHOT mode=basic profile=auto model=basic-technical-v1 \
             selected=card/b.jpg target=2012-09-09 07.36.11.jpg"
        ));
        assert!(report.contains("score=92.3 confidence=0.95"));
        assert!(report.contains("ranking=[card/b.jpg=92.3, card/a.jpg=81.2]"));
        assert!(report.contains("reasons=[good technical quality]"));
        // The selected frame's face details append a trailing faces segment.
        assert!(report.contains("faces=[face 1: score=90.0\\nsmiling\\tok]"));
        // Skipped level: the JSON event still streams, but no report line.
        let skipped = dir.path().join("skipped.txt");
        let mut buf2 = Vec::new();
        {
            let mut sink = JsonSink::new(
                &mut buf2,
                Some(File::create(&skipped).unwrap()),
                LogLevel::Skipped,
            );
            sink.on_best_shot(&best_shot_sample()).unwrap();
        }
        assert!(String::from_utf8(buf2)
            .unwrap()
            .contains("\"type\":\"best_shot\""));
        assert!(std::fs::read_to_string(&skipped).unwrap().is_empty());
    }
}
