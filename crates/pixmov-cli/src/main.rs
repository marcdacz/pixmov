//! pixmov CLI: argument definition, help text, and option/config resolution.
//!
//! `--output` selects the reporting mode: `tui` (the default, an interactive
//! dashboard when stdout is a terminal), `plain`, or `json` (NDJSON event
//! stream). Plain terminal item output is on by default (one line per item);
//! `-q/--quiet` hides per-item lines while failures and the summary still
//! print. `-v/--verbose` is accepted for compatibility and conflicts with
//! `--quiet`.

mod tui;

use clap::Parser;
use pixmov_core::bestshot::{BestShotMode, BestShotProfile};
use pixmov_core::config::{
    load_config_file, resolve_settings, ConfigFile, ConfigOverrides, LogLevel, MissingDatePolicy,
    OperationMode,
};
use pixmov_core::engine::RunOptions;
use pixmov_core::template::NameTemplate;

use pixmov_core::engine::EventSink;
use pixmov_core::engine::{execute, open_report_file, validate_setup};
use pixmov_core::metadata::ExifToolProvider;
use pixmov_core::report::{format_report_header, ReportHeader};
use pixmov_core::report::{BestShotRecord, ItemRecord, ItemStatus, RunErrorRecord, RunSummary};
use std::fs::File;
use std::io::{self, IsTerminal, Write};

use std::ffi::OsString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::json::JsonSink;

mod json;
mod report_writer;

const AFTER_HELP: &str = "\
CONFIGURATION

  pixmov reads optional TOML settings from the file given by --config
  (conventional name: pixmov.conf). Supported keys:

    template       Complete destination naming template.
                   Default: {YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}
    missing_date   Missing capture date policy: \"mtime\" (default, local wall
                   time), \"mtime-utc\" (UTC), or \"skip\" (omit files without
                   a capture date).
    log_level      Report filter: \"info\" (default), \"skipped\", \"error\" or \"issues\".
    mode           Operation mode: \"copy\" (default) or \"move\". \"--mode move\"
                   (config key mode = \"move\") removes source files only after
                   a verified copy in DESTINATION; skipped items remain.
    skip_bursts    Skip burst frames (boolean, default true). Set false, or
                   pass --keep-bursts, to import every burst frame.
    clean_source_duplicates  Remove source files whose content matches an
                            existing destination file (boolean, default
                            false); see CLEAN SOURCE DUPLICATES.
    reclassify     Detect the actual media format and use its canonical
                   destination extension/metadata kind (boolean, default
                   true). Set false or pass --no-reclassify to require the
                   source extension to match ExifTool's FileType.
    inplace        Write directly into an exclusively created final target
                   instead of staging (boolean, default false). Faster on
                   FAT/exFAT; the target is visible while copying and a
                   crash may leave a partial target; existing targets are
                   never overwritten. Pass --inplace to enable.
    burst_window_seconds  Burst candidate capture-time window in seconds
                          (number, default 2).
    burst_threshold       Maximum perceptual-hash Hamming distance for burst
                          similarity (integer 0-64, default 12).
    best_shot             Best-shot selection mode: \"off\", \"basic\"
                          (default), or \"smart\" (bundled local face model).
    best_shot_profile     Best-shot profile: \"auto\" (default), \"portrait\",
                          or \"group\".

  Precedence: CLI options override the configuration file, which overrides defaults.

  Example pixmov.conf:

    # pixmov.conf
    template = \"{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}\"
    # Default is \"mtime\" (local file modification time); \"mtime-utc\" uses
    # UTC; \"skip\" disables the fallback.
    missing_date = \"mtime\"
    log_level = \"info\"
    # Default is \"copy\"; \"move\" removes sources after verified copies.
    mode = \"copy\"
    skip_bursts = true
    # Default is false; true removes sources verified as duplicates of
    # destination files (see CLEAN SOURCE DUPLICATES).
    clean_source_duplicates = false
    # Default is true; false requires extensions to match detected formats.
    reclassify = true
    # Default is false; true writes directly into the final target instead
    # of staging (faster on FAT/exFAT; see --inplace).
    inplace = false
    burst_window_seconds = 2
    burst_threshold = 12
    # Default is \"basic\"; \"smart\" uses the bundled local face model.
    best_shot = \"basic\"
    # Default is \"auto\"; \"portrait\" and \"group\" weight scoring.
    best_shot_profile = \"auto\"

NAMING

  Templates are relative to DESTINATION and mix literal text with tokens.
  For a photo captured on September 9, 2012 at 07:36:11 (IMG_0001.jpg):

    {YYYY}   Year (2012)
    {MM}     Month (09)
    {MMM}    Month abbreviation, fixed English names (Sep)
    {DD}     Day (09)
    {HH}     Hour, 24-hour clock (07)
    {mm}     Minute (36)
    {ss}     Second (11)
    {ext}    Lowercase original extension (jpg)

  The default template renders that capture as \"2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg\".

  Rules:
    - Patterns are relative; empty, \".\" and \"..\" segments are rejected, as
      are absolute paths, unknown tokens, unbalanced braces, \".pixmov\".
    - The filename pattern is a single name and must end in \".{ext}\".
    - \"--folder-format .\" places files directly in the destination root.
    - \"--template\" is mutually exclusive with \"--folder-format\" and
      \"--file-format\", which may be combined with each other and --config.

MEDIA FORMATS

  Photos: .jpg .jpeg .png .heic .heif .tif .tiff .dng .gif .bmp
  Camera RAW: .nef .nrw .cr2 .cr3 .crw .arw .sr2 .srf .raf .orf .rw2 .rwl
              .pef .srw .x3f .3fr .iiq .mrw
  Videos: .mov .mp4 .m4v .avi .3gp .3g2 .mpg .mpeg .wmv .flv .mkv
  Capture dates come from EXIF/XMP (photos and RAW; GIF when present) or
  QuickTime keys (videos; AVI falls back to RIFF DateCreated,
  WMV to ASF CreationDate, and MKV to Matroska Info DateTimeOriginal).
  MPEG/FLV carry no embedded date and use the missing_date fallback; other
  files are unsupported.
  RAW files are copied unchanged; burst/best-shot analysis uses embedded
  ExifTool previews (JpgFromRaw/PreviewImage/JpgFromRaw2/ThumbnailImage) and
  does not perform full RAW sensor development.

  By default, --reclassify detects the actual media format from file content
  and corrects the destination extension while capturing metadata (for
  example TIFF data named .jpg is copied as .tif, 3GP data named .mov as
  .3gp, and a JPEG named .bin as .jpg). AppleDouble/MacOS sidecars and
  obvious junk names (.DS_Store, ._*, Thumbs.db, desktop.ini, .localized) are
  ignored and skipped, and other files whose actual format is not supported
  remain unsupported. Use
  --no-reclassify (or reclassify = false) to require the source extension to
  match the detected format.

DUPLICATE DETECTION

  A destination-local SQLite index of file signatures and BLAKE3-256
  digests lives at DESTINATION/.pixmov/index.sqlite3; files whose size
  and digest match an existing destination file are skipped, never
  overwritten. \"--verify-duplicates\" byte-compares matching candidates
  before skipping. \"--rebuild-index\" discards cached fingerprints and
  rebuilds from destination contents (in memory with \"--dry-run\").

CLEAN SOURCE DUPLICATES

  By default, a source file detected as a duplicate of an existing
  destination file is skipped and left in the source. With
  --clean-source-duplicates (config key clean_source_duplicates = true), a
  source file is removed only after a destination file is verified to match
  it. Only verified duplicate sources are ever removed; burst, similar,
  unsupported, missing-date, and error sources are never touched. In a dry
  run, duplicate sources are reported without being deleted.

BURSTS

  Photos from the same source folder are grouped into bursts. Photos with
  an explicit burst ID (Apple BurstUUID, Google BurstID, or GCreations
  CameraBurstID) group together regardless of capture time or visual
  similarity. Without an explicit ID, photos form an inferred burst only
  when they share the same camera identity (Make, Model, Serial), their
  capture timestamps fall within burst_window_seconds of each other
  (SubSecTimeOriginal adds sub-second precision), and their perceptual
  hashes (dHash64) differ by a Hamming distance <= burst_threshold.
  Frames cluster around a fixed leader/representative, so near-identical
  frames never chain transitively into one group.

  By default the kept frame of each group is chosen by best-shot selection
  (default \"basic\" technical ranking; see BEST SHOT) and later frames are
  skipped, printed as \"SKIP <file> [burst] -> <kept target>\"; duplicate
  detection takes precedence over burst grouping. \"--best-shot off\"
  restores the legacy quality heuristic (sharpness, exposure, and
  resolution). Photos without a reliable capture date (the mtime or
  mtime-utc fallback) are classified \"[similar]\" instead.
  \"--skip-bursts\" states the default explicitly; \"--keep-bursts\" (or
  skip_bursts = false in the configuration) imports every burst frame.
  Videos are never burst-skipped. The summary prints Bursts: and
  Similar: counters.

BEST SHOT

  Best-shot selection ranks the candidate frames of a burst group and
  keeps the best one. The default \"basic\" mode uses deterministic
  technical ranking -- sharpness, gradient energy (Tenengrad), exposure
  and clipping balance, noise, and a directional motion indicator -- to
  pick the kept frame; \"--best-shot off\" restores the legacy quality
  heuristic and emits no best-shot records, while \"smart\" enables
  smarter selection using the bundled local face model.
  \"--best-shot-profile\" (config key best_shot_profile) selects the
  scoring profile: auto (default), portrait, or group.

  Each selection prints a \"BEST-SHOT\" line with the ranking, scores, and
  reasons, and is written to --log-file at log level \"info\"; \"--quiet\"
  hides it from the terminal. In --output json mode the same outcome is
  emitted as a \"best_shot\" NDJSON event.

LOG LEVELS

  --log-level filters the item records written to --log-file:
    info      Everything relevant to the transfer (default)
    skipped   Only skipped files
    error     Only errors
    issues    Skipped files and errors
  Terminal output prints one line per item by default; \"-q/--quiet\" hides
  per-item lines. Failures and the summary always print regardless.

OUTPUT MODES

  --output selects how the run is reported:
    tui     Interactive terminal dashboard; the default. Active only when
            stdout is an interactive terminal and --quiet is not given;
            otherwise plain output is used instead.
    plain   Classic terminal output: one line per item by default, then the
            summary. Also the fallback when stdout is not a TTY or when
            --quiet is passed.
    json    Newline-delimited JSON (NDJSON) events on stdout, ending with a
            summary event; no plain summary lines print.

  The --log-file itemized report works in every output mode.

  TUI keys: Up/Down scroll, PageUp/PageDown jump pages, Home/End jump to the
  ends, Space freezes the view, f filters, e toggles errors, d toggles
  detail, ? or h shows help, Ctrl+C cancels, q quits.

EXIT STATUS

    0    Completed, including expected skips and empty sources.
    1    Operational failure: inaccessible files, corrupt media, failed
         copies, incomplete inventory, or report write failure.
    2    Invalid arguments or configuration, invalid roots, or missing
         required metadata dependency.
    130  Interrupted by Ctrl+C.

EXAMPLES

  Preview an import without writing anything:
    pixmov ./camera-card /Volumes/Photos/Events --dry-run
  Import with an itemized report file:
    pixmov ./camera-card /Volumes/Photos/Events --log-file ./import-2026-12-22.log
  Import quietly, hiding per-item lines but keeping failures and the summary:
    pixmov ./camera-card /Volumes/Photos/Events --quiet
  Import using a configuration file:
    pixmov ./camera-card /Volumes/Photos/Events --config ./pixmov.conf
  Move files, removing sources only after verified copies:
    pixmov ./camera-card /Volumes/Photos/Events --mode move
  Stream machine-readable NDJSON events on stdout:
    pixmov ./camera-card ./Events --output json
  Two-level naming, e.g. \"2012/09_Sep/2012-09-09 07.36.11.jpg\":
    pixmov ./camera-card /Volumes/Photos/Events --folder-format '{YYYY}/{MM}_{MMM}' --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'
  Rebuild the duplicate index from destination contents:
    pixmov ./camera-card /Volumes/Photos/Events --rebuild-index
";

#[derive(Debug, Parser)]
#[command(
    name = "pixmov",
    version,
    about = "Copy-first, rsync-inspired media importer",
    long_about = "Copy-first, rsync-inspired media importer. Recursively discovers photos and videos in SOURCE, organizes copies in DESTINATION by capture metadata, and skips content duplicates using a destination-local BLAKE3/SQLite index; existing files are never overwritten. Files without capture metadata default to the local file modification time; --missing-date mtime-utc uses UTC, and --missing-date skip disables the fallback. --dry-run plans the import without any writes; copy mode leaves source originals untouched, while --mode move removes a source only after its verified copy is published and --clean-source-duplicates opts into removing verified duplicate sources. An interactive TUI dashboard is the default output when stdout is a terminal; --output plain prints one line per item instead, --output json streams NDJSON events, and -q/--quiet hides per-item lines while failures and the summary still print.",
    after_help = AFTER_HELP
)]
struct Cli {
    #[arg(
        value_name = "SOURCE",
        help = "Existing readable source directory, recursively traversed"
    )]
    source: std::path::PathBuf,
    #[arg(
        value_name = "DESTINATION",
        help = "Destination directory (created with missing parents on a real run)"
    )]
    destination: std::path::PathBuf,
    #[arg(
        short = 'n',
        long = "dry-run",
        help = "Plan imports without destination, index or media writes"
    )]
    dry_run: bool,
    #[arg(
        short = 'v',
        long = "verbose",
        help = "Print one line per item (default; kept for compatibility)",
        conflicts_with = "quiet"
    )]
    verbose: bool,
    #[arg(
        short = 'q',
        long = "quiet",
        help = "Hide per-item lines; failures and the summary still print",
        conflicts_with = "verbose"
    )]
    quiet: bool,
    #[arg(
        long = "log-file",
        value_name = "PATH",
        help = "Write a filtered itemized UTF-8 report to a new file"
    )]
    log_file: Option<std::path::PathBuf>,
    #[arg(
        long = "log-level",
        value_name = "LEVEL",
        help = "Report log level: info, skipped, error, issues (default: info)"
    )]
    log_level: Option<String>,
    #[arg(
        long = "verify-duplicates",
        help = "Byte-compare matching digest candidates before skipping"
    )]
    verify_duplicates: bool,
    #[arg(
        long = "clean-source-duplicates",
        help = "Delete duplicate source files after verifying they match an existing destination file (default: keep skipped duplicates in source)"
    )]
    clean_source_duplicates: bool,
    #[arg(
        long = "reclassify",
        help = "Detect actual media format and correct destination extension/metadata kind (default; overrides reclassify = false)",
        conflicts_with = "no_reclassify"
    )]
    reclassify: bool,
    #[arg(
        long = "no-reclassify",
        help = "Require source extensions to match the detected media format (disable format reclassification)",
        conflicts_with = "reclassify"
    )]
    no_reclassify: bool,
    #[arg(
        long = "inplace",
        help = "Write directly into a newly created target instead of staging (faster on FAT/exFAT; target is visible while copying and a crash may leave a partial target; never overwrites existing targets)",
        conflicts_with = "no_inplace"
    )]
    inplace: bool,
    #[arg(
        long = "no-inplace",
        help = "Use staged verified publication (default; overrides inplace = true)",
        conflicts_with = "inplace"
    )]
    no_inplace: bool,
    #[arg(
        long = "rebuild-index",
        help = "Discard cached fingerprints and rebuild from destination contents (in-memory with --dry-run)"
    )]
    rebuild_index: bool,
    #[arg(
        long = "skip-bursts",
        help = "Skip later burst frames from the same camera/folder/second (default)"
    )]
    skip_bursts: bool,
    #[arg(
        long = "keep-bursts",
        help = "Import every burst frame instead of skipping later frames",
        conflicts_with = "skip_bursts"
    )]
    keep_bursts: bool,
    #[arg(
        long = "burst-window",
        value_name = "SECONDS",
        help = "Burst candidate capture-time window in seconds (default: 2)"
    )]
    burst_window: Option<String>,
    #[arg(
        long = "burst-threshold",
        value_name = "DISTANCE",
        help = "Maximum perceptual-hash Hamming distance for burst similarity, 0-64 (default: 12)"
    )]
    burst_threshold: Option<String>,
    #[arg(
        long = "best-shot",
        value_name = "off|basic|smart",
        help = "Best-shot selection mode: off, basic (default), or smart (bundled local face model)"
    )]
    best_shot: Option<String>,
    #[arg(
        long = "best-shot-profile",
        value_name = "auto|portrait|group",
        help = "Best-shot profile: auto (default), portrait, or group"
    )]
    best_shot_profile: Option<String>,
    #[arg(
        long = "config",
        value_name = "PATH",
        help = "Read configuration from PATH (conventional name: pixmov.conf)"
    )]
    config: Option<std::path::PathBuf>,
    #[arg(
        long = "template",
        value_name = "PATTERN",
        help = "Override the complete folder and filename template"
    )]
    template: Option<String>,
    #[arg(
        long = "folder-format",
        value_name = "PATTERN",
        help = "Override only the relative folder pattern (use . for destination root)"
    )]
    folder_format: Option<String>,
    #[arg(
        long = "file-format",
        value_name = "PATTERN",
        help = "Override only the filename pattern, including .{ext}"
    )]
    file_format: Option<String>,
    #[arg(
        long = "missing-date",
        value_name = "skip|mtime|mtime-utc",
        help = "Missing capture date policy: mtime (default, local file modification time), mtime-utc, or skip"
    )]
    missing_date: Option<String>,
    #[arg(
        long = "mode",
        value_name = "copy|move",
        help = "Operation mode: copy (default) or move source files after verified copies"
    )]
    mode: Option<String>,
    #[arg(
        long = "output",
        value_name = "MODE",
        help = "Output mode: tui (default, interactive dashboard when stdout is a terminal), plain, or json (NDJSON stream)"
    )]
    output: Option<String>,
}

