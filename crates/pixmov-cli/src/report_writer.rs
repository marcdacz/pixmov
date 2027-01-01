//! Shared report-file writing helpers for the CLI output sinks. Filtering and
//! routing stay with each sink; the helpers only handle the optional report
//! file.

use pixmov_core::report::{format_report_footer, RunSummary};
use std::fs::File;
use std::io::{self, Write};

/// Append `line` plus a newline to the optional report file when `allowed`,
/// flushing after the write.
pub(crate) fn write_report_line(
    file: &mut Option<File>,
    line: &str,
    allowed: bool,
) -> io::Result<()> {
    if !allowed {
        return Ok(());
    }
    if let Some(file) = file {
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()?;
    }
    Ok(())
}

/// Append the run summary footer plus a newline to the optional report file,
/// flushing after the write.
pub(crate) fn write_footer(file: &mut Option<File>, summary: &RunSummary) -> io::Result<()> {
    if let Some(file) = file {
        let footer = format_report_footer(summary);
        file.write_all(footer.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use pixmov_core::config::OperationMode;
    use pixmov_core::report::{IndexDiagnostics, RunCounters, RunStatus, Timings};
    use std::fs;
    use tempfile::tempdir;

    fn summary_default() -> RunSummary {
        let ts = Utc.with_ymd_and_hms(2026, 12, 22, 9, 42, 12).unwrap();
        RunSummary {
            status: RunStatus::Completed,
            dry_run: false,
            operation: OperationMode::Copy,
            counters: RunCounters::default(),
            diagnostics: IndexDiagnostics::default(),
            timings: Timings::default(),
            started_at: ts,
            finished_at: ts,
        }
    }

    #[test]
    fn report_line_and_footer_append_exact_bytes_with_newline() {
        // std::fs::File has no userspace buffer, so reading through a second
        // handle while the writer is still open proves the bytes (and the
        // flush) landed.
        let dir = tempdir().unwrap();
        let log = dir.path().join("report.log");
        let mut file = Some(fs::File::create(&log).unwrap());
        write_report_line(&mut file, "COPY a.jpg -> x.jpg", true).unwrap();
        write_footer(&mut file, &summary_default()).unwrap();
        let expected = format!(
            "COPY a.jpg -> x.jpg\n{}\n",
            format_report_footer(&summary_default())
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), expected);
    }

    #[test]
    fn missing_report_file_returns_ok() {
        let mut file: Option<File> = None;
        write_report_line(&mut file, "COPY a.jpg -> x.jpg", true).unwrap();
        write_footer(&mut file, &summary_default()).unwrap();
    }

    #[test]
    fn disallowed_line_writes_nothing() {
        let dir = tempdir().unwrap();
        let log = dir.path().join("report.log");
        let mut file = Some(fs::File::create(&log).unwrap());
        write_report_line(&mut file, "COPY a.jpg -> x.jpg", false).unwrap();
        assert_eq!(fs::metadata(&log).unwrap().len(), 0);
    }
}