/// A configuration or option failure with a stable code and exit status.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CliFailure {
    code: &'static str,
    message: String,
    exit_code: i32,
}

impl CliFailure {
    fn new(code: &'static str, message: impl Into<String>, exit_code: i32) -> Self {
        Self {
            code,
            message: message.into(),
            exit_code,
        }
    }
}

/// How the run is reported to the user: the interactive TUI dashboard, the
/// classic plain terminal output, or an NDJSON event stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputMode {
    Tui,
    Plain,
    Json,
}

/// Parse the `--output` value into an [`OutputMode`], rejecting anything
/// other than `tui`, `plain`, or `json` with an INVALID_OUTPUT failure.
fn parse_output_mode(value: &str) -> Result<OutputMode, CliFailure> {
    match value.trim() {
        "tui" => Ok(OutputMode::Tui),
        "plain" => Ok(OutputMode::Plain),
        "json" => Ok(OutputMode::Json),
        _ => Err(CliFailure::new(
            "INVALID_OUTPUT",
            format!("Invalid output mode `{value}`. Expected one of: tui, plain, json."),
            2,
        )),
    }
}

/// Resolve CLI arguments into run options, merging config with overrides.
fn resolve_options(cli: &Cli) -> Result<RunOptions, CliFailure> {
    let missing_date = match &cli.missing_date {
        Some(value) => Some(
            MissingDatePolicy::parse(value)
                .map_err(|e| CliFailure::new("INVALID_MISSING_DATE", e.to_string(), 2))?,
        ),
        None => None,
    };
    let log_level = match &cli.log_level {
        Some(value) => Some(
            LogLevel::parse(value)
                .map_err(|e| CliFailure::new("INVALID_LOG_LEVEL", e.to_string(), 2))?,
        ),
        None => None,
    };
    let mode = match &cli.mode {
        Some(value) => Some(
            OperationMode::parse(value)
                .map_err(|e| CliFailure::new("INVALID_MODE", e.to_string(), 2))?,
        ),
        None => None,
    };
    let burst_window = match &cli.burst_window {
        Some(value) => {
            let seconds = value.trim().parse::<f64>().ok();
            match seconds {
                Some(v) if v.is_finite() && v >= 0.0 => Some(v),
                _ => {
                    return Err(CliFailure::new(
                        "INVALID_BURST_WINDOW",
                        "Invalid --burst-window value; expected a finite non-negative number of seconds.",
                        2,
                    ))
                }
            }
        }
        None => None,
    };
    let burst_threshold = match &cli.burst_threshold {
        Some(value) => match value.trim().parse::<u32>() {
            Ok(v) if v <= 64 => Some(v),
            _ => {
                return Err(CliFailure::new(
                    "INVALID_BURST_THRESHOLD",
                    "Invalid --burst-threshold value; expected an integer between 0 and 64.",
                    2,
                ))
            }
        },
        None => None,
    };
    let best_shot = match &cli.best_shot {
        Some(value) => Some(
            BestShotMode::parse(value)
                .map_err(|e| CliFailure::new("INVALID_BEST_SHOT_MODE", e, 2))?,
        ),
        None => None,
    };
    let best_shot_profile = match &cli.best_shot_profile {
        Some(value) => Some(
            BestShotProfile::parse(value)
                .map_err(|e| CliFailure::new("INVALID_BEST_SHOT_PROFILE", e, 2))?,
        ),
        None => None,
    };
    let config = match &cli.config {
        Some(path) => {
            load_config_file(path).map_err(|e| CliFailure::new("CONFIG_ERROR", e.to_string(), 2))?
        }
        None => ConfigFile::default(),
    };
    let overrides = ConfigOverrides {
        template: cli.template.clone(),
        folder_format: cli.folder_format.clone(),
        file_format: cli.file_format.clone(),
        missing_date,
        log_level,
        mode,
        skip_bursts: if cli.skip_bursts {
            Some(true)
        } else if cli.keep_bursts {
            Some(false)
        } else {
            None
        },
        clean_source_duplicates: if cli.clean_source_duplicates {
            Some(true)
        } else {
            None
        },
        reclassify: if cli.reclassify {
            Some(true)
        } else if cli.no_reclassify {
            Some(false)
        } else {
            None
        },
        inplace: if cli.inplace {
            Some(true)
        } else if cli.no_inplace {
            Some(false)
        } else {
            None
        },
        burst_window_seconds: burst_window,
        burst_threshold,
        best_shot,
        best_shot_profile,
    };
    let settings = resolve_settings(&config, &overrides)
        .map_err(|e| CliFailure::new("CONFIG_ERROR", e.to_string(), 2))?;
    let template = NameTemplate::new(&settings.folder_format, &settings.file_format)
        .map_err(|e| CliFailure::new("INVALID_TEMPLATE", e.to_string(), 2))?;
    Ok(RunOptions {
        source: cli.source.clone(),
        destination: cli.destination.clone(),
        dry_run: cli.dry_run,
        verify_duplicates: cli.verify_duplicates,
        skip_bursts: settings.skip_bursts,
        clean_source_duplicates: settings.clean_source_duplicates,
        reclassify: settings.reclassify,
        inplace: settings.inplace,
        rebuild_index: cli.rebuild_index,
        log_file: cli.log_file.clone(),
        log_level: settings.log_level,
        missing_date: settings.missing_date,
        mode: settings.mode,
        template,
        burst_window_seconds: settings.burst_window_seconds,
        burst_threshold: settings.burst_threshold,
        best_shot_mode: settings.best_shot,
        best_shot_profile: settings.best_shot_profile,
    })
}

/// Event sink that mirrors report records to the terminal and an optional
/// log file, honoring terminal verbosity (item lines by default; `--quiet`
/// hides them) and the configured report log level. Failures always print.
struct CliSink<'a> {
    verbose: bool,
    log_level: LogLevel,
    log_file: Option<File>,
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
}

impl CliSink<'_> {
    /// Append one report line to the log file, flushing after each write.
    fn write_report_line(&mut self, line: &str) -> io::Result<()> {
        crate::report_writer::write_report_line(&mut self.log_file, line, true)
    }

    /// Append the run summary footer to the log file, flushing after the write.
    fn write_footer(&mut self, summary: &RunSummary) -> io::Result<()> {
        crate::report_writer::write_footer(&mut self.log_file, summary)
    }
}

impl EventSink for CliSink<'_> {
    fn on_item(&mut self, record: &ItemRecord) -> io::Result<()> {
        let line = record.format_line();
        let failed = matches!(record.status, ItemStatus::Failed { .. });
        if failed {
            writeln!(self.err, "{line}")?;
        } else if self.verbose {
            writeln!(self.out, "{line}")?;
        }
        if record.allowed_by(self.log_level) {
            self.write_report_line(&line)?;
        }
        Ok(())
    }

    fn on_run_error(&mut self, record: &RunErrorRecord) -> io::Result<()> {
        let line = record.format_line();
        writeln!(self.err, "{line}")?;
        if record.allowed_by(self.log_level) {
            self.write_report_line(&line)?;
        }
        Ok(())
    }

    fn on_best_shot(&mut self, record: &BestShotRecord) -> io::Result<()> {
        let line = record.format_line();
        // Item-style line: --quiet hides it from the terminal, but the log
        // file still receives it at info level.
        if self.verbose {
            writeln!(self.out, "{line}")?;
        }
        if self.log_level.allows_transfer() {
            self.write_report_line(&line)?;
        }
        Ok(())
    }
}

/// Validate options and setup, open the report file, execute the prepared
/// run in the selected output mode, then write the footer and render the
/// summary and optional diagnostics. Returns the process exit code.
fn dispatch(
    cli: Cli,
    provider: &(dyn pixmov_core::metadata::MetadataProvider + Send + Sync),
    cancel: &AtomicBool,
    out: &mut dyn Write,
    err: &mut dyn Write,
    stdout_is_tty: bool,
) -> i32 {
    let output_mode = match parse_output_mode(cli.output.as_deref().unwrap_or("tui")) {
        Ok(mode) => mode,
        Err(f) => {
            let _ = writeln!(err, "error [{}] {}", f.code, f.message);
            return f.exit_code;
        }
    };
    let options = match resolve_options(&cli) {
        Ok(o) => o,
        Err(f) => {
            let _ = writeln!(err, "error [{}] {}", f.code, f.message);
            return f.exit_code;
        }
    };
    let prepared = match validate_setup(&options, provider) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "error [{}] {}", e.code, e.message);
            return 2;
        }
    };
    let mut log_file = match open_report_file(&prepared) {
        Ok(Some((_, file))) => Some(file),
        Ok(None) => None,
        Err(e) => {
            let _ = writeln!(err, "error [{}] {}", e.code, e.message);
            return 1;
        }
    };
    let start_time = chrono::Utc::now();
    // The TUI needs an interactive terminal: fall back to plain output when
    // stdout is not a TTY or --quiet would hide the per-item lines.
    let mode = match output_mode {
        OutputMode::Tui if !stdout_is_tty || cli.quiet => OutputMode::Plain,
        other => other,
    };
    if mode != OutputMode::Json {
        if let Some(file) = &mut log_file {
            let header = format_report_header(&ReportHeader {
                dry_run: prepared.dry_run,
                log_level: prepared.log_level,
                start_time,
                source: &prepared.source_root,
                destination: &prepared.destination_root,
            });
            if let Err(e) = writeln!(file, "{header}") {
                let _ = writeln!(
                    err,
                    "error [REPORT_WRITE_FAILED] Could not write log file: {e}"
                );
                return 1;
            }
        }
    }
    // Item lines print by default; --quiet hides them, --verbose keeps
    // them (it is the default, kept for compatibility).
    let verbose = cli.verbose || !cli.quiet;
    match mode {
        OutputMode::Json => {
            let mut sink = JsonSink::new(out, log_file, prepared.log_level);
            if let Err(e) = sink.write_start(
                prepared.dry_run,
                prepared.mode,
                &prepared.source_root,
                &prepared.destination_root,
                start_time,
            ) {
                let _ = writeln!(err, "error [REPORT_WRITE_FAILED] {e}");
                return 1;
            }
            let result = execute(&prepared, provider, &mut sink, cancel);
            let mut footer_error: Option<String> = None;
            if result.report_write_error.is_none() {
                if let Err(e) = sink.write_summary(&result.summary) {
                    footer_error = Some(e.to_string());
                }
            }
            if let Some(msg) = &result.report_write_error {
                let _ = writeln!(err, "error [REPORT_WRITE_FAILED] {msg}");
            } else if let Some(msg) = &footer_error {
                let _ = writeln!(err, "error [REPORT_WRITE_FAILED] {msg}");
            }
            if result.report_write_error.is_some() || footer_error.is_some() {
                1
            } else {
                result.exit_code()
            }
        }
        OutputMode::Tui => {
            match crate::tui::run::run_tui(&prepared, provider, cancel, log_file) {
                Err(msg) => {
                    let _ = writeln!(err, "error [TUI_FAILED] {msg}");
                    1
                }
                Ok((result, footer_error)) => {
                    if let Some(msg) = &result.report_write_error {
                        let _ = writeln!(err, "error [REPORT_WRITE_FAILED] {msg}");
                    } else if let Some(msg) = &footer_error {
                        let _ = writeln!(err, "error [REPORT_WRITE_FAILED] {msg}");
                    }
                    let _ = writeln!(
                        out,
                        "{}",
                        crate::tui::render::format_completion(&result.summary)
                    );
                    // The TUI only runs when --quiet is absent, so the
                    // diagnostics always print after the terminal restore.
                    if verbose {
                        let _ = writeln!(out, "{}", result.summary.format_diagnostics());
                    }
                    if result.report_write_error.is_some() || footer_error.is_some() {
                        1
                    } else {
                        result.exit_code()
                    }
                }
            }
        }
        OutputMode::Plain => {
            let mut sink = CliSink {
                verbose,
                log_level: prepared.log_level,
                log_file,
                out,
                err,
            };
            let result = execute(&prepared, provider, &mut sink, cancel);
            let mut footer_error: Option<String> = None;
            if result.report_write_error.is_none() {
                if let Err(e) = sink.write_footer(&result.summary) {
                    footer_error = Some(e.to_string());
                }
            }
            if let Some(msg) = &result.report_write_error {
                let _ = writeln!(sink.err, "error [REPORT_WRITE_FAILED] {msg}");
            } else if let Some(msg) = &footer_error {
                let _ = writeln!(sink.err, "error [REPORT_WRITE_FAILED] {msg}");
            }
            let _ = writeln!(sink.out, "{}", result.summary.format_summary());
            if sink.verbose {
                let _ = writeln!(sink.out, "{}", result.summary.format_diagnostics());
            }
            if result.report_write_error.is_some() || footer_error.is_some() {
                1
            } else {
                result.exit_code()
            }
        }
    }
}

/// Parse raw command-line arguments and dispatch the run, reporting whether
/// stdout is an interactive terminal so the TUI mode can decide whether it
/// can run. Clap's rendered help (exit code 0) goes to stdout; parse errors
/// go to stderr.
fn run_with_args_mode(
    args: Vec<OsString>,
    provider: &(dyn pixmov_core::metadata::MetadataProvider + Send + Sync),
    cancel: &AtomicBool,
    out: &mut dyn Write,
    err: &mut dyn Write,
    stdout_is_tty: bool,
) -> i32 {
    match Cli::try_parse_from(args) {
        Ok(cli) => dispatch(cli, provider, cancel, out, err, stdout_is_tty),
        Err(e) => {
            let code = e.exit_code();
            let rendered = e.render().to_string();
            if code == 0 {
                let _ = out.write_all(rendered.as_bytes());
            } else {
                let _ = err.write_all(rendered.as_bytes());
            }
            code
        }
    }
}

/// Parse raw command-line arguments and dispatch the run, detecting whether
/// stdout is an interactive terminal. Clap's rendered help (exit code 0)
/// goes to stdout; parse errors go to stderr.
fn run_with_args(
    args: Vec<OsString>,
    provider: &(dyn pixmov_core::metadata::MetadataProvider + Send + Sync),
    cancel: &AtomicBool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let tty = std::io::stdout().is_terminal();
    run_with_args_mode(args, provider, cancel, out, err, tty)
}

fn main() {
    let cancel = Arc::new(AtomicBool::new(false));
    let c = Arc::clone(&cancel);
    if let Err(e) = ctrlc::set_handler(move || c.store(true, Ordering::SeqCst)) {
        eprintln!("error [SIGNAL_HANDLER] Could not install signal handler: {e}");
        std::process::exit(2);
    }
    let args: Vec<OsString> = std::env::args_os().collect();
    let provider = ExifToolProvider::new();
    let mut out = io::stdout();
    let mut err = io::stderr();
    let code = run_with_args(args, &provider, &cancel, &mut out, &mut err);
    std::process::exit(code);
}

#[cfg(test)]
mod tests_help_options {
    use super::*;
    use pixmov_core::metadata::{MetadataError, MetadataProvider, RawMetadata};
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;
    struct DummyProvider;
    impl MetadataProvider for DummyProvider {
        fn check_available(&self) -> Result<(), MetadataError> {
            Ok(())
        }
        fn read_raw(&self, _path: &Path) -> Result<RawMetadata, MetadataError> {
            Ok(RawMetadata::default())
        }
    }
    fn run(args: &[&str]) -> (i32, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_args(
            args.iter().map(OsString::from).collect(),
            &DummyProvider,
            &AtomicBool::new(false),
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }
    fn cli(args: &[&str]) -> Cli {
        Cli::try_parse_from(args.iter().map(OsString::from)).expect("parse args")
    }
    #[test]
    fn help_and_version_outputs() {
        let (code, out, err) = run(&["pixmov", "--help"]);
        assert_eq!(code, 0);
        assert!(err.is_empty());
        for needle in [
            "--dry-run",
            "--verbose",
            "--quiet",
            "-q",
            "--skip-bursts",
            "--keep-bursts",
            "--burst-window",
            "--burst-threshold",
            "--best-shot",
            "--best-shot-profile",
            "best_shot",
            "best_shot_profile",
            "BEST SHOT",
            "--log-file",
            "--log-level",
            "--verify-duplicates",
            "--clean-source-duplicates",
            "--reclassify",
            "--no-reclassify",
            "--inplace",
            "--no-inplace",
            "--rebuild-index",
            "--config",
            "--template",
            "--folder-format",
            "--file-format",
            "--missing-date",
            "--mode",
            "--output",
            "OUTPUT MODES",
            "--output json",
            "mtime (default",
            "-n",
            "-v",
            "-h",
            "-V",
            "pixmov.conf",
            "missing_date",
            "log_level",
            "mode",
            "skip_bursts",
            "clean_source_duplicates",
            "reclassify",
            "inplace",
            "CLEAN SOURCE DUPLICATES",
            "burst_window_seconds",
            "burst_threshold",
            "Bursts",
            "Similar:",
            "dHash64",
            "{YYYY}",
            "{MMM}",
            "{ext}",
            "info",
            "skipped",
            "error",
            "issues",
            "pixmov ./camera-card",
            "EXIT STATUS",
            "MEDIA FORMATS",
            ".gif",
            ".bmp",
            ".3gp",
            ".mkv",
            "Camera RAW",
            ".nef",
            ".cr3",
            ".arw",
            "JpgFromRaw",
            "ASF CreationDate",
            "missing_date fallback",
        ] {
            assert!(out.contains(needle), "help output missing {needle:?}");
        }
        let (code, out, _) = run(&["pixmov", "-h"]);
        assert_eq!(code, 0);
        assert!(out.contains("--dry-run"));
        for flag in ["--version", "-V"] {
            let (code, out, _) = run(&["pixmov", flag]);
            assert_eq!(code, 0);
            assert!(out.contains("pixmov 0.1.0"));
        }
        let (code, out, err) = run(&["pixmov", "--bogus"]);
        assert_eq!(code, 2);
        assert!(!err.is_empty());
        assert!(out.is_empty());
        let (code, _, err) = run(&["pixmov"]);
        assert_eq!(code, 2);
        assert!(!err.is_empty());
    }
    #[test]
    fn resolve_options_defaults_and_overrides() {
        let default_cli = cli(&["pixmov", "src", "dst"]);
        assert!(!default_cli.verbose && !default_cli.quiet);
        let options = resolve_options(&default_cli).expect("defaults");
        assert_eq!(
            options.template.folder_pattern(),
            "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}"
        );
        assert_eq!(
            options.template.file_pattern(),
            "{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}"
        );
        assert_eq!(options.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(options.log_level, LogLevel::Info);
        assert_eq!(options.mode, OperationMode::Copy);
        assert!(options.skip_bursts);
        assert!(options.reclassify);
        assert_eq!(options.burst_window_seconds, 2.0);
        assert_eq!(options.burst_threshold, 12);
        assert_eq!(options.best_shot_mode, BestShotMode::Basic);
        assert_eq!(options.best_shot_profile, BestShotProfile::Auto);
        assert!(!options.dry_run && !options.verify_duplicates && !options.rebuild_index);
        assert!(options.log_file.is_none());
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--dry-run",
            "--verbose",
            "--verify-duplicates",
            "--rebuild-index",
            "--missing-date",
            "mtime",
            "--log-level",
            "issues",
            "--folder-format",
            ".",
            "--file-format",
            "{YYYY}.{ext}",
            "--burst-window",
            "1.5",
            "--burst-threshold",
            "8",
        ]))
        .expect("overrides");
        assert!(options.dry_run && options.verify_duplicates && options.rebuild_index);
        assert!(options.skip_bursts);
        assert_eq!(options.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(options.log_level, LogLevel::Issues);
        assert_eq!(options.burst_window_seconds, 1.5);
        assert_eq!(options.burst_threshold, 8);
        assert_eq!(options.template.folder_pattern(), "");
        assert_eq!(options.template.file_pattern(), "{YYYY}.{ext}");
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--template",
            "{YYYY}.{ext}",
        ]))
        .expect("template");
        assert_eq!(options.template.folder_pattern(), "");
        assert_eq!(options.template.file_pattern(), "{YYYY}.{ext}");
        let options =
            resolve_options(&cli(&["pixmov", "src", "dst", "--keep-bursts"])).expect("keep-bursts");
        assert!(!options.skip_bursts);
        let options =
            resolve_options(&cli(&["pixmov", "src", "dst", "--skip-bursts"])).expect("skip-bursts");
        assert!(options.skip_bursts);
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--best-shot",
            "smart",
            "--best-shot-profile",
            "group",
        ]))
        .expect("best-shot flags");
        assert_eq!(options.best_shot_mode, BestShotMode::Smart);
        assert_eq!(options.best_shot_profile, BestShotProfile::Group);
        for conflicting in [
            vec!["pixmov", "src", "dst", "--skip-bursts", "--keep-bursts"],
            vec!["pixmov", "src", "dst", "--verbose", "--quiet"],
            vec!["pixmov", "src", "dst", "-v", "-q"],
        ] {
            assert!(
                Cli::try_parse_from(conflicting.iter().map(OsString::from)).is_err(),
                "args {conflicting:?} should conflict"
            );
        }
    }
    #[test]
    fn resolve_options_missing_date_policies() {
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--missing-date",
            "mtime-utc",
        ]))
        .expect("--missing-date mtime-utc");
        assert_eq!(options.missing_date, MissingDatePolicy::MtimeUtc);
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--missing-date", "mtime"]))
            .expect("--missing-date mtime");
        assert_eq!(options.missing_date, MissingDatePolicy::Mtime);
        let dir = tempdir().unwrap();
        let conf = dir.path().join("pixmov.conf");
        std::fs::write(&conf, "missing_date = \"mtime-utc\"\n").unwrap();
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            conf.to_str().unwrap(),
        ]))
        .expect("config missing_date mtime-utc");
        assert_eq!(options.missing_date, MissingDatePolicy::MtimeUtc);
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            conf.to_str().unwrap(),
            "--missing-date",
            "skip",
        ]))
        .expect("CLI overrides config");
        assert_eq!(options.missing_date, MissingDatePolicy::Skip);
        let failure = resolve_options(&cli(&["pixmov", "src", "dst", "--missing-date", "nope"]))
            .expect_err("invalid policy");
        assert_eq!(failure.code, "INVALID_MISSING_DATE");
        assert_eq!(failure.exit_code, 2);
        let badconf = dir.path().join("bad-date.conf");
        std::fs::write(&badconf, "missing_date = \"nope\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            badconf.to_str().unwrap(),
        ]))
        .expect_err("invalid config policy");
        assert_eq!(failure.exit_code, 2);
    }
    #[test]
    fn resolve_options_mode_config_and_cli() {
        // Default mode is copy.
        let options = resolve_options(&cli(&["pixmov", "src", "dst"])).expect("defaults");
        assert_eq!(options.mode, OperationMode::Copy);
        // --mode parses case-insensitively and trims whitespace.
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--mode", "move"]))
            .expect("--mode move");
        assert_eq!(options.mode, OperationMode::Move);
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--mode", " COPY "]))
            .expect("--mode copy");
        assert_eq!(options.mode, OperationMode::Copy);
        // Config-file mode feeds the resolved settings; CLI overrides it.
        let dir = tempdir().unwrap();
        let conf = dir.path().join("mode.conf");
        std::fs::write(&conf, "mode = \"move\"\n").unwrap();
        let conf_arg = conf.to_str().unwrap();
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--config", conf_arg]))
            .expect("config mode");
        assert_eq!(options.mode, OperationMode::Move);
        let options = resolve_options(&cli(&[
            "pixmov", "src", "dst", "--config", conf_arg, "--mode", "copy",
        ]))
        .expect("CLI overrides config mode");
        assert_eq!(options.mode, OperationMode::Copy);
        // An invalid config mode fails with exit code 2.
        let bad = dir.path().join("bad-mode.conf");
        std::fs::write(&bad, "mode = \"nope\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            bad.to_str().unwrap(),
        ]))
        .expect_err("invalid config mode");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
    }
    #[test]
    fn resolve_options_clean_source_duplicates() {
        // Default is false: skipped duplicates stay in the source.
        let options = resolve_options(&cli(&["pixmov", "src", "dst"])).expect("defaults");
        assert!(!options.clean_source_duplicates);
        // The CLI flag enables cleanup.
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--clean-source-duplicates"]))
            .expect("--clean-source-duplicates");
        assert!(options.clean_source_duplicates);
        // The config-file key feeds the resolved settings.
        let dir = tempdir().unwrap();
        let conf = dir.path().join("clean.conf");
        std::fs::write(&conf, "clean_source_duplicates = true\n").unwrap();
        let conf_arg = conf.to_str().unwrap();
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--config", conf_arg]))
            .expect("config clean_source_duplicates");
        assert!(options.clean_source_duplicates);
        // An explicit false in the config keeps the default.
        let conf = dir.path().join("clean-false.conf");
        std::fs::write(&conf, "clean_source_duplicates = false\n").unwrap();
        let conf_arg = conf.to_str().unwrap();
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--config", conf_arg]))
            .expect("config clean_source_duplicates false");
        assert!(!options.clean_source_duplicates);
        // The CLI override beats the config value.
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            conf_arg,
            "--clean-source-duplicates",
        ]))
        .expect("CLI overrides config clean_source_duplicates");
        assert!(options.clean_source_duplicates);
        // A non-boolean config value fails with exit code 2.
        let bad = dir.path().join("bad-clean.conf");
        std::fs::write(&bad, "clean_source_duplicates = \"yes\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            bad.to_str().unwrap(),
        ]))
        .expect_err("non-boolean clean_source_duplicates");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
    }
    #[test]
    fn resolve_options_config_and_errors() {
        let dir = tempdir().unwrap();
        let conf = dir.path().join("pixmov.conf");
        std::fs::write(&conf, "template = \"{YYYY}/{MMM}/{YYYY}.{ext}\"\nmissing_date = \"mtime\"\nlog_level = \"issues\"\n").unwrap();
        let conf_arg = conf.to_str().unwrap();
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--config", conf_arg]))
            .expect("config file");
        assert_eq!(options.template.folder_pattern(), "{YYYY}/{MMM}");
        assert_eq!(options.template.file_pattern(), "{YYYY}.{ext}");
        assert_eq!(options.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(options.log_level, LogLevel::Issues);
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            conf_arg,
            "--missing-date",
            "skip",
            "--log-level",
            "error",
            "--folder-format",
            "{YYYY}",
        ]))
        .expect("CLI overrides config");
        assert_eq!(options.template.folder_pattern(), "{YYYY}");
        assert_eq!(options.template.file_pattern(), "{YYYY}.{ext}");
        assert_eq!(options.missing_date, MissingDatePolicy::Skip);
        assert_eq!(options.log_level, LogLevel::Error);
        let cases: &[(&[&str], &str)] = &[
            (
                &[
                    "pixmov",
                    "src",
                    "dst",
                    "--template",
                    "x",
                    "--folder-format",
                    "y",
                ],
                "CONFIG_ERROR",
            ),
            (
                &["pixmov", "src", "dst", "--missing-date", "nope"],
                "INVALID_MISSING_DATE",
            ),
            (
                &["pixmov", "src", "dst", "--log-level", "loud"],
                "INVALID_LOG_LEVEL",
            ),
            (&["pixmov", "src", "dst", "--mode", "nope"], "INVALID_MODE"),
            (
                &["pixmov", "src", "dst", "--config", "missing.conf"],
                "CONFIG_ERROR",
            ),
            (
                &["pixmov", "src", "dst", "--file-format", "bad.jpg"],
                "INVALID_TEMPLATE",
            ),
            (
                &["pixmov", "src", "dst", "--burst-window", "abc"],
                "INVALID_BURST_WINDOW",
            ),
            (
                &["pixmov", "src", "dst", "--burst-window=-1"],
                "INVALID_BURST_WINDOW",
            ),
            (
                &["pixmov", "src", "dst", "--burst-threshold", "65"],
                "INVALID_BURST_THRESHOLD",
            ),
            (
                &["pixmov", "src", "dst", "--burst-threshold", "abc"],
                "INVALID_BURST_THRESHOLD",
            ),
            (
                &["pixmov", "src", "dst", "--best-shot", "turbo"],
                "INVALID_BEST_SHOT_MODE",
            ),
            (
                &["pixmov", "src", "dst", "--best-shot-profile", "landscape"],
                "INVALID_BEST_SHOT_PROFILE",
            ),
        ];
        for (args, code) in cases {
            let failure = resolve_options(&cli(args)).expect_err(code);
            assert_eq!(failure.code, *code, "args {args:?}");
            assert_eq!(failure.exit_code, 2);
        }
        let bad = dir.path().join("bad.conf");
        std::fs::write(&bad, "foo = 1\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            bad.to_str().unwrap(),
        ]))
        .expect_err("unknown key");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
        let nobursts = dir.path().join("nobursts.conf");
        std::fs::write(&nobursts, "skip_bursts = false\n").unwrap();
        let nobursts_arg = nobursts.to_str().unwrap();
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--config", nobursts_arg]))
            .expect("config skip_bursts");
        assert!(!options.skip_bursts);
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            nobursts_arg,
            "--skip-bursts",
        ]))
        .expect("CLI overrides config skip_bursts");
        assert!(options.skip_bursts);
        let burstconf = dir.path().join("burst.conf");
        std::fs::write(
            &burstconf,
            "burst_window_seconds = 3.5\nburst_threshold = 20\n",
        )
        .unwrap();
        let burstconf_arg = burstconf.to_str().unwrap();
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--config", burstconf_arg]))
            .expect("config burst settings");
        assert_eq!(options.burst_window_seconds, 3.5);
        assert_eq!(options.burst_threshold, 20);
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            burstconf_arg,
            "--burst-window",
            "1.5",
            "--burst-threshold",
            "8",
        ]))
        .expect("CLI overrides config burst settings");
        assert_eq!(options.burst_window_seconds, 1.5);
        assert_eq!(options.burst_threshold, 8);
        let notbool = dir.path().join("notbool.conf");
        std::fs::write(&notbool, "skip_bursts = \"yes\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            notbool.to_str().unwrap(),
        ]))
        .expect_err("non-boolean skip_bursts");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
        let badnum = dir.path().join("badnum.conf");
        std::fs::write(&badnum, "burst_window_seconds = \"2\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            badnum.to_str().unwrap(),
        ]))
        .expect_err("non-number burst_window_seconds");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
        let badint = dir.path().join("badint.conf");
        std::fs::write(&badint, "burst_threshold = \"12\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            badint.to_str().unwrap(),
        ]))
        .expect_err("non-integer burst_threshold");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
    }
    #[test]
    fn resolve_options_best_shot_config_and_cli() {
        let dir = tempdir().unwrap();
        let conf = dir.path().join("bestshot.conf");
        std::fs::write(
            &conf,
            "best_shot = \"off\"\nbest_shot_profile = \"portrait\"\n",
        )
        .unwrap();
        let conf_arg = conf.to_str().unwrap();
        // Config-file keys feed the resolved settings.
        let options = resolve_options(&cli(&["pixmov", "src", "dst", "--config", conf_arg]))
            .expect("config best-shot");
        assert_eq!(options.best_shot_mode, BestShotMode::Off);
        assert_eq!(options.best_shot_profile, BestShotProfile::Portrait);
        // CLI flags override the config file.
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            conf_arg,
            "--best-shot",
            "basic",
        ]))
        .expect("CLI overrides config best-shot");
        assert_eq!(options.best_shot_mode, BestShotMode::Basic);
        assert_eq!(options.best_shot_profile, BestShotProfile::Portrait);
        // Parsing is case-insensitive and trims whitespace.
        let options = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--best-shot",
            " SMART ",
            "--best-shot-profile",
            "Group",
        ]))
        .expect("case-insensitive best-shot");
        assert_eq!(options.best_shot_mode, BestShotMode::Smart);
        assert_eq!(options.best_shot_profile, BestShotProfile::Group);
        // Invalid values in either source fail with exit code 2.
        let bad = dir.path().join("bad-bestshot.conf");
        std::fs::write(&bad, "best_shot = \"turbo\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            bad.to_str().unwrap(),
        ]))
        .expect_err("invalid config best_shot");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
    }
    #[test]
    fn invalid_best_shot_flag_fails_without_running() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        let dest = root.join("Events");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_args_mode(
            [
                "pixmov",
                src.to_str().unwrap(),
                dest.to_str().unwrap(),
                "--best-shot",
                "turbo",
            ]
            .iter()
            .map(OsString::from)
            .collect(),
            &DummyProvider,
            &AtomicBool::new(false),
            &mut out,
            &mut err,
            false,
        );
        assert_eq!(code, 2);
        let err_text = String::from_utf8(err).unwrap();
        assert!(
            err_text.contains("INVALID_BEST_SHOT_MODE"),
            "stderr: {err_text}"
        );
        // No summary or other output is produced for an invalid mode.
        assert!(out.is_empty());
    }
    #[test]
    fn parse_output_mode_accepts_documented_values() {
        assert_eq!(parse_output_mode("tui"), Ok(OutputMode::Tui));
        assert_eq!(parse_output_mode("plain"), Ok(OutputMode::Plain));
        assert_eq!(parse_output_mode("json"), Ok(OutputMode::Json));
        // Surrounding whitespace is trimmed before matching.
        assert_eq!(parse_output_mode("  json\n"), Ok(OutputMode::Json));
        let failure = parse_output_mode("bogus").expect_err("invalid mode");
        assert_eq!(failure.code, "INVALID_OUTPUT");
        assert_eq!(failure.exit_code, 2);
        assert!(failure
            .message
            .contains("Invalid output mode `bogus`. Expected one of: tui, plain, json."));
    }
    #[test]
    fn invalid_output_mode_fails_without_running() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        let dest = root.join("Events");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_args_mode(
            [
                "pixmov",
                src.to_str().unwrap(),
                dest.to_str().unwrap(),
                "--output",
                "bogus",
            ]
            .iter()
            .map(OsString::from)
            .collect(),
            &DummyProvider,
            &AtomicBool::new(false),
            &mut out,
            &mut err,
            false,
        );
        assert_eq!(code, 2);
        let err_text = String::from_utf8(err).unwrap();
        assert!(err_text.contains("INVALID_OUTPUT"), "stderr: {err_text}");
        assert!(err_text.contains("Expected one of: tui, plain, json."));
        // No summary or other output is produced for an invalid mode.
        assert!(out.is_empty());
    }

    #[test]
    fn resolve_options_reclassify_config_and_cli() {
        let default = resolve_options(&cli(&["pixmov", "src", "dst"])).expect("defaults");
        assert!(default.reclassify);
        let disabled = resolve_options(&cli(&["pixmov", "src", "dst", "--no-reclassify"]))
            .expect("no-reclassify");
        assert!(!disabled.reclassify);
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("reclassify.conf");
        std::fs::write(&conf, "reclassify = false\n").unwrap();
        let conf_arg = conf.to_str().unwrap();
        let from_conf =
            resolve_options(&cli(&["pixmov", "src", "dst", "--config", conf_arg])).expect("config");
        assert!(!from_conf.reclassify);
        let override_on = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            conf_arg,
            "--reclassify",
        ]))
        .expect("override");
        assert!(override_on.reclassify);
        let bad = dir.path().join("bad-reclassify.conf");
        std::fs::write(&bad, "reclassify = \"yes\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            bad.to_str().unwrap(),
        ]))
        .expect_err("non-boolean reclassify");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
        let conflict = Cli::try_parse_from(
            ["pixmov", "src", "dst", "--reclassify", "--no-reclassify"]
                .iter()
                .map(OsString::from),
        );
        assert!(conflict.is_err());
    }

    #[test]
    fn resolve_options_inplace_config_and_cli() {
        let default = resolve_options(&cli(&["pixmov", "src", "dst"])).expect("defaults");
        assert!(!default.inplace);
        let enabled =
            resolve_options(&cli(&["pixmov", "src", "dst", "--inplace"])).expect("inplace");
        assert!(enabled.inplace);
        let disabled =
            resolve_options(&cli(&["pixmov", "src", "dst", "--no-inplace"])).expect("no-inplace");
        assert!(!disabled.inplace);
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("inplace.conf");
        std::fs::write(&conf, "inplace = true\n").unwrap();
        let conf_arg = conf.to_str().unwrap();
        let from_conf =
            resolve_options(&cli(&["pixmov", "src", "dst", "--config", conf_arg])).expect("config");
        assert!(from_conf.inplace);
        let override_off = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            conf_arg,
            "--no-inplace",
        ]))
        .expect("override off");
        assert!(!override_off.inplace);
        let conf_off = dir.path().join("inplace-off.conf");
        std::fs::write(&conf_off, "inplace = false\n").unwrap();
        let override_on = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            conf_off.to_str().unwrap(),
            "--inplace",
        ]))
        .expect("override on");
        assert!(override_on.inplace);
        let bad = dir.path().join("bad-inplace.conf");
        std::fs::write(&bad, "inplace = \"yes\"\n").unwrap();
        let failure = resolve_options(&cli(&[
            "pixmov",
            "src",
            "dst",
            "--config",
            bad.to_str().unwrap(),
        ]))
        .expect_err("non-boolean inplace");
        assert_eq!(failure.code, "CONFIG_ERROR");
        assert_eq!(failure.exit_code, 2);
        let conflict = Cli::try_parse_from(
            ["pixmov", "src", "dst", "--inplace", "--no-inplace"]
                .iter()
                .map(OsString::from),
        );
        assert!(conflict.is_err());
    }
}

#[cfg(test)]
mod tests_flow {
    use super::*;
    use chrono::{TimeZone, Utc};
    use pixmov_core::config::LogLevel;
    use pixmov_core::metadata::{DateProvenance, MetadataError, MetadataProvider, RawMetadata};
    use pixmov_core::report::{
        BestShotFrameRecord, BestShotRecord, IndexDiagnostics, ItemRecord, ItemStatus, RunCounters,
        RunErrorRecord, RunStatus, RunSummary, Timings,
    };
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    fn raw_ft(path: &Path) -> RawMetadata {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let file_type = match ext.as_str() {
            "jpg" | "jpeg" => "JPEG",
            "png" => "PNG",
            "mp4" => "MP4",
            "mov" => "MOV",
            "txt" => "TXT",
            _ => "JPEG",
        };
        let mut raw = RawMetadata {
            file_type: Some(file_type.to_string()),
            ..RawMetadata::default()
        };
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.starts_with("unknown") && !name.starts_with("old") {
            let date = "2012:09:09 07:36:11+08:00";
            raw.exif_datetime_original = Some(date.to_string());
            raw.quicktime_keys_creation_date = Some(date.to_string());
        }
        raw
    }

    pub(super) struct FlowProvider;

    impl MetadataProvider for FlowProvider {
        fn check_available(&self) -> Result<(), MetadataError> {
            Ok(())
        }
        fn read_raw(&self, path: &Path) -> Result<RawMetadata, MetadataError> {
            Ok(raw_ft(path))
        }
    }

    pub(super) fn run(
        args: &[&str],
        provider: &(dyn MetadataProvider + Send + Sync),
        cancel: &AtomicBool,
    ) -> (i32, String, String) {
        let argv: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_args(argv, provider, cancel, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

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
    fn cli_sink_console_and_report_filtering() {
        let dir = tempdir().unwrap();
        let log = dir.path().join("report.log");
        let file = fs::File::create(&log).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut sink = CliSink {
                verbose: true,
                log_level: LogLevel::Skipped,
                log_file: Some(file),
                out: &mut out,
                err: &mut err,
            };
            sink.on_item(&ItemRecord {
                source: "a.jpg".into(),
                size_bytes: 3,
                status: ItemStatus::Transferred {
                    target: "x.jpg".into(),
                    provenance: DateProvenance::ExifOriginal,
                },
            })
            .unwrap();
            sink.on_item(&ItemRecord {
                source: "b.jpg".into(),
                size_bytes: 3,
                status: ItemStatus::Duplicate {
                    existing: "x.jpg".into(),
                },
            })
            .unwrap();
            sink.on_item(&ItemRecord {
                source: "n.txt".into(),
                size_bytes: 3,
                status: ItemStatus::Unsupported,
            })
            .unwrap();
            sink.on_item(&ItemRecord {
                source: "c.jpg".into(),
                size_bytes: 1,
                status: ItemStatus::Failed {
                    code: "COPY_FAILED".into(),
                    message: "boom".into(),
                },
            })
            .unwrap();
            sink.on_run_error(&RunErrorRecord {
                code: "RUN_X".into(),
                message: "bad".into(),
            })
            .unwrap();
            sink.write_footer(&summary_default()).unwrap();
        }
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.contains("SKIP b.jpg") && text.contains("SKIP n.txt"));
        assert!(!text.contains("COPY") && !text.contains("ERROR") && !text.contains("RUN ERROR"));
        assert!(!text.contains("Pixmov report"));
        assert!(text.contains("Status: completed") && text.contains("End: 2026-12-22T09:42:12Z"));
        let out_text = String::from_utf8(out).unwrap();
        let err_text = String::from_utf8(err).unwrap();
        assert!(out_text.contains("COPY") && out_text.contains("SKIP"));
        assert!(!out_text.contains("ERROR") && !out_text.contains("RUN"));
        assert!(err_text.contains("ERROR") && err_text.contains("RUN ERROR"));
    }

    #[test]
    fn cli_sink_move_lines() {
        // Move-mode items print like other transfer items and reach the log
        // file at the transfer log level.
        let dir = tempdir().unwrap();
        let log = dir.path().join("report.log");
        let file = fs::File::create(&log).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut sink = CliSink {
                verbose: true,
                log_level: LogLevel::Info,
                log_file: Some(file),
                out: &mut out,
                err: &mut err,
            };
            sink.on_item(&ItemRecord {
                source: "a.jpg".into(),
                size_bytes: 3,
                status: ItemStatus::Moved {
                    target: "x.jpg".into(),
                    provenance: DateProvenance::ExifOriginal,
                },
            })
            .unwrap();
            sink.on_item(&ItemRecord {
                source: "b.jpg".into(),
                size_bytes: 3,
                status: ItemStatus::WouldMove {
                    target: "y.jpg".into(),
                    provenance: DateProvenance::ExifOriginal,
                },
            })
            .unwrap();
        }
        let out_text = String::from_utf8(out).unwrap();
        assert!(out_text.contains("MOVE a.jpg -> x.jpg [exif-original]"));
        assert!(out_text.contains("PLAN MOVE b.jpg -> y.jpg [exif-original]"));
        let log_text = fs::read_to_string(&log).unwrap();
        assert_eq!(log_text.trim(), out_text.trim());
    }

    #[test]
    fn cli_sink_duplicate_removal_lines() {
        // Duplicate-removal lines print like other item lines and are logged
        // at the default info level; they are skip-class records, so the
        // skipped log level still logs them (hidden only by --quiet).
        let dir = tempdir().unwrap();
        let info_log = dir.path().join("info.log");
        let skipped_log = dir.path().join("skipped.log");
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut sink = CliSink {
                verbose: true,
                log_level: LogLevel::Info,
                log_file: Some(fs::File::create(&info_log).unwrap()),
                out: &mut out,
                err: &mut err,
            };
            sink.on_item(&ItemRecord {
                source: "a.jpg".into(),
                size_bytes: 3,
                status: ItemStatus::DuplicateRemoved {
                    existing: "x.jpg".into(),
                },
            })
            .unwrap();
            sink.on_item(&ItemRecord {
                source: "b.jpg".into(),
                size_bytes: 3,
                status: ItemStatus::WouldRemoveDuplicate {
                    existing: "y.jpg".into(),
                },
            })
            .unwrap();
        }
        let out_text = String::from_utf8(out).unwrap();
        assert!(out_text.contains("REMOVE-DUPLICATE a.jpg -> x.jpg"));
        assert!(out_text.contains("PLAN REMOVE-DUPLICATE b.jpg -> y.jpg"));
        assert!(err.is_empty());
        let info_text = fs::read_to_string(&info_log).unwrap();
        assert_eq!(info_text.trim(), out_text.trim());
        // Skipped log level: the lines still reach the log file even with
        // --quiet hiding them from the terminal.
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        {
            let mut sink = CliSink {
                verbose: false,
                log_level: LogLevel::Skipped,
                log_file: Some(fs::File::create(&skipped_log).unwrap()),
                out: &mut out2,
                err: &mut err2,
            };
            sink.on_item(&ItemRecord {
                source: "a.jpg".into(),
                size_bytes: 3,
                status: ItemStatus::DuplicateRemoved {
                    existing: "x.jpg".into(),
                },
            })
            .unwrap();
        }
        assert!(String::from_utf8(out2).unwrap().is_empty());
        let skipped_text = fs::read_to_string(&skipped_log).unwrap();
        assert!(skipped_text.contains("REMOVE-DUPLICATE a.jpg -> x.jpg"));
    }

    fn best_shot_sample() -> BestShotRecord {
        BestShotRecord {
            mode: "basic".into(),
            profile: "auto".into(),
            model_version: "basic-technical-v1".into(),
            selected_source: "card/b.jpg".into(),
            target: "2012-09-09 07.36.11.jpg".into(),
            ranked: vec![
                BestShotFrameRecord {
                    source: "card/b.jpg".into(),
                    score: 92.34,
                    confidence: 0.95,
                    reasons: vec!["good technical quality".into()],
                    face_details: vec!["face 1: score=90.0 smiling".into()],
                },
                BestShotFrameRecord {
                    source: "card/a.jpg".into(),
                    score: 81.2,
                    confidence: 0.8,
                    reasons: vec!["soft focus".into()],
                    face_details: vec![],
                },
            ],
        }
    }

    #[test]
    fn cli_sink_best_shot_line() {
        let record = best_shot_sample();
        // Verbose console and info-level log file both receive the line.
        let dir = tempdir().unwrap();
        let log = dir.path().join("report.log");
        let file = fs::File::create(&log).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut sink = CliSink {
                verbose: true,
                log_level: LogLevel::Info,
                log_file: Some(file),
                out: &mut out,
                err: &mut err,
            };
            sink.on_best_shot(&record).unwrap();
        }
        let out_text = String::from_utf8(out).unwrap();
        assert!(out_text.contains(
            "BEST-SHOT mode=basic profile=auto model=basic-technical-v1 \
             selected=card/b.jpg target=2012-09-09 07.36.11.jpg"
        ));
        assert!(out_text.contains("score=92.3 confidence=0.95"));
        assert!(out_text.contains("ranking=[card/b.jpg=92.3, card/a.jpg=81.2]"));
        assert!(out_text.contains("reasons=[good technical quality]"));
        // The selected frame's face details append a trailing faces segment.
        assert!(out_text.contains("faces=[face 1: score=90.0 smiling]"));
        let log_text = fs::read_to_string(&log).unwrap();
        assert_eq!(log_text.trim(), out_text.trim());
        // --quiet hides the line from the console, but the info-level log
        // file still receives it.
        let quiet_log = dir.path().join("quiet.log");
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        {
            let mut sink = CliSink {
                verbose: false,
                log_level: LogLevel::Info,
                log_file: Some(fs::File::create(&quiet_log).unwrap()),
                out: &mut out2,
                err: &mut err2,
            };
            sink.on_best_shot(&record).unwrap();
        }
        assert!(String::from_utf8(out2).unwrap().is_empty());
        assert!(fs::read_to_string(&quiet_log)
            .unwrap()
            .contains("BEST-SHOT mode=basic"));
        // Non-info log levels hide the line from the log file too.
        let skipped_log = dir.path().join("skipped.log");
        let mut out3 = Vec::new();
        let mut err3 = Vec::new();
        {
            let mut sink = CliSink {
                verbose: true,
                log_level: LogLevel::Skipped,
                log_file: Some(fs::File::create(&skipped_log).unwrap()),
                out: &mut out3,
                err: &mut err3,
            };
            sink.on_best_shot(&record).unwrap();
        }
        assert!(String::from_utf8(out3).unwrap().contains("BEST-SHOT"));
        assert!(fs::read_to_string(&skipped_log).unwrap().is_empty());
    }

    #[test]
    fn dispatch_setup_errors() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        let (code, out, err) = run(
            &[
                "pixmov",
                src.to_str().unwrap(),
                src.join("archive").to_str().unwrap(),
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 2);
        assert!(out.is_empty());
        assert!(err.contains("error [OVERLAPPING_ROOTS]"));
        assert!(err.contains("Choose a destination outside the source tree."));
        let dest = root.join("Events");
        fs::create_dir(&dest).unwrap();
        let (code, _, err) = run(
            &[
                "pixmov",
                src.to_str().unwrap(),
                dest.to_str().unwrap(),
                "--log-file",
                dest.join("x.JPG").to_str().unwrap(),
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 2);
        assert!(err.contains("LOG_MEDIA_EXTENSION"));
        let (code, _, err) = run(
            &[
                "pixmov",
                src.to_str().unwrap(),
                dest.to_str().unwrap(),
                "--dry-run",
                "--log-file",
                root.join("missing/run.log").to_str().unwrap(),
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 2);
        assert!(err.contains("LOG_PARENT_MISSING"));
    }

    #[test]
    fn dispatch_dry_run_log_levels_and_config_override() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.jpg"), b"AAA").unwrap();
        fs::write(src.join("b.jpg"), b"AAA").unwrap();
        fs::write(src.join("notes.txt"), b"E").unwrap();
        fs::write(src.join("unknown.png"), b"F").unwrap();
        let dest = root.join("Events");
        let (src_arg, dest_arg) = (src.to_str().unwrap(), dest.to_str().unwrap());
        let counted = |text: &str| {
            text.lines()
                .filter(|l| {
                    l.starts_with("PLAN ") || l.starts_with("SKIP ") || l.starts_with("ERROR ")
                })
                .count()
        };
        for (level, expected) in [("info", 4), ("skipped", 3), ("error", 0), ("issues", 3)] {
            let log = root.join(format!("log-{level}.txt"));
            let (code, out, err) = run(
                &[
                    "pixmov",
                    src_arg,
                    dest_arg,
                    "--dry-run",
                    "--missing-date",
                    "skip",
                    "--quiet",
                    "--log-file",
                    log.to_str().unwrap(),
                    "--log-level",
                    level,
                ],
                &FlowProvider,
                &AtomicBool::new(false),
            );
            assert_eq!(code, 0, "level {level}: {err}");
            assert!(out.contains("Status: completed"));
            assert!(out.contains("Scanned: 4  Transferred: 0  Would transfer: 1"));
            assert!(out.contains("Bytes planned: 3"));
            let text = fs::read_to_string(&log).unwrap();
            assert_eq!(counted(&text), expected, "level {level}");
            assert!(
                text.contains("Pixmov report\ndry-run\n")
                    && text.contains(&format!("Log level: {level}"))
            );
            assert!(text.contains("End:") && text.contains("Index diagnostics"));
        }
        let conf = root.join("pixmov.conf");
        fs::write(&conf, "log_level = \"skipped\"\n").unwrap();
        let conf_arg = conf.to_str().unwrap();
        let (code, _, err) = run(
            &[
                "pixmov",
                src_arg,
                dest_arg,
                "--config",
                conf_arg,
                "--dry-run",
                "--missing-date",
                "skip",
                "--quiet",
                "--log-file",
                root.join("log-conf.txt").to_str().unwrap(),
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 0, "{err}");
        assert_eq!(
            counted(&fs::read_to_string(root.join("log-conf.txt")).unwrap()),
            3
        );
        let (code, _, err) = run(
            &[
                "pixmov",
                src_arg,
                dest_arg,
                "--config",
                conf_arg,
                "--dry-run",
                "--missing-date",
                "skip",
                "--quiet",
                "--log-level",
                "info",
                "--log-file",
                root.join("log-conf2.txt").to_str().unwrap(),
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 0, "{err}");
        assert_eq!(
            counted(&fs::read_to_string(root.join("log-conf2.txt")).unwrap()),
            4
        );
    }

    #[test]
    fn default_mtime_fallback_imports_undated_file() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("unknown.png"), b"x").unwrap();
        let dest = root.join("Events");
        let (src_arg, dest_arg) = (src.to_str().unwrap(), dest.to_str().unwrap());
        // Default policy: the local file-modification-time fallback plans the
        // undated file instead of skipping it.
        let (code, out, err) = run(
            &[
                "pixmov",
                src_arg,
                dest_arg,
                "--dry-run",
                "--log-file",
                root.join("dry.log").to_str().unwrap(),
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 0, "{err}");
        assert!(
            out.contains("PLAN unknown.png -> "),
            "default output: {out}"
        );
        assert!(out.contains("[mtime-local]"), "default output: {out}");
        assert!(out.contains("Missing date: 0"), "default output: {out}");
        // --missing-date mtime-utc uses the modification time as UTC.
        let (code, out, err) = run(
            &[
                "pixmov",
                src_arg,
                dest_arg,
                "--dry-run",
                "--missing-date",
                "mtime-utc",
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("[mtime-utc]"), "mtime-utc output: {out}");
        assert!(out.contains("Missing date: 0"), "mtime-utc output: {out}");
        // An explicit --missing-date skip disables the fallback.
        let (code, out, err) = run(
            &[
                "pixmov",
                src_arg,
                dest_arg,
                "--dry-run",
                "--missing-date",
                "skip",
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 0, "{err}");
        assert!(
            out.contains("SKIP unknown.png [missing-date]"),
            "skip output: {out}"
        );
        assert!(out.contains("Missing date: 1"), "skip output: {out}");
    }

    #[test]
    fn default_verbose_item_lines_and_quiet_suppresses_them() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.jpg"), b"AAA").unwrap();
        fs::write(src.join("notes.txt"), b"E").unwrap();
        let dest = root.join("Events");
        let (src_arg, dest_arg) = (src.to_str().unwrap(), dest.to_str().unwrap());
        // Default: item lines print without --verbose.
        let (code, out, err) = run(
            &["pixmov", src_arg, dest_arg, "--dry-run"],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("PLAN a.jpg -> "), "default output: {out}");
        assert!(
            out.contains("SKIP notes.txt [unsupported]"),
            "default output: {out}"
        );
        // --quiet: no per-item lines, but the summary still prints.
        let (code, out, err) = run(
            &["pixmov", src_arg, dest_arg, "--dry-run", "--quiet"],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code, 0, "{err}");
        assert!(!out.contains("PLAN ") && !out.contains("SKIP ") && !out.contains("COPY "));
        assert!(out.contains("Status: completed"));
    }

    #[test]
    fn json_output_emits_ndjson() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.jpg"), b"AAA").unwrap();
        let dest = root.join("Events");
        let argv: Vec<OsString> = [
            "pixmov",
            src.to_str().unwrap(),
            dest.to_str().unwrap(),
            "--output",
            "json",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_args_mode(
            argv,
            &FlowProvider,
            &AtomicBool::new(false),
            &mut out,
            &mut err,
            false,
        );
        let out_text = String::from_utf8(out).unwrap();
        let err_text = String::from_utf8(err).unwrap();
        assert_eq!(code, 0, "stderr: {err_text}");
        assert!(err_text.is_empty(), "stderr: {err_text}");
        // Every stdout line is one JSON object; the event types cover the
        // documented stream and end with the summary event.
        let mut types: Vec<String> = Vec::new();
        let mut summary: Option<serde_json::Value> = None;
        for line in out_text.lines() {
            let value: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("NDJSON line {line:?} failed to parse: {e}"));
            let kind = value["type"].as_str().unwrap_or_default().to_string();
            if kind == "summary" {
                summary = Some(value);
            }
            types.push(kind);
        }
        for expected in ["start", "phase", "source_scanned", "item", "summary"] {
            assert!(
                types.iter().any(|t| t == expected),
                "missing {expected:?} event in output: {out_text}"
            );
        }
        let summary = summary.expect("summary event");
        assert_eq!(summary["status"], serde_json::json!("completed"));
        assert_eq!(summary["counters"]["transferred"], serde_json::json!(1));
        // NDJSON mode prints no plain "Status:" summary line.
        assert!(!out_text.contains("Status:"));
    }

    #[test]
    fn tui_mode_non_tty_falls_back_to_plain() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.jpg"), b"AAA").unwrap();
        let dest = root.join("Events");
        let argv: Vec<OsString> = [
            "pixmov",
            src.to_str().unwrap(),
            dest.to_str().unwrap(),
            "--dry-run",
            "--output",
            "tui",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_args_mode(
            argv,
            &FlowProvider,
            &AtomicBool::new(false),
            &mut out,
            &mut err,
            false,
        );
        let out_text = String::from_utf8(out).unwrap();
        let err_text = String::from_utf8(err).unwrap();
        assert_eq!(code, 0, "stderr: {err_text}");
        // Non-TTY stdout: the TUI mode falls back to plain output.
        assert!(out_text.contains("Status: completed"), "output: {out_text}");
        assert!(
            !out_text.contains("\u{1b}["),
            "ANSI escapes in output: {out_text}"
        );
    }
}

#[cfg(test)]
mod tests_flow_more {
    use super::tests_flow::{run, FlowProvider};
    use super::*;
    use chrono::{TimeZone, Utc};
    use pixmov_core::metadata::DateProvenance;
    use pixmov_core::report::{
        IndexDiagnostics, ItemRecord, ItemStatus, RunCounters, RunStatus, RunSummary, Timings,
    };
    use std::fs;
    use std::io::{self, Write};
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// A writer that fails every write and flush, simulating a broken sink.
    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("writer down"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("writer down"))
        }
    }

    /// A writer that accepts every write except the ones carrying the summary
    /// event, simulating a sink that breaks when the run footer is written.
    /// Successfully written bytes are kept for inspection.
    struct FailOnSummary {
        written: Vec<u8>,
    }

    impl Write for FailOnSummary {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if String::from_utf8_lossy(buf).contains("\"type\":\"summary\"") {
                Err(io::Error::other("summary sink down"))
            } else {
                self.written.extend_from_slice(buf);
                Ok(buf.len())
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn real_run_then_rerun_then_cancel() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.jpg"), b"abc").unwrap();
        let dest = root.join("Events");
        let (src_arg, dest_arg) = (src.to_str().unwrap(), dest.to_str().unwrap());
        let cancel = AtomicBool::new(false);
        let mut out1 = Vec::new();
        let mut err1 = Vec::new();
        let code1 = run_with_args(
            [
                "pixmov",
                src_arg,
                dest_arg,
                "--log-file",
                root.join("run1.log").to_str().unwrap(),
            ]
            .iter()
            .map(OsString::from)
            .collect(),
            &FlowProvider,
            &cancel,
            &mut out1,
            &mut err1,
        );
        assert_eq!(code1, 0);
        let out1 = String::from_utf8(out1).unwrap();
        let err1 = String::from_utf8(err1).unwrap();
        assert!(out1.contains("Status: completed"));
        assert!(out1.contains("Scanned: 1  Transferred: 1  Would transfer: 0"));
        assert!(out1.contains("Bytes transferred: 3"));
        assert!(err1.is_empty());
        let copied = dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg");
        assert_eq!(fs::read(&copied).unwrap(), b"abc");
        let log1 = fs::read_to_string(root.join("run1.log")).unwrap();
        assert!(log1.contains("Pixmov report\nreal\n"));
        assert!(log1.contains(
            "COPY a.jpg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]"
        ));
        assert!(log1.contains("End:"));
        assert!(log1.contains("Scanned: 1  Transferred: 1"));
        let (code2, out2, err2) = run(
            &[
                "pixmov",
                src_arg,
                dest_arg,
                "--log-file",
                root.join("run2.log").to_str().unwrap(),
            ],
            &FlowProvider,
            &AtomicBool::new(false),
        );
        assert_eq!(code2, 0, "{err2}");
        assert!(out2.contains("Duplicates: 1") && out2.contains("Transferred: 0"));
        let log2 = fs::read_to_string(root.join("run2.log")).unwrap();
        assert!(log2
            .contains("SKIP a.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg"));
        let (code3, out3, err3) = run(
            &[
                "pixmov",
                src_arg,
                dest_arg,
                "--dry-run",
                "--log-file",
                root.join("run3.log").to_str().unwrap(),
            ],
            &FlowProvider,
            &AtomicBool::new(true),
        );
        assert_eq!(code3, 130, "{err3}");
        assert!(out3.contains("Status: interrupted") && out3.contains("Scanned: 0"));
        let log3 = fs::read_to_string(root.join("run3.log")).unwrap();
        assert!(log3.contains("Status: interrupted") && log3.contains("End:"));
    }

    #[test]
    fn cli_sink_write_failures() {
        let dir = tempdir().unwrap();
        let log = dir.path().join("report.log");
        fs::write(&log, b"x").unwrap();
        let file = fs::File::open(&log).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut sink = CliSink {
                verbose: true,
                log_level: LogLevel::Info,
                log_file: Some(file),
                out: &mut out,
                err: &mut err,
            };
            let rec = ItemRecord {
                source: "a.jpg".into(),
                size_bytes: 1,
                status: ItemStatus::Transferred {
                    target: "x.jpg".into(),
                    provenance: DateProvenance::ExifOriginal,
                },
            };
            assert!(sink.on_item(&rec).is_err());
            let summary = RunSummary {
                status: RunStatus::Completed,
                dry_run: false,
                operation: OperationMode::Copy,
                counters: RunCounters::default(),
                diagnostics: IndexDiagnostics::default(),
                timings: Timings::default(),
                started_at: Utc.with_ymd_and_hms(2026, 12, 22, 9, 42, 12).unwrap(),
                finished_at: Utc.with_ymd_and_hms(2026, 12, 22, 9, 42, 13).unwrap(),
            };
            assert!(sink.write_footer(&summary).is_err());
        }
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        let mut fw = FailingWriter;
        {
            let mut sink = CliSink {
                verbose: true,
                log_level: LogLevel::Info,
                log_file: None,
                out: &mut fw,
                err: &mut err2,
            };
            let rec = ItemRecord {
                source: "a.jpg".into(),
                size_bytes: 0,
                status: ItemStatus::Unsupported,
            };
            assert!(sink.on_item(&rec).is_err());
        }
        let mut fw2 = FailingWriter;
        {
            let mut sink = CliSink {
                verbose: false,
                log_level: LogLevel::Info,
                log_file: None,
                out: &mut out2,
                err: &mut fw2,
            };
            assert!(sink
                .on_run_error(&RunErrorRecord {
                    code: "X".into(),
                    message: "m".into()
                })
                .is_err());
        }
    }

    #[test]
    fn cli_sink_run_error_reaches_info_log_and_stderr() {
        // A run error always prints to stderr and, at the default info log
        // level, also lands in the report log file (unlike the skipped level,
        // which filters error-class records out of the log).
        let dir = tempdir().unwrap();
        let log = dir.path().join("report.log");
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut sink = CliSink {
                verbose: true,
                log_level: LogLevel::Info,
                log_file: Some(fs::File::create(&log).unwrap()),
                out: &mut out,
                err: &mut err,
            };
            sink.on_run_error(&RunErrorRecord {
                code: "RUN_X".into(),
                message: "bad".into(),
            })
            .unwrap();
        }
        let err_text = String::from_utf8(err).unwrap();
        assert_eq!(err_text, "RUN ERROR [RUN_X] bad\n");
        let log_text = fs::read_to_string(&log).unwrap();
        assert_eq!(log_text, "RUN ERROR [RUN_X] bad\n");
        // Run errors go to stderr only, never to the stdout stream.
        assert!(out.is_empty());
    }

    #[test]
    fn dispatch_json_start_write_failure() {
        // A broken stdout writer fails the NDJSON start event before any
        // event is emitted: dispatch reports REPORT_WRITE_FAILED and exits 1.
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        let dest = root.join("Events");
        let argv: Vec<OsString> = [
            "pixmov",
            src.to_str().unwrap(),
            dest.to_str().unwrap(),
            "--dry-run",
            "--output",
            "json",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let mut fw = FailingWriter;
        let mut err = Vec::new();
        let code = run_with_args_mode(
            argv,
            &FlowProvider,
            &AtomicBool::new(false),
            &mut fw,
            &mut err,
            false,
        );
        assert_eq!(code, 1);
        let err_text = String::from_utf8(err).unwrap();
        assert!(
            err_text.contains("error [REPORT_WRITE_FAILED]"),
            "stderr: {err_text}"
        );
        assert!(err_text.contains("writer down"), "stderr: {err_text}");
    }

    #[test]
    fn dispatch_json_summary_write_failure() {
        // The start and item events stream successfully, but the summary
        // write fails: dispatch reports REPORT_WRITE_FAILED and exits 1
        // after the events already written to the sink.
        let dir = tempdir().unwrap();
        let root = dir.path();
        let src = root.join("card");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.jpg"), b"AAA").unwrap();
        let dest = root.join("Events");
        let argv: Vec<OsString> = [
            "pixmov",
            src.to_str().unwrap(),
            dest.to_str().unwrap(),
            "--dry-run",
            "--output",
            "json",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let mut failing_out = FailOnSummary {
            written: Vec::new(),
        };
        let mut err = Vec::new();
        let code = run_with_args_mode(
            argv,
            &FlowProvider,
            &AtomicBool::new(false),
            &mut failing_out,
            &mut err,
            false,
        );
        assert_eq!(code, 1);
        let err_text = String::from_utf8(err).unwrap();
        assert!(
            err_text.contains("error [REPORT_WRITE_FAILED]"),
            "stderr: {err_text}"
        );
        assert!(err_text.contains("summary sink down"), "stderr: {err_text}");
        // The events written before the failure are preserved; the summary
        // event never reaches the writer.
        let written = String::from_utf8(failing_out.written.clone()).unwrap();
        assert!(
            written.contains("\"type\":\"start\""),
            "written events: {written}"
        );
        assert!(
            !written.contains("\"type\":\"summary\""),
            "written events: {written}"
        );
    }
}
