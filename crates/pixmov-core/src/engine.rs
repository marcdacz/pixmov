//! Run setup: options, resolved roots, and event/result plumbing.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use chrono::Utc;

use crate::bestshot::{
    analyze_basic_image, basic_from_quality, BestShotMode, BestShotProfile, BASIC_MODEL_VERSION,
};
use crate::config::{LogLevel, MissingDatePolicy, OperationMode};
use crate::duplicate::{check_duplicate, DuplicateError, DuplicateOutcome};
use crate::duplicate::{compare_files, hash_file, virtual_signature};
use crate::index::{
    acquire_lock, open_for_dry_run, BurstAnchor, DestinationLock, Index, IndexError, StoredFeatures,
};
use crate::metadata::CaptureDate;
use crate::metadata::{
    select_capture_date, validate_media_format, FormatResolution, MediaKind, MetadataError,
    MetadataProvider, RawMetadata,
};
use crate::report::{
    BestShotFrameRecord, BestShotRecord, IndexDiagnostics, ItemRecord, ItemStatus, RunCounters,
    RunErrorRecord, RunPhase, RunStatus, RunSummary, Timings,
};
use crate::scan::{
    scan_destination, scan_source, signature_of_regular_file, DestinationEntry, FileSignature,
    SourceEntryKind,
};
use crate::smartshot::{analyze_smart_image, SMART_MODEL_VERSION};
use crate::template::NameTemplate;
use crate::template::TemplateError;
use crate::transfer::{
    copy_file_verified, copy_file_verified_inplace, detect_case_insensitive, prepare_target_parent,
    sync_dir, validate_target_parent_existing, NameReservations, TransferError,
};

/// Fully resolved options for one transfer run.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub dry_run: bool,
    pub verify_duplicates: bool,
    pub clean_source_duplicates: bool,
    pub reclassify: bool,
    /// Whether files are published by writing directly into an exclusively
    /// created final target (`true`) instead of staged, verified publication
    /// with an atomic rename (`false`, the default). In-place publication is
    /// faster on filesystems without hard links, but the target is visible
    /// while the copy runs and a crash can leave a partial target behind.
    /// Existing targets are never overwritten.
    pub inplace: bool,
    pub skip_bursts: bool,
    pub rebuild_index: bool,
    pub log_file: Option<PathBuf>,
    pub log_level: LogLevel,
    pub missing_date: MissingDatePolicy,
    pub mode: OperationMode,
    pub template: NameTemplate,
    pub burst_window_seconds: f64,
    pub burst_threshold: u32,
    pub best_shot_mode: BestShotMode,
    pub best_shot_profile: BestShotProfile,
}

/// An error raised while preparing a run, with a stable machine-readable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupError {
    pub code: &'static str,
    pub message: String,
}

impl SetupError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for SetupError {}

/// Run roots and settings after validation, ready for execution.
#[derive(Debug, Clone)]
pub struct PreparedRun {
    pub source_root: PathBuf,
    pub destination_root: PathBuf,
    pub dry_run: bool,
    pub verify_duplicates: bool,
    pub clean_source_duplicates: bool,
    pub reclassify: bool,
    /// Whether files are published by writing directly into an exclusively
    /// created final target (`true`) instead of staged, verified publication
    /// with an atomic rename (`false`, the default). In-place publication is
    /// faster on filesystems without hard links, but the target is visible
    /// while the copy runs and a crash can leave a partial target behind.
    /// Existing targets are never overwritten.
    pub inplace: bool,
    pub skip_bursts: bool,
    pub rebuild_index: bool,
    pub log_file: Option<PathBuf>,
    pub log_level: LogLevel,
    pub missing_date: MissingDatePolicy,
    pub mode: OperationMode,
    pub template: NameTemplate,
    pub burst_window_seconds: f64,
    pub burst_threshold: u32,
    pub best_shot_mode: BestShotMode,
    pub best_shot_profile: BestShotProfile,
}

/// Receives per-item and per-run-error events during a transfer.
pub trait EventSink {
    fn on_item(&mut self, record: &crate::report::ItemRecord) -> std::io::Result<()>;
    fn on_run_error(&mut self, record: &crate::report::RunErrorRecord) -> std::io::Result<()>;
    /// The run entered `phase`. Additive progress notification.
    fn on_phase(&mut self, _phase: crate::report::RunPhase) -> std::io::Result<()> {
        Ok(())
    }
    /// The source inventory completed with `total_entries` entries, of which
    /// `photo_entries` are photos. Additive progress notification.
    fn on_source_scanned(
        &mut self,
        _total_entries: usize,
        _photo_entries: usize,
    ) -> std::io::Result<()> {
        Ok(())
    }
    /// Planning has completed `done` of `total` photo entries. Additive
    /// progress notification.
    fn on_planning_progress(&mut self, _done: usize, _total: usize) -> std::io::Result<()> {
        Ok(())
    }
    /// A burst group's best-shot selection outcome. Additive notification.
    fn on_best_shot(&mut self, _record: &crate::report::BestShotRecord) -> std::io::Result<()> {
        Ok(())
    }
}

/// The outcome of one transfer run.
#[derive(Debug)]
pub struct RunResult {
    pub summary: crate::report::RunSummary,
    pub report_write_error: Option<String>,
}

impl RunResult {
    pub fn exit_code(&self) -> i32 {
        self.summary.exit_code()
    }
}

fn not_found_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::NotFound, "path does not exist")
}

/// Resolve a path against the real filesystem: make it absolute, resolve the deepest
/// existing ancestor through symlinks, then apply the remaining components lexically.
pub fn resolve_actual_path(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    // Walk up until an existing ancestor is found, collecting the components
    // that do not exist yet (deepest first).
    let mut existing = absolute.as_path();
    let mut remainder: Vec<OsString> = Vec::new();
    loop {
        match fs::symlink_metadata(existing) {
            Ok(_) => break,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Collect the missing tail for lexical re-application: a normal
                // component is pushed as-is, a trailing `..` steps up a level,
                // and any other tail cannot be resolved further.
                match existing.components().next_back() {
                    Some(Component::Normal(name)) => {
                        remainder.push(name.to_os_string());
                        existing = existing.parent().ok_or_else(not_found_error)?;
                    }
                    Some(Component::ParentDir) => {
                        remainder.push(OsString::from(".."));
                        existing = existing.parent().ok_or_else(not_found_error)?;
                    }
                    _ => return Err(not_found_error()),
                }
            }
            Err(err) => return Err(err),
        }
    }
    // Resolve the existing ancestor through symlinks, then re-apply the
    // remaining components in original order.
    let mut result = existing.canonicalize()?;
    for name in remainder.iter().rev() {
        for component in Path::new(name).components() {
            match component {
                Component::Normal(part) => result.push(part),
                Component::ParentDir => {
                    let _ = result.pop();
                }
                Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            }
        }
    }
    Ok(result)
}

/// Validate and resolve the source and destination roots for a run.
pub fn resolve_roots(source: &Path, destination: &Path) -> Result<(PathBuf, PathBuf), SetupError> {
    // Source must exist, be a directory, and be readable.
    let source_meta = fs::metadata(source).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => SetupError::new(
            "INVALID_SOURCE",
            format!("Source directory does not exist: {}", source.display()),
        ),
        _ => SetupError::new(
            "INVALID_SOURCE",
            format!("Source directory is not accessible: {err}"),
        ),
    })?;
    if !source_meta.is_dir() {
        return Err(SetupError::new(
            "SOURCE_NOT_DIRECTORY",
            "Source path is not a directory.",
        ));
    }
    let source_root = source.canonicalize().map_err(|err| {
        SetupError::new(
            "INVALID_SOURCE",
            format!("Source directory is not accessible: {err}"),
        )
    })?;
    fs::read_dir(&source_root).map_err(|err| {
        SetupError::new(
            "SOURCE_UNREADABLE",
            format!("Source directory is not readable: {err}"),
        )
    })?;

    // Destination may be an existing directory, a symlink to one, or a
    // not-yet-existing path under an existing directory.
    let not_a_dir = || {
        SetupError::new(
            "INVALID_DESTINATION",
            "Destination path exists and is not a directory.",
        )
    };
    let parent_not_a_dir = || {
        SetupError::new(
            "INVALID_DESTINATION",
            "Destination parent path is not a directory.",
        )
    };
    let inaccessible = |err| {
        SetupError::new(
            "INVALID_DESTINATION",
            format!("Destination path is not accessible: {err}"),
        )
    };
    let dest_root = match fs::symlink_metadata(destination) {
        Ok(meta) if meta.file_type().is_symlink() => {
            match fs::metadata(destination) {
                Ok(target) if target.is_dir() => {}
                _ => return Err(not_a_dir()),
            }
            destination.canonicalize().map_err(inaccessible)?
        }
        Ok(meta) if meta.is_dir() => destination.canonicalize().map_err(inaccessible)?,
        Ok(_) => return Err(not_a_dir()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let resolved = resolve_actual_path(destination).map_err(|err| {
                SetupError::new(
                    "INVALID_DESTINATION",
                    format!("Invalid destination path: {err}"),
                )
            })?;
            // The deepest existing ancestor of the resolved path must be a directory.
            let mut cur = resolved.as_path();
            loop {
                match fs::symlink_metadata(cur) {
                    Ok(_) => break,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => match cur.parent() {
                        Some(parent) => cur = parent,
                        None => break,
                    },
                    Err(_) => return Err(parent_not_a_dir()),
                }
            }
            if !fs::metadata(cur).map(|meta| meta.is_dir()).unwrap_or(false) {
                return Err(parent_not_a_dir());
            }
            resolved
        }
        Err(err) => return Err(inaccessible(err)),
    };

    // Source and destination must not contain one another.
    if source_root == dest_root
        || dest_root.starts_with(&source_root)
        || source_root.starts_with(&dest_root)
    {
        return Err(SetupError {
            code: "OVERLAPPING_ROOTS",
            message: "Source and destination directories overlap.\nChoose a destination outside the source tree.".to_string(),
        });
    }
    Ok((source_root, dest_root))
}

/// Validate the optional log-file path for a run.
///
/// The path must name a file, must not exist yet (including through symlinks),
/// must be outside the source tree, and—if it lands inside the destination—must
/// not occupy the reserved `.pixmov` state directory or use a supported media
/// extension. The resolved parent directory must exist (or, for a real run,
/// have an existing ancestor that can be created under later).
pub fn validate_log_path(
    log_path: &Path,
    dry_run: bool,
    source_root: &Path,
    destination_root: &Path,
) -> Result<PathBuf, SetupError> {
    // The path must name a file, not a bare root or parent reference.
    if log_path.file_name().is_none() {
        return Err(SetupError::new(
            "INVALID_LOG_PATH",
            "Log path must name a file.",
        ));
    }
    // The log file must not already exist.
    match fs::symlink_metadata(log_path) {
        Ok(_) => {
            return Err(SetupError::new(
                "LOG_EXISTS",
                format!("Log file already exists: {}", log_path.display()),
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(SetupError::new(
                "INVALID_LOG_PATH",
                format!("Invalid log path: {err}"),
            ));
        }
    }
    // Resolve the path through symlinks and re-check: resolution can surface
    // an existing target the original lookup could not see.
    let resolved = resolve_actual_path(log_path)
        .map_err(|err| SetupError::new("INVALID_LOG_PATH", format!("Invalid log path: {err}")))?;
    if fs::symlink_metadata(&resolved).is_ok() {
        return Err(SetupError::new(
            "LOG_EXISTS",
            format!("Log file already exists: {}", log_path.display()),
        ));
    }
    // The log must not be written inside the source tree.
    if resolved.starts_with(source_root) {
        return Err(SetupError::new(
            "LOG_INSIDE_SOURCE",
            "Log file must be outside the source directory.",
        ));
    }
    // A log inside the destination must avoid reserved state paths and must
    // not claim a supported media extension.
    if let Ok(rel) = resolved.strip_prefix(destination_root) {
        if crate::template::is_reserved_state_path(rel) {
            return Err(SetupError::new(
                "LOG_RESERVED_PATH",
                "Log file must not be inside the reserved .pixmov state directory.",
            ));
        }
        if crate::metadata::classify_path(&resolved).is_some() {
            return Err(SetupError::new(
                "LOG_MEDIA_EXTENSION",
                "Log file inside the destination must not use a supported media extension.",
            ));
        }
    }
    // The resolved parent directory must be a directory; if it does not exist
    // yet, a dry run requires it to exist, while a real run only requires an
    // existing ancestor to create under.
    let parent = resolved.parent().ok_or_else(|| {
        SetupError::new("INVALID_LOG_PATH", "Log path must have a parent directory.")
    })?;
    match fs::symlink_metadata(parent) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(SetupError::new(
                "INVALID_LOG_PATH",
                "Log parent path is not a directory.",
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if dry_run {
                return Err(SetupError::new(
                    "LOG_PARENT_MISSING",
                    "Dry run requires an existing parent directory for the log file.",
                ));
            }
            let mut cur = parent.to_path_buf();
            loop {
                match fs::symlink_metadata(&cur) {
                    Ok(meta) if meta.is_dir() => break,
                    Ok(_) => {
                        return Err(SetupError::new(
                            "INVALID_LOG_PATH",
                            "Log parent path is not a directory.",
                        ));
                    }
                    Err(err2) if err2.kind() == std::io::ErrorKind::NotFound => {
                        if !cur.pop() {
                            return Err(SetupError::new(
                                "INVALID_LOG_PATH",
                                "Log parent path has no existing ancestor.",
                            ));
                        }
                    }
                    Err(err2) => {
                        return Err(SetupError::new(
                            "INVALID_LOG_PATH",
                            format!("Invalid log parent path: {err2}"),
                        ));
                    }
                }
            }
        }
        Err(err) => {
            return Err(SetupError::new(
                "INVALID_LOG_PATH",
                format!("Invalid log parent path: {err}"),
            ));
        }
    }
    Ok(resolved)
}

/// Validate all run options and resolve them into a [`PreparedRun`], checking
/// the roots, the optional log-file path, and metadata-provider availability.
pub fn validate_setup(
    options: &RunOptions,
    provider: &dyn crate::metadata::MetadataProvider,
) -> Result<PreparedRun, SetupError> {
    let (source_root, destination_root) = resolve_roots(&options.source, &options.destination)?;
    let log_file = options
        .log_file
        .as_ref()
        .map(|path| validate_log_path(path, options.dry_run, &source_root, &destination_root))
        .transpose()?;
    provider
        .check_available()
        .map_err(|err| SetupError::new("METADATA_UNAVAILABLE", err.to_string()))?;
    Ok(PreparedRun {
        source_root,
        destination_root,
        dry_run: options.dry_run,
        verify_duplicates: options.verify_duplicates,
        clean_source_duplicates: options.clean_source_duplicates,
        reclassify: options.reclassify,
        inplace: options.inplace,
        skip_bursts: options.skip_bursts,
        rebuild_index: options.rebuild_index,
        log_file,
        log_level: options.log_level,
        missing_date: options.missing_date,
        mode: options.mode,
        template: options.template.clone(),
        burst_window_seconds: options.burst_window_seconds,
        burst_threshold: options.burst_threshold,
        best_shot_mode: options.best_shot_mode,
        best_shot_profile: options.best_shot_profile,
    })
}

/// Open the run's report/log file, creating its parent directory first unless
/// this is a dry run. Returns `None` when no log file is configured.
pub fn open_report_file(
    prepared: &PreparedRun,
) -> Result<Option<(PathBuf, std::fs::File)>, SetupError> {
    let path = match prepared.log_file.clone() {
        Some(path) => path,
        None => return Ok(None),
    };
    if !prepared.dry_run {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                SetupError::new(
                    "LOG_OPEN_FAILED",
                    format!("Could not create log directory: {err}"),
                )
            })?;
        }
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|err| {
            SetupError::new(
                "LOG_OPEN_FAILED",
                format!("Could not create log file {}: {err}", path.display()),
            )
        })?;
    Ok(Some((path, file)))
}

// ---------------------------------------------------------------------------
// Engine state, environment setup, and emit helpers.
// ---------------------------------------------------------------------------

/// An error raised while setting up the engine for a run, with a stable
/// machine-readable code.
#[derive(Debug)]
struct EngineError {
    code: &'static str,
    message: String,
}

/// Prepare the engine environment for one run: open the destination index
/// (real or dry-run), take the destination lock for real runs, inventory the
/// destination, and refresh the index.
fn setup_environment(
    prepared: &PreparedRun,
    diagnostics: &mut IndexDiagnostics,
    timings: &mut Timings,
) -> Result<(Index, Option<DestinationLock>, Vec<DestinationEntry>), EngineError> {
    let refresh_start = Instant::now();
    let mut index;
    let lock;
    if prepared.dry_run {
        index =
            open_for_dry_run(&prepared.destination_root, prepared.rebuild_index).map_err(|e| {
                EngineError {
                    code: e.code(),
                    message: e.to_string(),
                }
            })?;
        lock = None;
    } else {
        fs::create_dir_all(&prepared.destination_root).map_err(|e| EngineError {
            code: "DESTINATION_CREATE_FAILED",
            message: format!(
                "Could not create destination directory {}: {e}",
                prepared.destination_root.display()
            ),
        })?;
        lock = Some(
            acquire_lock(&prepared.destination_root).map_err(|e| EngineError {
                code: e.code(),
                message: e.to_string(),
            })?,
        );
        index = Index::open_persistent(&prepared.destination_root, prepared.rebuild_index)
            .map_err(|e| EngineError {
                code: e.code(),
                message: e.to_string(),
            })?;
    }
    let entries = if prepared.dry_run && fs::symlink_metadata(&prepared.destination_root).is_err() {
        Vec::new()
    } else {
        scan_destination(&prepared.destination_root).map_err(|errors| EngineError {
            code: "DESTINATION_INVENTORY_INCOMPLETE",
            message: format!(
                "Destination inventory could not be completed:\n{}",
                errors.join("\n")
            ),
        })?
    };
    let stats = index
        .refresh_destination(&entries)
        .map_err(|e| EngineError {
            code: e.code(),
            message: e.to_string(),
        })?;
    diagnostics.destination_paths_inspected += stats.inspected;
    diagnostics.cached_digests_reused += stats.cached_digests_reused;
    timings.index_refresh = refresh_start.elapsed();
    Ok((index, lock, entries))
}

/// Shared state threaded through the transfer engine for one run.
struct EngineState<'a> {
    prepared: &'a PreparedRun,
    index: Index,
    _lock: Option<DestinationLock>,
    reservations: NameReservations,
    diagnostics: IndexDiagnostics,
    timings: Timings,
    counters: RunCounters,
    last_success_target: Option<PathBuf>,
    sink: &'a mut dyn EventSink,
    cancel: &'a AtomicBool,
    report_write_error: Option<String>,
    /// ExifTool probes already performed while classifying unsupported
    /// extensions, keyed by source-relative path with the signature they
    /// were probed against.
    sniffed_raw: HashMap<PathBuf, (FileSignature, RawMetadata)>,
}

impl EngineState<'_> {
    /// Whether a cancellation has been requested.
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Read raw metadata, reusing a probe cached during unknown-extension
    /// format detection when the source signature still matches.
    fn read_raw_cached(
        &mut self,
        provider: &dyn MetadataProvider,
        source_relative: &Path,
        source_abs: &Path,
        source_sig: &FileSignature,
    ) -> Result<RawMetadata, MetadataError> {
        if let Some((cached_sig, raw)) = self.sniffed_raw.get(source_relative) {
            if cached_sig == source_sig {
                let raw = raw.clone();
                self.sniffed_raw.remove(source_relative);
                return Ok(raw);
            }
        }
        provider.read_raw(source_abs)
    }

    /// Record a report-write failure: store the error and count one run
    /// error. Returns false so callers can stop processing.
    fn sink_error(&mut self, error: std::io::Error) -> bool {
        self.report_write_error = Some(error.to_string());
        self.counters.record_run_error();
        false
    }

    /// Record and emit one item outcome. Returns false when the report
    /// could not be written.
    fn emit_item(&mut self, record: &ItemRecord) -> bool {
        self.counters.record_item(&record.status, record.size_bytes);
        // Track the last successfully (re-)materialized target for later
        // slices; any non-transfer outcome clears it.
        self.last_success_target = match &record.status {
            ItemStatus::Transferred { target, .. }
            | ItemStatus::WouldTransfer { target, .. }
            | ItemStatus::Moved { target, .. }
            | ItemStatus::WouldMove { target, .. } => Some(target.clone()),
            ItemStatus::Duplicate { .. }
            | ItemStatus::DuplicateRemoved { .. }
            | ItemStatus::WouldRemoveDuplicate { .. }
            | ItemStatus::Burst { .. }
            | ItemStatus::Similar { .. }
            | ItemStatus::Unsupported
            | ItemStatus::MissingDate
            | ItemStatus::Special
            | ItemStatus::Failed { .. } => None,
        };
        match self.sink.on_item(record) {
            Ok(()) => true,
            Err(e) => self.sink_error(e),
        }
    }

    /// Record and emit one run-level error. Returns false when the report
    /// could not be written.
    fn emit_run_error(&mut self, code: &str, message: String) -> bool {
        self.counters.record_run_error();
        let record = RunErrorRecord {
            code: code.to_string(),
            message,
        };
        match self.sink.on_run_error(&record) {
            Ok(()) => true,
            Err(e) => self.sink_error(e),
        }
    }

    /// Announce a run phase to the sink. Returns false when the report
    /// could not be written.
    fn emit_phase(&mut self, phase: crate::report::RunPhase) -> bool {
        match self.sink.on_phase(phase) {
            Ok(()) => true,
            Err(e) => self.sink_error(e),
        }
    }

    /// Announce the source-inventory totals to the sink. Returns false when
    /// the report could not be written.
    fn emit_source_scanned(&mut self, total_entries: usize, photo_entries: usize) -> bool {
        match self.sink.on_source_scanned(total_entries, photo_entries) {
            Ok(()) => true,
            Err(e) => self.sink_error(e),
        }
    }

    /// Announce planning progress to the sink. Returns false when the report
    /// could not be written.
    fn emit_planning_progress(&mut self, done: usize, total: usize) -> bool {
        match self.sink.on_planning_progress(done, total) {
            Ok(()) => true,
            Err(e) => self.sink_error(e),
        }
    }

    /// Emit one best-shot selection record. Returns false when the report
    /// could not be written.
    fn emit_best_shot(&mut self, record: &BestShotRecord) -> bool {
        match self.sink.on_best_shot(record) {
            Ok(()) => true,
            Err(e) => self.sink_error(e),
        }
    }
}

// ---------------------------------------------------------------------------
// Two-phase photo burst planning.
// ---------------------------------------------------------------------------

/// How one photo relates to the kept frame of its burst group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelationKind {
    Burst,
    Similar,
}

/// One source photo staged for two-phase planning, carrying everything the
/// second phase needs: identity, metadata, and the planned target.
#[derive(Debug, Clone)]
struct PlannedPhoto {
    source_relative: PathBuf,
    source_abs: PathBuf,
    source_sig: FileSignature,
    preflight_digest: Option<[u8; 32]>,
    rendered: PathBuf,
    date: crate::metadata::CaptureDate,
    raw: crate::metadata::RawMetadata,
    explicit_burst_id: Option<String>,
    camera: (Option<String>, Option<String>, Option<String>),
    timestamp: chrono::NaiveDateTime,
    reliable_capture: bool,
    features: Option<crate::burst::VisualFeatures>,
    reserved_target: Option<PathBuf>,
    relation: Option<RelationKind>,
    /// Hash of the original inferred cluster anchor, recorded on the kept
    /// frame of an inferred group.
    anchor_hash: Option<u64>,
}

/// The role a planned photo will play once its burst group is resolved.
#[derive(Debug, Clone)]
enum PhotoRole {
    Keep,
    Burst {
        kept_target: PathBuf,
    },
    Similar {
        kept_target: PathBuf,
    },
    Skipped {
        relation: RelationKind,
        kept_index: usize,
    },
}

/// One entry of the run plan: either a fully resolved item outcome, or a
/// pending photo awaiting burst-group resolution.
// Boxing the pending variant would change the planned shape; the size
// difference is acceptable.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
enum PhotoPlan {
    Item(ItemRecord),
    Pending {
        photo: PlannedPhoto,
        role: PhotoRole,
    },
    /// A resolved non-photo item (for example a video detected in a
    /// photo-extension file) that bypasses burst grouping.
    Direct(PlannedPhoto),
}

/// Normalize an identity field: trim surrounding whitespace and treat empty
/// strings as absent.
fn normalized_identity(value: Option<&str>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Build the camera identity key for burst grouping: trimmed make, model,
/// and serial number.
fn camera_identity_key(
    raw: &crate::metadata::RawMetadata,
) -> (Option<String>, Option<String>, Option<String>) {
    (
        normalized_identity(raw.camera_make.as_deref()),
        normalized_identity(raw.camera_model.as_deref()),
        normalized_identity(raw.camera_serial.as_deref()),
    )
}

/// Format a capture timestamp for storage in the index `capture_time`
/// column: ISO-like text with fractional-second precision.
fn format_burst_timestamp(dt: chrono::NaiveDateTime) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S.%f").to_string()
}

/// Parse a timestamp written by [`format_burst_timestamp`].
fn parse_burst_timestamp(s: &str) -> Option<chrono::NaiveDateTime> {
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S.%f").ok()
}

/// One destination file anchoring a burst or similar-frame relation,
/// resolved from the destination index with anchor metadata backfilled
/// from the destination file where needed.
#[derive(Debug, Clone)]
struct DestinationAnchor {
    relative_path: PathBuf,
    explicit_burst_id: Option<String>,
    relation: RelationKind,
    camera: (Option<String>, Option<String>, Option<String>),
    timestamp: chrono::NaiveDateTime,
    hash: Option<u64>,
}

/// Load destination burst anchors from the index. Rows missing a capture
/// time — or burst rows missing a perceptual hash — are backfilled by
/// reading the destination file, and the enriched features are persisted
/// back to the index. Rows without a recognized relation, an unreadable or
/// invalid file, or a missing date are skipped. Index errors abort with
/// `Err(())` after emitting a run error.
fn load_destination_anchors(
    state: &mut EngineState<'_>,
    provider: &dyn MetadataProvider,
) -> Result<Vec<DestinationAnchor>, ()> {
    let rows: Vec<BurstAnchor> = match state.index.burst_anchors() {
        Ok(rows) => rows,
        Err(e) => {
            let _ = state.emit_run_error(e.code(), e.to_string());
            return Err(());
        }
    };
    let mut anchors = Vec::new();
    for row in rows {
        let relation = match row.relation.as_deref() {
            Some("burst") => RelationKind::Burst,
            Some("similar") => RelationKind::Similar,
            _ => continue,
        };
        let mut capture_time = row.capture_time.clone();
        let mut camera = (
            row.camera_make.clone(),
            row.camera_model.clone(),
            row.camera_serial.clone(),
        );
        let mut hash = row.perceptual_hash;
        let quality = row.quality_score.unwrap_or(0.0);
        // Backfill missing anchor metadata from the destination file.
        if capture_time.is_none() || (relation == RelationKind::Burst && hash.is_none()) {
            let dest_abs = state.prepared.destination_root.join(&row.relative_path);
            let start = Instant::now();
            let raw = match provider.read_raw(&dest_abs) {
                Ok(r) => r,
                Err(_) => {
                    state.timings.metadata_extraction += start.elapsed();
                    continue;
                }
            };
            if validate_media_format(&dest_abs, &raw).is_err() {
                state.timings.metadata_extraction += start.elapsed();
                continue;
            }
            let date = select_capture_date(
                MediaKind::Photo,
                &raw,
                crate::config::MissingDatePolicy::Skip,
                None,
            );
            let features = if hash.is_none() {
                provider.visual_features(&dest_abs, &raw).unwrap_or(None)
            } else {
                None
            };
            state.timings.metadata_extraction += start.elapsed();
            let Some(date) = date else { continue };
            let ts = crate::burst::effective_timestamp(&date, &raw);
            capture_time = Some(format_burst_timestamp(ts));
            camera = camera_identity_key(&raw);
            let mut sf = match state.index.features_for_path(&row.relative_path) {
                Ok(Some(f)) => f,
                Ok(None) => StoredFeatures::default(),
                Err(e) => {
                    let _ = state.emit_run_error(e.code(), e.to_string());
                    return Err(());
                }
            };
            sf.capture_time = capture_time.clone();
            sf.camera_make = camera.0.clone();
            sf.camera_model = camera.1.clone();
            sf.camera_serial = camera.2.clone();
            sf.relation = row.relation.clone();
            sf.burst_id = row.explicit_burst_id.clone();
            if let Some(vf) = features {
                hash = Some(vf.hash);
                sf.perceptual_hash = Some(vf.hash);
                sf.perceptual_algo = Some(crate::burst::PERCEPTUAL_ALGO.to_string());
                sf.quality_score = Some(vf.quality.score);
                sf.quality_sharpness = Some(vf.quality.sharpness);
                sf.quality_exposure = Some(vf.quality.exposure);
                sf.quality_pixels = Some(vf.quality.resolution);
            } else {
                sf.perceptual_hash = hash;
                sf.quality_score = Some(quality);
            }
            if let Err(e) = state.index.update_features(&row.relative_path, &sf) {
                let _ = state.emit_run_error(e.code(), e.to_string());
                return Err(());
            }
        }
        let Some(timestamp) = capture_time.as_deref().and_then(parse_burst_timestamp) else {
            continue;
        };
        anchors.push(DestinationAnchor {
            relative_path: row.relative_path,
            explicit_burst_id: row.explicit_burst_id,
            relation,
            camera,
            timestamp,
            // Prefer the recorded cluster anchor hash; legacy rows without
            // one fall back to the (possibly backfilled) perceptual hash.
            hash: row.anchor_hash.or(hash),
        });
    }
    Ok(anchors)
}

/// Composite quality score of a pending photo's visual features; 0.0 when
/// the plan is not pending or features have not been extracted yet.
fn photo_score(plan: &PhotoPlan) -> f64 {
    match plan {
        PhotoPlan::Pending { photo, .. } => photo
            .features
            .as_ref()
            .map(|f| f.quality.score)
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Whether two capture timestamps fall within `window_seconds` of each other.
fn within_window(a: chrono::NaiveDateTime, b: chrono::NaiveDateTime, window_seconds: f64) -> bool {
    match (a - b).num_nanoseconds() {
        Some(n) => (n.unsigned_abs() as f64) <= window_seconds * 1e9,
        None => false,
    }
}

/// Extract visual features for `plans[idx]` when it is a pending photo
/// without features yet. Provider errors are treated as missing features.
fn ensure_photo_features(
    state: &mut EngineState<'_>,
    provider: &dyn MetadataProvider,
    plans: &mut [(PathBuf, PhotoPlan)],
    idx: usize,
) {
    let (needs, path, raw) = match &plans[idx].1 {
        PhotoPlan::Pending { photo, .. } => (
            photo.features.is_none(),
            photo.source_abs.clone(),
            photo.raw.clone(),
        ),
        _ => return,
    };
    if !needs {
        return;
    }
    let start = Instant::now();
    let features = provider.visual_features(&path, &raw).unwrap_or(None);
    state.timings.metadata_extraction += start.elapsed();
    if let PhotoPlan::Pending { photo, .. } = &mut plans[idx].1 {
        photo.features = features;
    }
}

/// Build a failed item record for `source`.
fn failed_record(source: &Path, code: &str, message: String, size_bytes: u64) -> ItemRecord {
    ItemRecord {
        source: source.to_path_buf(),
        status: ItemStatus::Failed {
            code: code.to_string(),
            message,
        },
        size_bytes,
    }
}

/// Emit a failed item record for `source_relative`. Returns false when the
/// report could not be written.
fn emit_failed(
    state: &mut EngineState<'_>,
    source_relative: &Path,
    code: &str,
    message: String,
    size_bytes: u64,
) -> bool {
    let rec = failed_record(source_relative, code, message, size_bytes);
    state.emit_item(&rec)
}

/// The stable machine-readable code for a transfer error.
fn transfer_error_code(error: &TransferError) -> &'static str {
    match error {
        TransferError::SourceChanged(_) => "SOURCE_CHANGED",
        TransferError::TargetExists(_) => "TARGET_EXISTS",
        TransferError::UnsafeTargetParent(_) => "UNSAFE_TARGET_PARENT",
        TransferError::StagedVerificationMismatch(_) => "COPY_VERIFICATION_FAILED",
        TransferError::PublishUnsupported(_) => "PUBLISH_UNSUPPORTED",
        TransferError::Io(_) => "COPY_FAILED",
    }
}

/// Why a source file could not be removed after its verified copy.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceRemoveError {
    /// The source no longer matches the expected signature (or could not be
    /// revalidated), so it must not be deleted.
    Changed(String),
    /// The source file could not be removed.
    Delete(String),
    /// The source's parent directory could not be synced after removal.
    Sync(String),
}

/// What the source's content must still match at deletion time.
///
/// Signatures alone cannot prove content equality on filesystems with
/// coarse timestamp granularity (NTFS ticks can swallow rapid same-length
/// overwrites, and FAT32/exFAT record modification times in 2-second
/// steps), so the content is re-checked against one of these expectations
/// before deleting the source. This applies on every platform.
enum SourceExpectation<'a> {
    /// The source must still hash to this exact digest (move mode).
    Digest(&'a [u8; 32]),
    /// The source must still hash identically to the file at this
    /// destination path (duplicate cleanup).
    ExistingFile(&'a Path),
}

/// Re-check that `source_abs` still matches `expected`, then remove it and
/// sync its parent directory.
///
/// Used in move mode after a verified copy: the source is deleted only once
/// the destination copy is published, cached, and reported. A source whose
/// signature changed — or that cannot be revalidated — is never deleted.
///
/// The signature check is backed by a content check against `content` on
/// every platform: coarse timestamps (NTFS ticks, FAT32/exFAT 2-second
/// steps) can keep the signature identical for a changed file, so the
/// digest (or equality with an existing destination copy) is re-verified
/// before deletion.
fn verify_and_remove_source(
    source_abs: &Path,
    expected: &FileSignature,
    content: SourceExpectation<'_>,
) -> Result<(), SourceRemoveError> {
    // Re-check the signature immediately before deletion. An unreadable
    // source cannot be revalidated safely, so it is treated as changed
    // rather than deleted.
    match signature_of_regular_file(source_abs) {
        Ok(sig) if sig == *expected => {}
        Ok(_) => {
            return Err(SourceRemoveError::Changed(format!(
                "Source file changed before deletion: {}",
                source_abs.display()
            )))
        }
        Err(e) => {
            return Err(SourceRemoveError::Changed(format!(
                "Source file could not be revalidated before deletion: {}: {e}",
                source_abs.display()
            )))
        }
    }
    // A matching signature does not prove matching content on any
    // platform: coarse timestamp granularity (NTFS ticks, FAT32/exFAT
    // 2-second steps) can hide a same-length rewrite. Hash the source and
    // compare it against the expected content before deletion, on every
    // platform.
    {
        let (actual, _) = hash_file(source_abs).map_err(|e| {
            SourceRemoveError::Changed(format!(
                "Source file could not be revalidated before deletion: {}: {e}",
                source_abs.display()
            ))
        })?;
        let matches = match content {
            SourceExpectation::Digest(expected_digest) => actual == *expected_digest,
            SourceExpectation::ExistingFile(existing_abs) => {
                let (existing_digest, _) = hash_file(existing_abs).map_err(|e| {
                    SourceRemoveError::Changed(format!(
                        "Existing destination copy could not be revalidated before deletion: {}: {e}",
                        existing_abs.display()
                    ))
                })?;
                actual == existing_digest
            }
        };
        if !matches {
            return Err(SourceRemoveError::Changed(format!(
                "Source file content changed before deletion: {}",
                source_abs.display()
            )));
        }
    }
    fs::remove_file(source_abs).map_err(|e| SourceRemoveError::Delete(e.to_string()))?;
    // Flush the parent directory so the removal survives a crash. A path
    // without a parent directory needs no sync.
    if let Some(parent) = source_abs.parent() {
        sync_dir(parent).map_err(|e| SourceRemoveError::Sync(e.to_string()))?;
    }
    Ok(())
}

/// Emit the outcome of one confirmed duplicate: with source cleanup
/// disabled the item is reported as a plain duplicate; in a dry run the
/// removal is planned (`WouldRemoveDuplicate`); otherwise the duplicate
/// source is revalidated and removed while the verified destination copy
/// is kept (`DuplicateRemoved`).
///
/// When the source cannot be removed, a plain `Duplicate` item is emitted
/// first and the failure is reported as a run-level error; the destination
/// copy is never lost. Returns `true` when processing should continue.
fn emit_duplicate_outcome(
    state: &mut EngineState<'_>,
    source_relative: &Path,
    source_abs: &Path,
    source_sig: &FileSignature,
    existing: PathBuf,
    size_bytes: u64,
) -> bool {
    if !state.prepared.clean_source_duplicates {
        let rec = ItemRecord {
            source: source_relative.to_path_buf(),
            status: ItemStatus::Duplicate { existing },
            size_bytes,
        };
        return state.emit_item(&rec);
    }
    if state.prepared.dry_run {
        let rec = ItemRecord {
            source: source_relative.to_path_buf(),
            status: ItemStatus::WouldRemoveDuplicate { existing },
            size_bytes,
        };
        return state.emit_item(&rec);
    }
    // Real cleanup: remove the duplicate source only after its signature is
    // revalidated; the verified destination copy is always kept.
    #[cfg(test)]
    test_hooks::before_duplicate_revalidate(source_abs);
    let existing_abs = state.prepared.destination_root.join(&existing);
    match verify_and_remove_source(
        source_abs,
        source_sig,
        SourceExpectation::ExistingFile(&existing_abs),
    ) {
        Ok(()) => {
            let rec = ItemRecord {
                source: source_relative.to_path_buf(),
                status: ItemStatus::DuplicateRemoved { existing },
                size_bytes,
            };
            state.emit_item(&rec)
        }
        Err(e) => {
            let (code, detail) = match e {
                SourceRemoveError::Changed(m) => ("SOURCE_CHANGED_BEFORE_DELETE", m),
                SourceRemoveError::Delete(m) => ("SOURCE_DELETE_FAILED", m),
                SourceRemoveError::Sync(m) => ("SOURCE_SYNC_FAILED", m),
            };
            // The source stays: report the item as a plain duplicate first.
            let rec = ItemRecord {
                source: source_relative.to_path_buf(),
                status: ItemStatus::Duplicate {
                    existing: existing.clone(),
                },
                size_bytes,
            };
            if !state.emit_item(&rec) {
                return false;
            }
            let message = format!(
                "{detail} (existing destination copy kept at {})",
                existing.display()
            );
            if !state.emit_run_error(code, message) {
                return false;
            }
            // Processing continues; the run exits partial-error because of
            // the recorded source-removal error.
            true
        }
    }
}

/// Test-only hooks used to interpose on duplicate source cleanup and on
/// target publication during real copies. They let unit tests simulate a
/// source changing between duplicate confirmation and the deletion
/// revalidation, and an occupied target appearing or changing between the
/// copy publication attempt and the occupant digest check. The hook storage
/// is thread-local so parallel tests do not interfere, and nothing here is
/// compiled into release builds.
#[cfg(test)]
mod test_hooks {
    use std::cell::RefCell;
    use std::path::Path;

    /// Boxed path-hook closure stored in the thread-local hook cells.
    type PathHook = Box<dyn FnMut(&Path)>;

    thread_local! {
        static BEFORE_DUPLICATE_REVALIDATE: RefCell<Option<PathHook>> = RefCell::new(None);
        static BEFORE_COPY_PUBLISH: RefCell<Option<PathHook>> = RefCell::new(None);
        static AFTER_OCCUPANT_HASH: RefCell<Option<PathHook>> = RefCell::new(None);
    }

    /// Install the hook invoked immediately before a duplicate source is
    /// revalidated and removed. Replaces any previously installed hook.
    pub(crate) fn set_before_duplicate_revalidate(hook: impl FnMut(&Path) + 'static) {
        BEFORE_DUPLICATE_REVALIDATE.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(hook));
        });
    }

    /// Invoke the installed hook for `path`, if any.
    pub(crate) fn before_duplicate_revalidate(path: &Path) {
        BEFORE_DUPLICATE_REVALIDATE.with(|cell| {
            if let Some(hook) = cell.borrow_mut().as_mut() {
                hook(path);
            }
        });
    }

    /// Install the hook invoked immediately before a verified copy is
    /// published onto the reserved target path. Replaces any previously
    /// installed hook.
    pub(crate) fn set_before_copy_publish(hook: impl FnMut(&Path) + 'static) {
        BEFORE_COPY_PUBLISH.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(hook));
        });
    }

    /// Invoke the installed hook for `path`, if any.
    pub(crate) fn before_copy_publish(path: &Path) {
        BEFORE_COPY_PUBLISH.with(|cell| {
            if let Some(hook) = cell.borrow_mut().as_mut() {
                hook(path);
            }
        });
    }

    /// Install the hook invoked immediately after the occupied target's
    /// digest has been computed, before the occupant signature is
    /// revalidated. Replaces any previously installed hook.
    pub(crate) fn set_after_occupant_hash(hook: impl FnMut(&Path) + 'static) {
        AFTER_OCCUPANT_HASH.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(hook));
        });
    }

    /// Invoke the installed hook for `path`, if any.
    pub(crate) fn after_occupant_hash(path: &Path) {
        AFTER_OCCUPANT_HASH.with(|cell| {
            if let Some(hook) = cell.borrow_mut().as_mut() {
                hook(path);
            }
        });
    }

    /// Remove any installed hooks.
    pub(crate) fn clear() {
        BEFORE_DUPLICATE_REVALIDATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        BEFORE_COPY_PUBLISH.with(|cell| {
            *cell.borrow_mut() = None;
        });
        AFTER_OCCUPANT_HASH.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

/// Why source digest acquisition failed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceDigestError {
    /// The source file changed after hashing: its revalidated signature no
    /// longer matches the expected signature.
    Changed,
    /// The source file could not be hashed or revalidated.
    Read(String),
}

/// Determine the source digest for a transfer: return `preflight_digest`
/// unchanged when provided, otherwise hash `source_abs` with BLAKE3, count
/// the bytes read, and re-check the source signature so a file that changed
/// mid-run is rejected.
///
/// The `source_hash_bytes_read` diagnostic is only incremented when hashing
/// actually happens (never for a provided preflight digest).
fn source_digest_for_transfer(
    state: &mut EngineState<'_>,
    source_abs: &Path,
    source_sig: &FileSignature,
    preflight_digest: Option<[u8; 32]>,
) -> Result<[u8; 32], SourceDigestError> {
    match preflight_digest {
        Some(d) => Ok(d),
        None => match hash_file(source_abs) {
            Ok((d, bytes)) => {
                state.diagnostics.source_hash_bytes_read += bytes;
                match signature_of_regular_file(source_abs) {
                    Ok(s) if s == *source_sig => Ok(d),
                    Ok(_) => Err(SourceDigestError::Changed),
                    Err(e) => Err(SourceDigestError::Read(e.to_string())),
                }
            }
            Err(e) => Err(SourceDigestError::Read(e.to_string())),
        },
    }
}

/// Plan one item during a dry run: validate the rendered target's parents,
/// reserve a free target name, determine the source digest (hashing the file
/// when no preflight digest is available and re-checking the source
/// signature), cache the digest in the dry-run index, and emit a
/// `WouldTransfer` record.
///
/// Returns `true` when processing should continue; `false` when the item
/// failed or the report could not be written.
#[allow(clippy::too_many_arguments)]
fn plan_dry_run(
    state: &mut EngineState<'_>,
    source_relative: &Path,
    source_abs: &Path,
    source_sig: &FileSignature,
    rendered: &Path,
    date: &CaptureDate,
    preflight_digest: Option<[u8; 32]>,
    reserved_target: Option<PathBuf>,
) -> bool {
    // The target's existing parents must be real directories under the
    // destination root.
    if let Err(e) = validate_target_parent_existing(&state.prepared.destination_root, rendered) {
        let code = match e {
            TransferError::UnsafeTargetParent(_) => "UNSAFE_TARGET_PARENT",
            _ => "TARGET_PARENT_FAILED",
        };
        return emit_failed(
            state,
            source_relative,
            code,
            e.to_string(),
            source_sig.size_bytes,
        );
    }
    // Reserve a free target name under the destination root.
    let target_rel = match reserved_target {
        Some(t) => t,
        None => match state
            .reservations
            .reserve_target(&state.prepared.destination_root, rendered)
        {
            Ok(t) => t,
            Err(e) => {
                return emit_failed(
                    state,
                    source_relative,
                    "TARGET_COLLISION_FAILED",
                    e.to_string(),
                    source_sig.size_bytes,
                )
            }
        },
    };
    // Determine the source digest. When hashing ourselves, re-check the
    // source signature so a file that changed mid-plan is rejected.
    let digest = match source_digest_for_transfer(state, source_abs, source_sig, preflight_digest) {
        Ok(d) => d,
        Err(SourceDigestError::Changed) => {
            return emit_failed(
                state,
                source_relative,
                "SOURCE_CHANGED",
                format!(
                    "Source file changed during dry-run planning: {}",
                    source_abs.display()
                ),
                source_sig.size_bytes,
            )
        }
        Err(SourceDigestError::Read(message)) => {
            return emit_failed(
                state,
                source_relative,
                "SOURCE_READ_FAILED",
                message,
                source_sig.size_bytes,
            )
        }
    };
    // Cache the digest under a virtual signature so later items can detect
    // duplicates against planned targets.
    if let Err(e) = state.index.cache_digest(
        &target_rel,
        &virtual_signature(source_sig.size_bytes),
        &digest,
    ) {
        let _ = state.emit_run_error(e.code(), e.to_string());
        return false;
    }
    // Emit the planned outcome: move mode reports a planned move, copy mode
    // the existing planned transfer. Nothing is deleted during planning.
    let status = if state.prepared.mode == OperationMode::Move {
        ItemStatus::WouldMove {
            target: target_rel,
            provenance: date.provenance,
        }
    } else {
        ItemStatus::WouldTransfer {
            target: target_rel,
            provenance: date.provenance,
        }
    };
    let record = ItemRecord {
        source: source_relative.to_path_buf(),
        status,
        size_bytes: source_sig.size_bytes,
    };
    state.emit_item(&record)
}

/// Transfer one item for real: create the target's parents, reserve a free
/// target name, and copy the source through verified publication. By default
/// the copy uses the staged variant, written to a temp file first and
/// published atomically; with [`RunOptions::inplace`] set it writes directly
/// into the exclusively created final target in place, never overwriting an
/// existing target.
///
/// When publication finds the reserved target occupied, the occupant is
/// hashed and compared against the source: an equal file is recorded as a
/// `Duplicate` of the occupant, and a different file retries with the next
/// free collision suffix. The copied file's digest is cached in the index
/// under its real signature after the item is emitted.
///
/// In move mode the digest is cached and the item emitted as `Moved` before
/// the source is removed; removal failures are reported as run-level errors
/// and never lose the verified destination copy.
///
/// Returns `true` when processing should continue; `false` when the item
/// failed or the report could not be written.
#[allow(clippy::too_many_arguments)]
fn copy_real(
    state: &mut EngineState<'_>,
    source_relative: &Path,
    source_abs: &Path,
    source_sig: &FileSignature,
    rendered: &Path,
    date: &CaptureDate,
    preflight_digest: Option<[u8; 32]>,
    reserved_target: Option<PathBuf>,
) -> bool {
    // The target's parents must be real directories under the destination
    // root; create any missing ones.
    let parent_abs = match prepare_target_parent(&state.prepared.destination_root, rendered) {
        Ok(p) => p,
        Err(e) => {
            let code = if matches!(e, TransferError::UnsafeTargetParent(_)) {
                "UNSAFE_TARGET_PARENT"
            } else {
                "TARGET_PARENT_FAILED"
            };
            return emit_failed(
                state,
                source_relative,
                code,
                e.to_string(),
                source_sig.size_bytes,
            );
        }
    };
    // Reserve a free target name under the destination root.
    let mut target_rel = match reserved_target {
        Some(t) => t,
        None => match state
            .reservations
            .reserve_target(&state.prepared.destination_root, rendered)
        {
            Ok(t) => t,
            Err(e) => {
                return emit_failed(
                    state,
                    source_relative,
                    "TARGET_COLLISION_FAILED",
                    e.to_string(),
                    source_sig.size_bytes,
                )
            }
        },
    };
    loop {
        let target_abs = state.prepared.destination_root.join(&target_rel);
        #[cfg(test)]
        test_hooks::before_copy_publish(&target_abs);
        let copy_start = Instant::now();
        let result = if state.prepared.inplace {
            copy_file_verified_inplace(
                source_abs,
                &parent_abs,
                &target_abs,
                source_sig,
                preflight_digest.as_ref(),
                &mut state.diagnostics,
            )
        } else {
            copy_file_verified(
                source_abs,
                &parent_abs,
                &target_abs,
                source_sig,
                preflight_digest.as_ref(),
                &mut state.diagnostics,
            )
        };
        state.timings.transfer += copy_start.elapsed();
        match result {
            Ok(copy) => {
                if state.prepared.mode == OperationMode::Copy {
                    let record = ItemRecord {
                        source: source_relative.to_path_buf(),
                        status: ItemStatus::Transferred {
                            target: target_rel.clone(),
                            provenance: date.provenance,
                        },
                        size_bytes: copy.size_bytes,
                    };
                    let cont = state.emit_item(&record);
                    // Cache the copied file's digest under its real signature.
                    let cache = signature_of_regular_file(&target_abs)
                        .map_err(|e| IndexError::Io(e.to_string()))
                        .and_then(|sig| state.index.cache_digest(&target_rel, &sig, &copy.digest));
                    if let Err(e) = cache {
                        let _ = state.emit_run_error("INDEX_UPDATE_FAILED", e.to_string());
                        return false;
                    }
                    return cont;
                }
                // Move mode: cache the destination digest first so the index
                // reflects the published copy before the source is removed.
                // A caching failure keeps the source in place.
                let cache = signature_of_regular_file(&target_abs)
                    .map_err(|e| IndexError::Io(e.to_string()))
                    .and_then(|sig| state.index.cache_digest(&target_rel, &sig, &copy.digest));
                if let Err(e) = cache {
                    let _ = state.emit_run_error("INDEX_UPDATE_FAILED", e.to_string());
                    return false;
                }
                let record = ItemRecord {
                    source: source_relative.to_path_buf(),
                    status: ItemStatus::Moved {
                        target: target_rel.clone(),
                        provenance: date.provenance,
                    },
                    size_bytes: copy.size_bytes,
                };
                let cont = state.emit_item(&record);
                if !cont {
                    // The report could not be written: keep the source.
                    return false;
                }
                // Remove the source only after the copy was published,
                // cached, and reported; never rename, never delete
                // directories.
                if let Err(e) = verify_and_remove_source(
                    source_abs,
                    source_sig,
                    SourceExpectation::Digest(&copy.digest),
                ) {
                    let (code, detail) = match e {
                        SourceRemoveError::Changed(m) => ("SOURCE_CHANGED_BEFORE_DELETE", m),
                        SourceRemoveError::Delete(m) => ("SOURCE_DELETE_FAILED", m),
                        SourceRemoveError::Sync(m) => ("SOURCE_SYNC_FAILED", m),
                    };
                    let message = format!(
                        "{detail} (verified destination copy kept at {})",
                        target_rel.display()
                    );
                    if !state.emit_run_error(code, message) {
                        return false;
                    }
                }
                // Processing continues; the run exits partial-error because
                // of any recorded source-removal error.
                return cont;
            }
            Err(TransferError::TargetExists(_)) => {
                // The path became occupied while publishing: compare the
                // source against the occupant before choosing a new name.
                let occupied_abs = &target_abs;
                let occupied_sig = match signature_of_regular_file(occupied_abs) {
                    Ok(s) => s,
                    Err(_) => match state
                        .reservations
                        .reserve_target(&state.prepared.destination_root, rendered)
                    {
                        Ok(t) => {
                            target_rel = t;
                            continue;
                        }
                        Err(e) => {
                            return emit_failed(
                                state,
                                source_relative,
                                "TARGET_COLLISION_FAILED",
                                e.to_string(),
                                source_sig.size_bytes,
                            )
                        }
                    },
                };
                let occupied_digest = match hash_file(occupied_abs) {
                    Ok((d, bytes)) => {
                        state.diagnostics.destination_hash_bytes_read += bytes;
                        state.diagnostics.destination_digests_computed += 1;
                        d
                    }
                    Err(e) => {
                        return emit_failed(
                            state,
                            source_relative,
                            "TARGET_COLLISION_FAILED",
                            e.to_string(),
                            source_sig.size_bytes,
                        )
                    }
                };
                #[cfg(test)]
                test_hooks::after_occupant_hash(occupied_abs);
                if signature_of_regular_file(occupied_abs).ok().as_ref() != Some(&occupied_sig) {
                    return emit_failed(
                        state,
                        source_relative,
                        "CANDIDATE_CHANGED",
                        format!(
                            "Occupied target changed during check: {}",
                            occupied_abs.display()
                        ),
                        source_sig.size_bytes,
                    );
                }
                // Determine the source digest, re-checking the source
                // signature when hashing ourselves.
                let source_digest = match source_digest_for_transfer(
                    state,
                    source_abs,
                    source_sig,
                    preflight_digest,
                ) {
                    Ok(d) => d,
                    Err(SourceDigestError::Changed) => {
                        return emit_failed(
                            state,
                            source_relative,
                            "SOURCE_CHANGED",
                            format!("Source file changed: {}", source_abs.display()),
                            source_sig.size_bytes,
                        )
                    }
                    Err(SourceDigestError::Read(message)) => {
                        return emit_failed(
                            state,
                            source_relative,
                            "SOURCE_READ_FAILED",
                            message,
                            source_sig.size_bytes,
                        )
                    }
                };
                let mut is_duplicate = occupied_digest == source_digest;
                if is_duplicate && state.prepared.verify_duplicates {
                    match compare_files(source_abs, occupied_abs) {
                        Ok(cmp) => {
                            state.diagnostics.strict_compare_bytes_read +=
                                cmp.destination_bytes_read;
                            is_duplicate = cmp.equal;
                        }
                        Err(e) => {
                            return emit_failed(
                                state,
                                source_relative,
                                "COPY_FAILED",
                                e.to_string(),
                                source_sig.size_bytes,
                            )
                        }
                    }
                }
                // Revalidate both files before accepting the outcome.
                if signature_of_regular_file(source_abs).ok().as_ref() != Some(source_sig) {
                    return emit_failed(
                        state,
                        source_relative,
                        "SOURCE_CHANGED",
                        format!("Source file changed: {}", source_abs.display()),
                        source_sig.size_bytes,
                    );
                }
                if signature_of_regular_file(occupied_abs).ok().as_ref() != Some(&occupied_sig) {
                    return emit_failed(
                        state,
                        source_relative,
                        "CANDIDATE_CHANGED",
                        format!(
                            "Occupied target changed during check: {}",
                            occupied_abs.display()
                        ),
                        source_sig.size_bytes,
                    );
                }
                if is_duplicate {
                    return emit_duplicate_outcome(
                        state,
                        source_relative,
                        source_abs,
                        source_sig,
                        target_rel.clone(),
                        source_sig.size_bytes,
                    );
                }
                // Not a duplicate: retry with the next free suffix.
                match state
                    .reservations
                    .reserve_target(&state.prepared.destination_root, rendered)
                {
                    Ok(t) => {
                        target_rel = t;
                        continue;
                    }
                    Err(e) => {
                        return emit_failed(
                            state,
                            source_relative,
                            "TARGET_COLLISION_FAILED",
                            e.to_string(),
                            source_sig.size_bytes,
                        )
                    }
                }
            }
            Err(e) => {
                return emit_failed(
                    state,
                    source_relative,
                    transfer_error_code(&e),
                    e.to_string(),
                    source_sig.size_bytes,
                );
            }
        }
    }
}

/// Process one media item end-to-end: sign the source, run duplicate
/// detection, extract and validate metadata, select the capture date, render
/// the target path, revalidate the source, then plan (dry run) or copy
/// (real run) the item.
///
/// Returns `true` when processing should continue; `false` when the item
/// failed or the report could not be written.
fn process_media(
    state: &mut EngineState<'_>,
    provider: &dyn MetadataProvider,
    source_relative: &Path,
    _kind: MediaKind,
) -> bool {
    // Resolve the source path and capture its initial signature.
    let source_abs = state.prepared.source_root.join(source_relative);
    let source_sig = match signature_of_regular_file(&source_abs) {
        Ok(s) => s,
        Err(e) => {
            return emit_failed(
                state,
                source_relative,
                "SOURCE_READ_FAILED",
                e.to_string(),
                0,
            )
        }
    };
    let size = source_sig.size_bytes;

    // Check the source against the destination index; a duplicate short
    // circuits the item, and index failures abort the run.
    let dup_start = Instant::now();
    let dup = check_duplicate(
        &state.prepared.destination_root,
        &source_abs,
        &source_sig,
        &mut state.index,
        state.prepared.verify_duplicates,
        &mut state.diagnostics,
    );
    state.timings.duplicate_detection += dup_start.elapsed();
    let preflight_digest = match dup {
        Ok(DuplicateOutcome::Duplicate { existing }) => {
            return emit_duplicate_outcome(
                state,
                source_relative,
                &source_abs,
                &source_sig,
                existing,
                size,
            );
        }
        Ok(DuplicateOutcome::Unique { preflight_digest }) => preflight_digest,
        Err(DuplicateError::Index(e)) => {
            let _ = state.emit_run_error(e.code(), e.to_string());
            return false;
        }
        Err(e) => {
            let code = match &e {
                DuplicateError::SourceChanged(_) => "SOURCE_CHANGED",
                DuplicateError::CandidateChanged(_) => "CANDIDATE_CHANGED",
                DuplicateError::Io(_) => "DUPLICATE_CHECK_FAILED",
                DuplicateError::Index(_) => "INDEX_ERROR",
            };
            return emit_failed(state, source_relative, code, e.to_string(), size);
        }
    };

    // Extract raw metadata, resolve the actual media format/extension, and
    // select the capture date under the configured missing-date policy.
    let meta_start = Instant::now();
    let raw = match state.read_raw_cached(provider, source_relative, &source_abs, &source_sig) {
        Ok(r) => r,
        Err(e) => {
            state.timings.metadata_extraction += meta_start.elapsed();
            return emit_failed(
                state,
                source_relative,
                "METADATA_FAILED",
                e.to_string(),
                size,
            );
        }
    };
    let (resolved_kind, ext) =
        match crate::metadata::resolve_media_format(&source_abs, &raw, state.prepared.reclassify) {
            Ok(FormatResolution::Media { kind, extension }) => (kind, extension),
            Ok(FormatResolution::Unsupported) => {
                state.timings.metadata_extraction += meta_start.elapsed();
                return state.emit_item(&ItemRecord {
                    source: source_relative.to_path_buf(),
                    status: ItemStatus::Unsupported,
                    size_bytes: 0,
                });
            }
            Err(e) => {
                state.timings.metadata_extraction += meta_start.elapsed();
                return emit_failed(state, source_relative, "INVALID_MEDIA", e.to_string(), size);
            }
        };
    let date = select_capture_date(
        resolved_kind,
        &raw,
        state.prepared.missing_date,
        source_sig.modified_system_time(),
    );
    state.timings.metadata_extraction += meta_start.elapsed();
    let Some(date) = date else {
        return state.emit_item(&ItemRecord {
            source: source_relative.to_path_buf(),
            status: ItemStatus::MissingDate,
            size_bytes: size,
        });
    };

    // Render the target path from the capture date and extension.
    let rendered = match state.prepared.template.render(&date, &ext) {
        Ok(p) => p,
        Err(e) => {
            let code = match e {
                TemplateError::TargetPathTooLong => "TARGET_PATH_TOO_LONG",
                TemplateError::ReservedPath => "RESERVED_TARGET",
                _ => "TEMPLATE_RENDER_FAILED",
            };
            return emit_failed(state, source_relative, code, e.to_string(), size);
        }
    };

    // Revalidate the source signature after metadata extraction so a file
    // that changed mid-processing is rejected before any target work.
    match signature_of_regular_file(&source_abs) {
        Ok(s) if s == source_sig => {}
        Ok(_) => {
            return emit_failed(
                state,
                source_relative,
                "SOURCE_CHANGED",
                format!(
                    "Source file changed after metadata extraction: {}",
                    source_abs.display()
                ),
                size,
            )
        }
        Err(e) => {
            return emit_failed(
                state,
                source_relative,
                "SOURCE_READ_FAILED",
                e.to_string(),
                size,
            )
        }
    }

    // Plan or copy the item.
    if state.prepared.dry_run {
        plan_dry_run(
            state,
            source_relative,
            &source_abs,
            &source_sig,
            &rendered,
            &date,
            preflight_digest,
            None,
        )
    } else {
        copy_real(
            state,
            source_relative,
            &source_abs,
            &source_sig,
            &rendered,
            &date,
            preflight_digest,
            None,
        )
    }
}

/// Phase one of the two-phase photo plan: for every photo entry in
/// `source_inventory` (in source order), sign the source, run duplicate
/// detection, extract and validate metadata, select the capture date, and
/// render the target path. Each entry becomes either a resolved item outcome
/// or a [`PhotoPlan::Pending`] photo awaiting burst-group resolution.
///
/// An index error during duplicate detection emits the run-level error and
/// aborts the plan with `Err(())`. A cancellation request stops planning
/// early; the entries planned so far are returned.
fn plan_photo_entries(
    state: &mut EngineState<'_>,
    provider: &dyn MetadataProvider,
    source_inventory: &crate::scan::SourceInventory,
) -> Result<Vec<(PathBuf, PhotoPlan)>, ()> {
    let mut plans: Vec<(PathBuf, PhotoPlan)> = Vec::new();
    let photo_entries: Vec<&crate::scan::SourceEntry> = source_inventory
        .entries
        .iter()
        .filter(|entry| matches!(entry.kind, SourceEntryKind::Media(MediaKind::Photo)))
        .collect();
    let total = photo_entries.len();
    if !state.emit_planning_progress(0, total) {
        return Err(());
    }
    let mut last_progress = Instant::now();
    for (idx, entry) in photo_entries.iter().enumerate() {
        if state.is_cancelled() {
            break;
        }
        // Report progress every 25 entries or at most every 100ms.
        if idx > 0
            && (idx % 25 == 0 || last_progress.elapsed() >= std::time::Duration::from_millis(100))
        {
            if !state.emit_planning_progress(idx, total) {
                return Err(());
            }
            last_progress = Instant::now();
        }
        let relative_path = &entry.relative_path;

        // Resolve the source path and capture its initial signature.
        let source_abs = state.prepared.source_root.join(relative_path);
        let source_sig = match signature_of_regular_file(&source_abs) {
            Ok(s) => s,
            Err(e) => {
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(failed_record(
                        relative_path,
                        "SOURCE_READ_FAILED",
                        e.to_string(),
                        0,
                    )),
                ));
                continue;
            }
        };
        let size = source_sig.size_bytes;

        // Check the source against the destination index; a duplicate short
        // circuits the entry, and index failures abort the plan.
        let dup_start = Instant::now();
        let dup = check_duplicate(
            &state.prepared.destination_root,
            &source_abs,
            &source_sig,
            &mut state.index,
            state.prepared.verify_duplicates,
            &mut state.diagnostics,
        );
        state.timings.duplicate_detection += dup_start.elapsed();
        let preflight_digest = match dup {
            Ok(DuplicateOutcome::Duplicate { existing }) => {
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(ItemRecord {
                        source: relative_path.clone(),
                        status: ItemStatus::Duplicate { existing },
                        size_bytes: size,
                    }),
                ));
                continue;
            }
            Ok(DuplicateOutcome::Unique { preflight_digest }) => preflight_digest,
            Err(DuplicateError::Index(e)) => {
                let _ = state.emit_run_error(e.code(), e.to_string());
                return Err(());
            }
            Err(e) => {
                let code = match &e {
                    DuplicateError::SourceChanged(_) => "SOURCE_CHANGED",
                    DuplicateError::CandidateChanged(_) => "CANDIDATE_CHANGED",
                    DuplicateError::Io(_) => "DUPLICATE_CHECK_FAILED",
                    // Unreachable: the Index variant is handled above.
                    DuplicateError::Index(_) => "INDEX_ERROR",
                };
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(failed_record(relative_path, code, e.to_string(), size)),
                ));
                continue;
            }
        };

        // Extract raw metadata, resolve the actual media format/extension,
        // and select the capture date under the configured missing-date policy.
        let meta_start = Instant::now();
        let raw = match state.read_raw_cached(provider, relative_path, &source_abs, &source_sig) {
            Ok(r) => r,
            Err(e) => {
                state.timings.metadata_extraction += meta_start.elapsed();
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(failed_record(
                        relative_path,
                        "METADATA_FAILED",
                        e.to_string(),
                        size,
                    )),
                ));
                continue;
            }
        };
        let (resolved_kind, ext) = match crate::metadata::resolve_media_format(
            &source_abs,
            &raw,
            state.prepared.reclassify,
        ) {
            Ok(FormatResolution::Media { kind, extension }) => (kind, extension),
            Ok(FormatResolution::Unsupported) => {
                state.timings.metadata_extraction += meta_start.elapsed();
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(ItemRecord {
                        source: relative_path.clone(),
                        status: ItemStatus::Unsupported,
                        size_bytes: 0,
                    }),
                ));
                continue;
            }
            Err(e) => {
                state.timings.metadata_extraction += meta_start.elapsed();
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(failed_record(
                        relative_path,
                        "INVALID_MEDIA",
                        e.to_string(),
                        size,
                    )),
                ));
                continue;
            }
        };
        let date = select_capture_date(
            resolved_kind,
            &raw,
            state.prepared.missing_date,
            source_sig.modified_system_time(),
        );
        state.timings.metadata_extraction += meta_start.elapsed();
        let Some(date) = date else {
            plans.push((
                relative_path.clone(),
                PhotoPlan::Item(ItemRecord {
                    source: relative_path.clone(),
                    status: ItemStatus::MissingDate,
                    size_bytes: size,
                }),
            ));
            continue;
        };

        // Render the target path from the capture date and extension.
        let rendered = match state.prepared.template.render(&date, &ext) {
            Ok(p) => p,
            Err(e) => {
                let code = match e {
                    TemplateError::TargetPathTooLong => "TARGET_PATH_TOO_LONG",
                    TemplateError::ReservedPath => "RESERVED_TARGET",
                    _ => "TEMPLATE_RENDER_FAILED",
                };
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(failed_record(relative_path, code, e.to_string(), size)),
                ));
                continue;
            }
        };

        // Revalidate the source signature after metadata extraction so a file
        // that changed mid-processing is rejected before staging.
        match signature_of_regular_file(&source_abs) {
            Ok(s) if s == source_sig => {}
            Ok(_) => {
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(failed_record(
                        relative_path,
                        "SOURCE_CHANGED",
                        format!(
                            "Source file changed after metadata extraction: {}",
                            source_abs.display()
                        ),
                        size,
                    )),
                ));
                continue;
            }
            Err(e) => {
                plans.push((
                    relative_path.clone(),
                    PhotoPlan::Item(failed_record(
                        relative_path,
                        "SOURCE_READ_FAILED",
                        e.to_string(),
                        size,
                    )),
                ));
                continue;
            }
        }

        // Stage the photo for phase two, pending burst-group resolution.
        let explicit_burst_id = raw
            .explicit_burst_id()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let camera = camera_identity_key(&raw);
        let timestamp = crate::burst::effective_timestamp(&date, &raw);
        let reliable_capture = !matches!(
            date.provenance,
            crate::metadata::DateProvenance::MtimeUtc | crate::metadata::DateProvenance::MtimeLocal
        );
        let photo = PlannedPhoto {
            source_relative: relative_path.clone(),
            source_abs,
            source_sig,
            preflight_digest,
            rendered,
            date,
            raw,
            explicit_burst_id,
            camera,
            timestamp,
            reliable_capture,
            features: None,
            reserved_target: None,
            relation: None,
            anchor_hash: None,
        };
        if resolved_kind == MediaKind::Photo {
            plans.push((
                relative_path.clone(),
                PhotoPlan::Pending {
                    photo,
                    role: PhotoRole::Keep,
                },
            ));
        } else {
            plans.push((relative_path.clone(), PhotoPlan::Direct(photo)));
        }
    }
    // Report the completed count, unless cancellation stopped planning early.
    if !state.is_cancelled() && !state.emit_planning_progress(total, total) {
        return Err(());
    }
    Ok(plans)
}

/// Phase two of the two-phase photo plan: resolve pending photos against
/// existing destination anchors, then group the remainder into burst groups
/// and mark every group's members.
///
/// Destination anchors take precedence over new grouping; `anchors` is
/// ordered by relative path. A pending photo with an explicit burst id whose
/// (burst id, camera identity) matches an explicit anchor is marked
/// [`PhotoRole::Burst`] against that anchor's target. A pending photo
/// matching a non-explicit anchor (same relation, camera, within the burst
/// window, and hash within the burst threshold) is marked
/// [`PhotoRole::Burst`] or [`PhotoRole::Similar`] against the anchor's
/// target. Handled photos never join new grouping.
///
/// The remaining photos with an explicit burst id group by (burst id, camera
/// identity) into [`RelationKind::Burst`] groups of two or more; every
/// pending photo with an explicit burst id is excluded from inferred
/// grouping, even when its explicit group is a singleton. The remaining
/// photos are grouped by camera identity in two passes: reliable-capture
/// photos into [`RelationKind::Burst`] groups, then mtime-timestamped photos
/// into [`RelationKind::Similar`] groups. Within a camera bucket, frames are
/// ordered by timestamp and a frame joins the first cluster whose anchor is
/// within the burst window and whose anchor hash is within the burst
/// threshold; anchors never change, so membership is anti-transitive.
///
/// In each new group, the kept frame is chosen by [`select_best_member`]:
/// best-shot analysis enabled, the basic technical engine ranks the members
/// and emits a [`BestShotRecord`] for the group; [`BestShotMode::Off`] keeps
/// the legacy highest-quality-score selection (ties broken by the earliest
/// plan index). The kept frame has its relation recorded; every other member
/// is marked [`PhotoRole::Skipped`] pointing at the kept index.
fn group_photo_plans(
    state: &mut EngineState<'_>,
    provider: &dyn MetadataProvider,
    plans: &mut [(PathBuf, PhotoPlan)],
    anchors: &[DestinationAnchor],
) {
    use std::collections::{HashMap, HashSet};

    // Camera identity key for grouping: trimmed make, model, serial.
    type CameraKey = (Option<String>, Option<String>, Option<String>);

    // Pending photos are the only grouping candidates.
    let pending: Vec<usize> = (0..plans.len())
        .filter(|i| matches!(plans[*i].1, PhotoPlan::Pending { .. }))
        .collect();

    // Indices resolved against an existing destination anchor; they never
    // join new grouping.
    let mut handled: HashSet<usize> = HashSet::new();

    // Explicit anchors: the first anchor in slice order (relative-path
    // order) wins for each (burst id, camera identity) pair.
    let mut explicit_anchors: HashMap<(String, CameraKey), PathBuf> = HashMap::new();
    for anchor in anchors {
        if let Some(id) = anchor
            .explicit_burst_id
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            explicit_anchors
                .entry((id.to_string(), anchor.camera.clone()))
                .or_insert_with(|| anchor.relative_path.clone());
        }
    }

    // Explicit groups: pending photos sharing an explicit burst id and
    // camera identity. Every explicitly grouped photo is recorded as an
    // explicit member (excluding it from inferred grouping), even when its
    // group is a singleton. Photos matching an existing explicit anchor are
    // resolved against the anchor's target instead of joining new grouping.
    let mut explicit_groups: HashMap<(String, CameraKey), Vec<usize>> = HashMap::new();
    let mut explicit_member: HashSet<usize> = HashSet::new();
    for &idx in &pending {
        let (id, camera) = match &plans[idx].1 {
            PhotoPlan::Pending { photo, .. } => match photo.explicit_burst_id.as_ref() {
                Some(id) => (id.clone(), photo.camera.clone()),
                None => continue,
            },
            _ => continue,
        };
        explicit_member.insert(idx);
        let key = (id, camera);
        match explicit_anchors.get(&key) {
            Some(path) => {
                handled.insert(idx);
                if let PhotoPlan::Pending { role, .. } = &mut plans[idx].1 {
                    *role = PhotoRole::Burst {
                        kept_target: path.clone(),
                    };
                }
            }
            None => {
                explicit_groups.entry(key).or_default().push(idx);
            }
        }
    }
    let mut groups_to_mark: Vec<(Vec<usize>, RelationKind, Option<u64>)> = Vec::new();
    for members in explicit_groups.values() {
        if members.len() >= 2 {
            groups_to_mark.push((members.clone(), RelationKind::Burst, None));
        }
    }

    // Inferred grouping, twice: reliable-capture photos form Burst groups,
    // then mtime-timestamped photos form Similar groups.
    let window = state.prepared.burst_window_seconds;
    let threshold = state.prepared.burst_threshold;
    for (reliable, relation) in [(true, RelationKind::Burst), (false, RelationKind::Similar)] {
        let mut camera_buckets: HashMap<CameraKey, Vec<usize>> = HashMap::new();
        for &idx in &pending {
            if explicit_member.contains(&idx) || handled.contains(&idx) {
                continue;
            }
            let (camera, timestamp) = match &plans[idx].1 {
                PhotoPlan::Pending { photo, .. } if photo.reliable_capture == reliable => {
                    (photo.camera.clone(), photo.timestamp)
                }
                _ => continue,
            };
            // Existing destination anchors take precedence over new
            // clustering: when the photo's time and camera match a
            // non-explicit anchor in this relation, its hash decides
            // whether it resolves against the anchor's target.
            let anchor_prefiltered = anchors.iter().any(|a| {
                a.relation == relation
                    && a.explicit_burst_id.is_none()
                    && a.camera == camera
                    && within_window(a.timestamp, timestamp, window)
            });
            let matched = if anchor_prefiltered {
                ensure_photo_features(state, provider, plans, idx);
                let photo_hash = match &plans[idx].1 {
                    PhotoPlan::Pending { photo, .. } => photo.features.as_ref().map(|f| f.hash),
                    _ => None,
                };
                photo_hash.and_then(|h| {
                    anchors.iter().find(|a| {
                        a.relation == relation
                            && a.explicit_burst_id.is_none()
                            && a.camera == camera
                            && within_window(a.timestamp, timestamp, window)
                            && a.hash.is_some_and(|ah| {
                                crate::burst::hamming_distance(ah, h) <= threshold
                            })
                    })
                })
            } else {
                None
            };
            if let Some(anchor) = matched {
                let role = match relation {
                    RelationKind::Burst => PhotoRole::Burst {
                        kept_target: anchor.relative_path.clone(),
                    },
                    RelationKind::Similar => PhotoRole::Similar {
                        kept_target: anchor.relative_path.clone(),
                    },
                };
                if let PhotoPlan::Pending { role: r, .. } = &mut plans[idx].1 {
                    *r = role;
                }
                handled.insert(idx);
                continue;
            }
            camera_buckets.entry(camera).or_default().push(idx);
        }
        for bucket in camera_buckets.values() {
            if bucket.len() < 2 {
                continue;
            }
            // Order the bucket by (timestamp, plan index).
            let mut ordered: Vec<usize> = bucket.clone();
            ordered.sort_by(|&a, &b| match (&plans[a].1, &plans[b].1) {
                (PhotoPlan::Pending { photo: pa, .. }, PhotoPlan::Pending { photo: pb, .. }) => {
                    (pa.timestamp, a).cmp(&(pb.timestamp, b))
                }
                _ => std::cmp::Ordering::Equal,
            });

            // Mark frames that have a temporally adjacent neighbor.
            let mut ts: Vec<chrono::NaiveDateTime> = Vec::with_capacity(ordered.len());
            for &idx in &ordered {
                if let PhotoPlan::Pending { photo, .. } = &plans[idx].1 {
                    ts.push(photo.timestamp);
                }
            }
            let mut has_neighbor = vec![false; ts.len()];
            for k in 1..ts.len() {
                if within_window(ts[k], ts[k - 1], window) {
                    has_neighbor[k] = true;
                    has_neighbor[k - 1] = true;
                }
            }

            // Cluster adjacent frames by similarity to a fixed anchor.
            let mut clusters: Vec<(usize, Vec<usize>)> = Vec::new();
            for (pos, &idx) in ordered.iter().enumerate() {
                if !has_neighbor[pos] {
                    continue;
                }
                ensure_photo_features(state, provider, plans, idx);
                let (hash, candidate_ts) = match &plans[idx].1 {
                    PhotoPlan::Pending { photo, .. } => match &photo.features {
                        Some(f) => (f.hash, photo.timestamp),
                        None => continue,
                    },
                    _ => continue,
                };
                let mut anchor_cluster: Option<usize> = None;
                for (ci, &(anchor, _)) in clusters.iter().enumerate() {
                    let (a_hash, a_ts) = match &plans[anchor].1 {
                        PhotoPlan::Pending { photo, .. } => match &photo.features {
                            Some(f) => (f.hash, photo.timestamp),
                            None => continue,
                        },
                        _ => continue,
                    };
                    if within_window(a_ts, candidate_ts, window)
                        && crate::burst::hamming_distance(a_hash, hash)
                            <= state.prepared.burst_threshold
                    {
                        anchor_cluster = Some(ci);
                        break;
                    }
                }
                match anchor_cluster {
                    Some(ci) => clusters[ci].1.push(idx),
                    None => clusters.push((idx, vec![idx])),
                }
            }
            for (anchor_idx, members) in clusters {
                if members.len() >= 2 {
                    // Record the original inferred cluster anchor's hash so
                    // future runs can re-anchor against it.
                    let anchor_hash = match &plans[anchor_idx].1 {
                        PhotoPlan::Pending { photo, .. } => photo.features.as_ref().map(|f| f.hash),
                        _ => None,
                    };
                    groups_to_mark.push((members, relation, anchor_hash));
                }
            }
        }
    }

    // Mark each group: the best member keeps the frame, every other member
    // is skipped in favor of the kept index.
    for (members, relation, anchor_hash) in groups_to_mark {
        for &idx in &members {
            ensure_photo_features(state, provider, plans, idx);
        }
        let best = select_best_member(state, provider, plans, &members);
        for &idx in &members {
            if let PhotoPlan::Pending { photo, role } = &mut plans[idx].1 {
                if idx == best {
                    photo.relation = Some(relation);
                    photo.anchor_hash = anchor_hash;
                } else {
                    *role = PhotoRole::Skipped {
                        relation,
                        kept_index: best,
                    };
                }
            }
        }
    }
}

/// Choose the kept frame of one burst group and return its plan index.
///
/// [`BestShotMode::Off`] keeps the legacy selection: the member with the
/// highest [`photo_score`], ties broken by the lowest plan index, with no
/// best-shot record emitted. Basic and Smart modes rank the members by
/// technical score — decoding each frame when possible and falling back to
/// its stored quality metrics — choose the highest-scoring member with ties
/// broken by the earlier member in `members` order, and emit the ranked
/// selection as a [`BestShotRecord`]. Smart additionally scores each decoded
/// frame with the bundled face analysis, falling back to the basic technical
/// score when the models are unavailable; on smart success the frame carries
/// compact per-face log lines in its [`BestShotFrameRecord::face_details`].
// The `scored` tuple carries (pos, idx, score, confidence, reasons,
// face_details) for one member; a struct would add no clarity over the
// positional tuple used throughout this selection loop.
#[allow(clippy::type_complexity)]
fn select_best_member(
    state: &mut EngineState<'_>,
    provider: &dyn MetadataProvider,
    plans: &mut [(PathBuf, PhotoPlan)],
    members: &[usize],
) -> usize {
    if state.prepared.best_shot_mode == BestShotMode::Off {
        let mut best = members[0];
        let mut best_score = photo_score(&plans[best].1);
        for &idx in members {
            let score = photo_score(&plans[idx].1);
            if score > best_score || (score == best_score && idx < best) {
                best = idx;
                best_score = score;
            }
        }
        return best;
    }

    // Basic and Smart modes: clone each member's analysis inputs first so
    // `plans` is never borrowed across the analysis.
    let mode = state.prepared.best_shot_mode;
    let profile = state.prepared.best_shot_profile;
    // (member position, plan index, score, confidence, reasons, face_details)
    let mut scored: Vec<(usize, usize, f64, f64, Vec<String>, Vec<String>)> =
        Vec::with_capacity(members.len());
    for (pos, &idx) in members.iter().enumerate() {
        let (source_abs, raw, features) = match &plans[idx].1 {
            PhotoPlan::Pending { photo, .. } => (
                photo.source_abs.clone(),
                photo.raw.clone(),
                photo.features.clone(),
            ),
            _ => continue,
        };
        let start = Instant::now();
        let img = provider.best_shot_image(&source_abs, &raw).unwrap_or(None);
        state.timings.metadata_extraction += start.elapsed();
        let (score, confidence, reasons, face_details) = if let Some(img) = img {
            let bs = analyze_basic_image(&img, profile);
            if mode == BestShotMode::Smart {
                match analyze_smart_image(&img, profile, &bs) {
                    Ok(sa) => (
                        sa.score,
                        sa.confidence,
                        sa.reasons,
                        sa.face_details
                            .iter()
                            .enumerate()
                            .map(|(i, d)| format!("face {}: {}", i + 1, d.format_log()))
                            .collect::<Vec<_>>(),
                    ),
                    Err(e) => (
                        bs.score,
                        (bs.confidence * 0.5).clamp(0.0, 1.0),
                        bs.reasons
                            .into_iter()
                            .chain(std::iter::once(format!(
                                "smart analysis unavailable; technical fallback: {e}"
                            )))
                            .collect(),
                        Vec::new(),
                    ),
                }
            } else {
                (bs.score, bs.confidence, bs.reasons, Vec::new())
            }
        } else if let Some(f) = features {
            let bs = basic_from_quality(&f.quality, profile);
            if mode == BestShotMode::Smart {
                let mut reasons = bs.reasons;
                reasons.push("smart model requires decoded image; technical fallback".to_string());
                (
                    bs.score,
                    (bs.confidence * 0.5).clamp(0.0, 1.0),
                    reasons,
                    Vec::new(),
                )
            } else {
                (bs.score, bs.confidence, bs.reasons, Vec::new())
            }
        } else if mode == BestShotMode::Smart {
            (
                0.0,
                0.0,
                vec!["no analysis data; smart analysis unavailable".to_string()],
                Vec::new(),
            )
        } else {
            (0.0, 0.0, vec!["no analysis data".to_string()], Vec::new())
        };
        scored.push((pos, idx, score, confidence, reasons, face_details));
    }

    // Highest score wins; ties keep the earlier member in `members` order.
    let mut best_pos = 0;
    for (pos, entry) in scored.iter().enumerate() {
        if entry.2.total_cmp(&scored[best_pos].2) == std::cmp::Ordering::Greater {
            best_pos = pos;
        }
    }
    let best = scored[best_pos].1;

    // Rank the frames by score descending, ties by original member order.
    scored.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));

    // Emit the group's selection record: every member ranked, with the
    // selected frame's reasons noting its top-ranked position.
    if let Some(target) = match &plans[best].1 {
        PhotoPlan::Pending { photo, .. } => Some(photo.rendered.clone()),
        _ => None,
    } {
        let ranked: Vec<BestShotFrameRecord> = scored
            .into_iter()
            .map(|(_, idx, score, confidence, mut reasons, face_details)| {
                if idx == best {
                    reasons.push(format!("top-ranked of {} frame(s) in group", members.len()));
                }
                BestShotFrameRecord {
                    source: plans[idx].0.clone(),
                    score,
                    confidence,
                    reasons,
                    face_details,
                }
            })
            .collect();
        let record = BestShotRecord {
            mode: mode.as_str().to_string(),
            profile: profile.as_str().to_string(),
            model_version: if mode == BestShotMode::Smart {
                SMART_MODEL_VERSION.to_string()
            } else {
                BASIC_MODEL_VERSION.to_string()
            },
            selected_source: plans[best].0.clone(),
            target,
            ranked,
        };
        let _ = state.emit_best_shot(&record);
    }

    best
}

/// Finalize the two-phase photo plan after burst-group resolution.
///
/// First pass (in plan order): every pending photo with role
/// [`PhotoRole::Keep`] that is a group representative (its relation is set,
/// because skipped frames resolve against its reserved target) reserves a
/// free target; a reservation failure replaces the plan with a failed item
/// record. A kept photo without a relation keeps no reservation here; its
/// target is reserved at execution time instead. Second pass: every pending
/// photo with role [`PhotoRole::Skipped`] copies its kept frame's reserved
/// target into a [`PhotoRole::Burst`] or [`PhotoRole::Similar`] role; when
/// the kept plan is no longer pending or has no reserved target, the plan
/// becomes a failed item record.
// The `&mut Vec` receiver is the planned interface for the caller; the body
// only needs slice operations, so callers can also pass `&mut vec` directly.
#[allow(clippy::ptr_arg)]
fn finalize_photo_plans(state: &mut EngineState<'_>, plans: &mut Vec<(PathBuf, PhotoPlan)>) {
    // First pass: reserve a target for every kept pending photo that is a
    // group representative (skipped frames resolve against its reserved
    // target), in order. A kept photo without a relation keeps no
    // reservation here; its target is reserved at execution time.
    for (rel, plan) in plans.iter_mut() {
        match plan {
            PhotoPlan::Pending {
                photo,
                role: PhotoRole::Keep,
            } if photo.relation.is_some() => {
                match state
                    .reservations
                    .reserve_target(&state.prepared.destination_root, &photo.rendered)
                {
                    Ok(t) => photo.reserved_target = Some(t),
                    Err(e) => {
                        let size = photo.source_sig.size_bytes;
                        *plan = PhotoPlan::Item(failed_record(
                            rel,
                            "TARGET_COLLISION_FAILED",
                            e.to_string(),
                            size,
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    // Second pass: resolve skipped frames from their kept frame's reserved
    // target. The needed values are copied out first so `plans` can be
    // mutated below without overlapping borrows.
    for i in 0..plans.len() {
        let skipped = match &plans[i].1 {
            PhotoPlan::Pending {
                photo,
                role:
                    PhotoRole::Skipped {
                        relation,
                        kept_index,
                    },
            } => Some((
                *relation,
                photo.source_sig.size_bytes,
                match &plans[*kept_index].1 {
                    PhotoPlan::Pending {
                        photo: kept_photo, ..
                    } => kept_photo.reserved_target.clone(),
                    _ => None,
                },
            )),
            _ => None,
        };
        let Some((relation, size, kept_target)) = skipped else {
            continue;
        };
        match kept_target {
            Some(t) => {
                let role = match relation {
                    RelationKind::Burst => PhotoRole::Burst { kept_target: t },
                    RelationKind::Similar => PhotoRole::Similar { kept_target: t },
                };
                if let PhotoPlan::Pending { role: r, .. } = &mut plans[i].1 {
                    *r = role;
                }
            }
            None => {
                let rel = plans[i].0.clone();
                plans[i].1 = PhotoPlan::Item(failed_record(
                    &rel,
                    "TARGET_COLLISION_FAILED",
                    "Kept burst frame has no reserved target".to_string(),
                    size,
                ));
            }
        }
    }
}

/// Execute one entry of the photo plan: resolved item outcomes are emitted
/// as-is, while a pending photo rechecks duplicates against the current
/// destination, applies its resolved burst role, plans (dry run) or copies
/// (real run) the item, and persists the photo's visual and burst features
/// against the target just materialized.
///
/// Returns `true` when processing should continue; `false` when the item
/// failed or the report could not be written.
fn execute_photo_plan(
    state: &mut EngineState<'_>,
    provider: &dyn MetadataProvider,
    plan: PhotoPlan,
) -> bool {
    // Metadata extraction already happened in phase one; the provider is not
    // needed to execute a planned entry.
    let _ = &provider;
    match plan {
        PhotoPlan::Item(record) => {
            // With source cleanup enabled, a duplicate found during planning
            // is revalidated at execution: the destination duplicate may be
            // gone and the source may have changed since planning.
            if state.prepared.clean_source_duplicates
                && matches!(record.status, ItemStatus::Duplicate { .. })
            {
                let source_relative = record.source.clone();
                let size_bytes = record.size_bytes;
                let source_abs = state.prepared.source_root.join(&source_relative);
                let source_sig = match signature_of_regular_file(&source_abs) {
                    Ok(s) => s,
                    // The source cannot be revalidated: emit the planned
                    // duplicate record without deleting anything.
                    Err(_) => return state.emit_item(&record),
                };
                let dup_start = Instant::now();
                let dup = check_duplicate(
                    &state.prepared.destination_root,
                    &source_abs,
                    &source_sig,
                    &mut state.index,
                    state.prepared.verify_duplicates,
                    &mut state.diagnostics,
                );
                state.timings.duplicate_detection += dup_start.elapsed();
                match dup {
                    Ok(DuplicateOutcome::Duplicate { existing }) => emit_duplicate_outcome(
                        state,
                        &source_relative,
                        &source_abs,
                        &source_sig,
                        existing,
                        size_bytes,
                    ),
                    Ok(DuplicateOutcome::Unique { .. }) => emit_failed(
                        state,
                        &source_relative,
                        "CANDIDATE_CHANGED",
                        "Duplicate no longer confirmed at execution; source kept".to_string(),
                        size_bytes,
                    ),
                    Err(DuplicateError::Index(e)) => {
                        let _ = state.emit_run_error(e.code(), e.to_string());
                        false
                    }
                    Err(e) => {
                        let code = match &e {
                            DuplicateError::SourceChanged(_) => "SOURCE_CHANGED",
                            DuplicateError::CandidateChanged(_) => "CANDIDATE_CHANGED",
                            DuplicateError::Io(_) => "DUPLICATE_CHECK_FAILED",
                            // Unreachable: the Index variant is handled above.
                            DuplicateError::Index(_) => "INDEX_ERROR",
                        };
                        emit_failed(state, &source_relative, code, e.to_string(), size_bytes)
                    }
                }
            } else {
                state.emit_item(&record)
            }
        }
        PhotoPlan::Direct(photo) => {
            // Non-photo item planned during the photo pass (a video detected
            // in a photo-extension file): recheck duplicates and copy/plan it
            // without burst grouping or photo feature persistence.
            let dup_start = Instant::now();
            let dup = check_duplicate(
                &state.prepared.destination_root,
                &photo.source_abs,
                &photo.source_sig,
                &mut state.index,
                state.prepared.verify_duplicates,
                &mut state.diagnostics,
            );
            state.timings.duplicate_detection += dup_start.elapsed();
            let preflight = match dup {
                Ok(DuplicateOutcome::Duplicate { existing }) => {
                    return emit_duplicate_outcome(
                        state,
                        &photo.source_relative,
                        &photo.source_abs,
                        &photo.source_sig,
                        existing,
                        photo.source_sig.size_bytes,
                    );
                }
                Ok(DuplicateOutcome::Unique { preflight_digest }) => {
                    preflight_digest.or(photo.preflight_digest)
                }
                Err(DuplicateError::Index(e)) => {
                    let _ = state.emit_run_error(e.code(), e.to_string());
                    return false;
                }
                Err(e) => {
                    let code = match &e {
                        DuplicateError::SourceChanged(_) => "SOURCE_CHANGED",
                        DuplicateError::CandidateChanged(_) => "CANDIDATE_CHANGED",
                        DuplicateError::Io(_) => "DUPLICATE_CHECK_FAILED",
                        DuplicateError::Index(_) => "INDEX_ERROR",
                    };
                    return emit_failed(
                        state,
                        &photo.source_relative,
                        code,
                        e.to_string(),
                        photo.source_sig.size_bytes,
                    );
                }
            };
            if state.prepared.dry_run {
                plan_dry_run(
                    state,
                    &photo.source_relative,
                    &photo.source_abs,
                    &photo.source_sig,
                    &photo.rendered,
                    &photo.date,
                    preflight,
                    None,
                )
            } else {
                copy_real(
                    state,
                    &photo.source_relative,
                    &photo.source_abs,
                    &photo.source_sig,
                    &photo.rendered,
                    &photo.date,
                    preflight,
                    None,
                )
            }
        }
        PhotoPlan::Pending { photo, role } => {
            // Recheck the source against the destination index: files may
            // have changed between planning and execution. A duplicate
            // short-circuits the item, and index failures abort the run.
            let dup_start = Instant::now();
            let dup = check_duplicate(
                &state.prepared.destination_root,
                &photo.source_abs,
                &photo.source_sig,
                &mut state.index,
                state.prepared.verify_duplicates,
                &mut state.diagnostics,
            );
            state.timings.duplicate_detection += dup_start.elapsed();
            let preflight = match dup {
                Ok(DuplicateOutcome::Duplicate { existing }) => {
                    return emit_duplicate_outcome(
                        state,
                        &photo.source_relative,
                        &photo.source_abs,
                        &photo.source_sig,
                        existing,
                        photo.source_sig.size_bytes,
                    );
                }
                Ok(DuplicateOutcome::Unique { preflight_digest }) => {
                    preflight_digest.or(photo.preflight_digest)
                }
                Err(DuplicateError::Index(e)) => {
                    let _ = state.emit_run_error(e.code(), e.to_string());
                    return false;
                }
                Err(e) => {
                    let code = match &e {
                        DuplicateError::SourceChanged(_) => "SOURCE_CHANGED",
                        DuplicateError::CandidateChanged(_) => "CANDIDATE_CHANGED",
                        DuplicateError::Io(_) => "DUPLICATE_CHECK_FAILED",
                        // Unreachable: the Index variant is handled above.
                        DuplicateError::Index(_) => "INDEX_ERROR",
                    };
                    return emit_failed(
                        state,
                        &photo.source_relative,
                        code,
                        e.to_string(),
                        photo.source_sig.size_bytes,
                    );
                }
            };

            // Apply the resolved burst role: skipped or non-kept frames are
            // emitted against the kept frame's target instead of copying.
            match role {
                PhotoRole::Burst { kept_target } => {
                    return state.emit_item(&ItemRecord {
                        source: photo.source_relative.clone(),
                        status: ItemStatus::Burst { kept: kept_target },
                        size_bytes: photo.source_sig.size_bytes,
                    });
                }
                PhotoRole::Similar { kept_target } => {
                    return state.emit_item(&ItemRecord {
                        source: photo.source_relative.clone(),
                        status: ItemStatus::Similar { kept: kept_target },
                        size_bytes: photo.source_sig.size_bytes,
                    });
                }
                PhotoRole::Keep => {}
                PhotoRole::Skipped { .. } => {
                    return emit_failed(
                        state,
                        &photo.source_relative,
                        "TARGET_COLLISION_FAILED",
                        "Unresolved burst plan".to_string(),
                        photo.source_sig.size_bytes,
                    );
                }
            }

            // Plan (dry run) or copy (real run) the item using the target
            // reserved during burst-group resolution.
            let reserved = photo.reserved_target.clone();
            let cont = if state.prepared.dry_run {
                plan_dry_run(
                    state,
                    &photo.source_relative,
                    &photo.source_abs,
                    &photo.source_sig,
                    &photo.rendered,
                    &photo.date,
                    preflight,
                    reserved,
                )
            } else {
                copy_real(
                    state,
                    &photo.source_relative,
                    &photo.source_abs,
                    &photo.source_sig,
                    &photo.rendered,
                    &photo.date,
                    preflight,
                    reserved,
                )
            };
            // Persist the photo's visual and burst features against the
            // target that was just materialized.
            if cont {
                if let Some(target) = state.last_success_target.take() {
                    let mut stored = match &photo.features {
                        Some(f) => StoredFeatures::from_visual(f),
                        None => StoredFeatures::default(),
                    };
                    stored.burst_id = photo.explicit_burst_id.clone();
                    stored.relation = photo.relation.map(|r| match r {
                        RelationKind::Burst => "burst".to_string(),
                        RelationKind::Similar => "similar".to_string(),
                    });
                    stored.capture_time = Some(format_burst_timestamp(photo.timestamp));
                    stored.camera_make = photo.camera.0.clone();
                    stored.camera_model = photo.camera.1.clone();
                    stored.camera_serial = photo.camera.2.clone();
                    stored.anchor_hash = photo.anchor_hash;
                    if let Err(e) = state.index.update_features(&target, &stored) {
                        let _ = state.emit_run_error("INDEX_UPDATE_FAILED", e.to_string());
                        return false;
                    }
                }
            }
            cont
        }
    }
}

/// Execute one prepared transfer run: set up the engine environment,
/// inventory the source tree, and process every discovered entry, emitting
/// per-item and run-error events to `sink` until the entries are exhausted,
/// the report fails, or cancellation is requested. Returns the run summary
/// together with any report write error observed during the run.
pub fn execute(
    prepared: &PreparedRun,
    provider: &dyn MetadataProvider,
    sink: &mut dyn EventSink,
    cancel: &AtomicBool,
) -> RunResult {
    let started_at = Utc::now();
    let start_instant = Instant::now();
    let mut diagnostics = IndexDiagnostics::default();
    let mut timings = Timings::default();
    let mut counters = RunCounters::default();

    // Announce the initial phases before any work begins. A failing
    // notification is treated as a report-write failure: record the run
    // error and abort the run as a partial error.
    let mut early_report_error = None;
    for phase in [RunPhase::Setup, RunPhase::IndexRefresh] {
        if let Err(e) = sink.on_phase(phase) {
            counters.record_run_error();
            early_report_error = Some(e.to_string());
        }
    }
    if let Some(report_write_error) = early_report_error {
        timings.total = start_instant.elapsed();
        return RunResult {
            summary: RunSummary {
                status: RunStatus::PartialError,
                dry_run: prepared.dry_run,
                operation: prepared.mode,
                counters,
                diagnostics,
                timings,
                started_at,
                finished_at: Utc::now(),
            },
            report_write_error: Some(report_write_error),
        };
    }

    // Set up the environment: open and refresh the destination index, take
    // the destination lock for real runs, and inventory the destination. A
    // setup failure aborts the run as a partial error.
    let (index, lock, dest_entries) =
        match setup_environment(prepared, &mut diagnostics, &mut timings) {
            Ok(v) => v,
            Err(err) => {
                counters.record_run_error();
                let mut report_write_error = None;
                let rec = RunErrorRecord {
                    code: err.code.to_string(),
                    message: err.message,
                };
                if let Err(e) = sink.on_run_error(&rec) {
                    report_write_error = Some(e.to_string());
                    counters.record_run_error();
                }
                timings.total = start_instant.elapsed();
                return RunResult {
                    summary: RunSummary {
                        status: RunStatus::PartialError,
                        dry_run: prepared.dry_run,
                        operation: prepared.mode,
                        counters,
                        diagnostics,
                        timings,
                        started_at,
                        finished_at: Utc::now(),
                    },
                    report_write_error,
                };
            }
        };

    // Initialize the shared engine state for the run.
    let case_insensitive = detect_case_insensitive(&prepared.destination_root, &dest_entries);
    let reservations = NameReservations::new(case_insensitive);
    let mut state = EngineState {
        prepared,
        index,
        _lock: lock,
        reservations,
        diagnostics,
        timings,
        counters,
        last_success_target: None,
        sink,
        cancel,
        report_write_error: None,
        sniffed_raw: HashMap::new(),
    };

    // Announce the source-scan phase; a failing notification skips the
    // remaining work and finalizes the run.
    if state.emit_phase(RunPhase::SourceScan) {
        // Inventory the source tree; traversal failures are run-level errors.
        let mut source_inventory = scan_source(&prepared.source_root);
        for err in &source_inventory.traversal_errors {
            if !state.emit_run_error("SOURCE_TRAVERSAL_ERROR", err.clone()) {
                break;
            }
        }

        // With reclassification enabled, probe regular files whose extension
        // is unsupported/missing. Files whose content is supported media are
        // promoted to media entries and their raw metadata is cached for the
        // later planning/processing step. Probe errors/unknown formats stay
        // unsupported (never per-file errors).
        if state.prepared.reclassify {
            for entry in &mut source_inventory.entries {
                if state.is_cancelled() {
                    break;
                }
                if !matches!(entry.kind, SourceEntryKind::Unsupported) {
                    continue;
                }
                let relative = entry.relative_path.clone();
                if crate::metadata::is_ignored_sidecar_name(&relative) {
                    continue;
                }
                let source_abs = state.prepared.source_root.join(&relative);
                let source_sig = match signature_of_regular_file(&source_abs) {
                    Ok(sig) => sig,
                    Err(_) => continue,
                };
                let start = Instant::now();
                let raw = provider.read_raw(&source_abs);
                state.timings.metadata_extraction += start.elapsed();
                if let Ok(raw) = raw {
                    if let Ok(FormatResolution::Media { kind, .. }) =
                        crate::metadata::resolve_media_format(&source_abs, &raw, true)
                    {
                        entry.kind = SourceEntryKind::Media(kind);
                        state.sniffed_raw.insert(relative, (source_sig, raw));
                    }
                }
            }
        }

        // Announce the inventory totals; a failing notification skips
        // planning and processing.
        let total_entries = source_inventory.entries.len();
        let photo_entries = source_inventory
            .entries
            .iter()
            .filter(|entry| matches!(entry.kind, SourceEntryKind::Media(MediaKind::Photo)))
            .count();
        if state.emit_source_scanned(total_entries, photo_entries) {
            // Phase one and two of the photo plan run before any entry is executed,
            // so burst groups can be resolved across the whole source tree. An index
            // error aborts planning and skips the entry loop.
            let mut photo_plans: std::collections::HashMap<PathBuf, PhotoPlan> = HashMap::new();
            let mut planning_ok = true;
            let mut processing_ok = false;
            if state.report_write_error.is_none() && prepared.skip_bursts {
                // Announce the planning phase; a failing notification skips
                // planning and the entry loop.
                if state.emit_phase(RunPhase::Planning) {
                    match plan_photo_entries(&mut state, provider, &source_inventory) {
                        Ok(mut plans) => {
                            // Load the existing destination anchors; an
                            // index failure aborts planning like a plan
                            // failure does.
                            let anchors = match load_destination_anchors(&mut state, provider) {
                                Ok(a) => a,
                                Err(()) => {
                                    planning_ok = false;
                                    Vec::new()
                                }
                            };
                            if planning_ok {
                                group_photo_plans(&mut state, provider, &mut plans, &anchors);
                                finalize_photo_plans(&mut state, &mut plans);
                                for (rel, plan) in plans {
                                    photo_plans.insert(rel, plan);
                                }
                            }
                        }
                        Err(()) => {
                            planning_ok = false;
                        }
                    }
                }
                // Announce the processing phase once planning is done; a
                // failing notification skips the entry loop.
                processing_ok =
                    state.report_write_error.is_none() && state.emit_phase(RunPhase::Processing);
            } else if !prepared.skip_bursts && state.report_write_error.is_none() {
                // Announce the processing phase before the entry loop; a
                // failing notification skips the entry loop.
                processing_ok = state.emit_phase(RunPhase::Processing);
            }

            // Process every discovered entry, skipping unsupported and special files
            // and transferring (or planning) media items.
            if state.report_write_error.is_none() && planning_ok && processing_ok {
                for entry in &source_inventory.entries {
                    if state.is_cancelled() {
                        break;
                    }
                    match &entry.kind {
                        SourceEntryKind::Unsupported => {
                            let rec = ItemRecord {
                                source: entry.relative_path.clone(),
                                status: ItemStatus::Unsupported,
                                size_bytes: 0,
                            };
                            if !state.emit_item(&rec) {
                                break;
                            }
                        }
                        SourceEntryKind::Special => {
                            let rec = ItemRecord {
                                source: entry.relative_path.clone(),
                                status: ItemStatus::Special,
                                size_bytes: 0,
                            };
                            if !state.emit_item(&rec) {
                                break;
                            }
                        }
                        SourceEntryKind::Media(MediaKind::Photo) if prepared.skip_bursts => {
                            if let Some(plan) = photo_plans.remove(&entry.relative_path) {
                                if !execute_photo_plan(&mut state, provider, plan) {
                                    break;
                                }
                            } else if !process_media(
                                &mut state,
                                provider,
                                &entry.relative_path,
                                MediaKind::Photo,
                            ) {
                                break;
                            }
                        }
                        SourceEntryKind::Media(kind) => {
                            if !process_media(&mut state, provider, &entry.relative_path, *kind) {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    // Announce the finishing phase; sink errors are recorded like any other.
    let _ = state.emit_phase(RunPhase::Finishing);

    // Finalize the run summary.
    let finished_at = Utc::now();
    let interrupted = cancel.load(Ordering::SeqCst);
    state.timings.total = start_instant.elapsed();
    let status = if interrupted {
        RunStatus::Interrupted
    } else if state.counters.failed > 0
        || state.counters.run_errors > 0
        || state.report_write_error.is_some()
    {
        RunStatus::PartialError
    } else {
        RunStatus::Completed
    };
    RunResult {
        summary: RunSummary {
            status,
            dry_run: prepared.dry_run,
            operation: prepared.mode,
            counters: state.counters,
            diagnostics: state.diagnostics,
            timings: state.timings,
            started_at,
            finished_at,
        },
        report_write_error: state.report_write_error,
    }
}

#[cfg(test)]
mod tests_support {
    use super::*;
    use crate::config::{LogLevel, MissingDatePolicy, OperationMode};
    use crate::metadata::{lowercase_extension, MetadataError, MetadataProvider, RawMetadata};
    use crate::report::{BestShotRecord, ItemRecord, RunErrorRecord};
    use crate::template::NameTemplate;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;

    /// Default date-based naming template for engine tests.
    pub fn default_template() -> NameTemplate {
        NameTemplate::new(
            "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}",
            "{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}",
        )
        .unwrap()
    }

    /// Standard test run options with conservative defaults.
    pub fn options(source: &Path, destination: &Path, dry_run: bool) -> RunOptions {
        RunOptions {
            source: source.to_path_buf(),
            destination: destination.to_path_buf(),
            dry_run,
            verify_duplicates: false,
            clean_source_duplicates: false,
            reclassify: false,
            inplace: false,
            skip_bursts: true,
            rebuild_index: false,
            log_file: None,
            log_level: LogLevel::Info,
            missing_date: MissingDatePolicy::Skip,
            mode: OperationMode::Copy,
            template: default_template(),
            burst_window_seconds: 2.0,
            burst_threshold: 12,
            best_shot_mode: BestShotMode::Basic,
            best_shot_profile: BestShotProfile::Auto,
        }
    }

    /// Extension-derived file type; `date` fills the EXIF and QuickTime date
    /// fields, the AVI RIFF `DateCreated` field for AVI files, the ASF
    /// `CreationDate` field for WMV files, the Matroska `DateTimeOriginal`
    /// field for MKV files, or the QuickTime `CreateDate` atom for 3GP/3G2
    /// files.
    pub fn raw_for(path: &Path, date: Option<&str>) -> RawMetadata {
        let file_type = match lowercase_extension(path).as_deref() {
            Some("jpg") | Some("jpeg") => "JPEG",
            Some("png") => "PNG",
            Some("heic") => "HEIC",
            Some("heif") => "HEIF",
            Some("tif") | Some("tiff") => "TIFF",
            Some("dng") => "DNG",
            Some("nef") => "NEF",
            Some("nrw") => "NRW",
            Some("cr2") => "CR2",
            Some("cr3") => "CR3",
            Some("crw") => "CRW",
            Some("arw") => "ARW",
            Some("sr2") => "SR2",
            Some("srf") => "SRF",
            Some("raf") => "RAF",
            Some("orf") => "ORF",
            Some("rw2") => "RW2",
            Some("rwl") => "RWL",
            Some("pef") => "PEF",
            Some("srw") => "SRW",
            Some("x3f") => "X3F",
            Some("3fr") => "3FR",
            Some("iiq") => "IIQ",
            Some("mrw") => "MRW",
            Some("gif") => "GIF",
            Some("bmp") => "BMP",
            Some("mov") => "MOV",
            Some("mp4") => "MP4",
            Some("m4v") => "M4V",
            Some("avi") => "AVI",
            Some("3gp") => "3GP",
            Some("3g2") => "3G2",
            Some("mpg") | Some("mpeg") => "MPEG",
            Some("wmv") => "WMV",
            Some("flv") => "FLV",
            Some("mkv") => "MKV",
            _ => "JPEG",
        };
        let mut raw = RawMetadata {
            file_type: Some(file_type.to_string()),
            ..RawMetadata::default()
        };
        if let Some(date) = date {
            match file_type {
                "AVI" => raw.riff_date_created = Some(date.to_string()),
                "WMV" => raw.asf_creation_date = Some(date.to_string()),
                "MKV" => raw.matroska_datetime_original = Some(date.to_string()),
                "3GP" | "3G2" => raw.quicktime_create_date = Some(date.to_string()),
                _ => {
                    raw.exif_datetime_original = Some(date.to_string());
                    raw.quicktime_keys_creation_date = Some(date.to_string());
                }
            }
        }
        raw
    }

    /// An AVI fixture date must reach `select_capture_date` as the RIFF
    /// candidate rather than the QuickTime fields.
    #[test]
    fn raw_for_avi_date_selects_riff_provenance() {
        let raw = raw_for(Path::new("clip.avi"), Some("2012:09:09 07:36:11"));
        assert_eq!(raw.file_type.as_deref(), Some("AVI"));
        assert!(raw.quicktime_keys_creation_date.is_none());
        let got = crate::metadata::select_capture_date(
            crate::metadata::MediaKind::Video,
            &raw,
            MissingDatePolicy::Skip,
            None,
        )
        .expect("riff date");
        assert_eq!(
            got.provenance,
            crate::metadata::DateProvenance::RiffDateCreated
        );
        assert_eq!(got.offset, None);
    }

    /// WMV and MKV fixture dates must reach `select_capture_date` as the ASF
    /// and Matroska candidates, not the QuickTime or RIFF fields.
    #[test]
    fn raw_for_wmv_mkv_dates_select_expected_provenance() {
        let raw = raw_for(Path::new("clip.wmv"), Some("2012:09:09 07:36:11"));
        assert_eq!(raw.file_type.as_deref(), Some("WMV"));
        assert!(raw.quicktime_keys_creation_date.is_none());
        assert!(raw.riff_date_created.is_none());
        let got = crate::metadata::select_capture_date(
            crate::metadata::MediaKind::Video,
            &raw,
            MissingDatePolicy::Skip,
            None,
        )
        .expect("asf date");
        assert_eq!(
            got.provenance,
            crate::metadata::DateProvenance::AsfCreationDate
        );
        assert_eq!(got.offset, None);

        let raw = raw_for(Path::new("clip.mkv"), Some("2012:09:09 07:36:11"));
        assert_eq!(raw.file_type.as_deref(), Some("MKV"));
        assert!(raw.quicktime_keys_creation_date.is_none());
        assert!(raw.riff_date_created.is_none());
        assert!(raw.asf_creation_date.is_none());
        let got = crate::metadata::select_capture_date(
            crate::metadata::MediaKind::Video,
            &raw,
            MissingDatePolicy::Skip,
            None,
        )
        .expect("matroska date");
        assert_eq!(
            got.provenance,
            crate::metadata::DateProvenance::MatroskaDateTimeOriginal
        );
        assert_eq!(got.offset, None);
    }

    /// A BMP photo is classified as a photo: its fixture date reaches
    /// `select_capture_date` as the EXIF candidate, not a video field.
    #[test]
    fn raw_for_bmp_photo_selects_exif_provenance() {
        let raw = raw_for(Path::new("photo.bmp"), Some("2012:09:09 07:36:11"));
        assert_eq!(raw.file_type.as_deref(), Some("BMP"));
        let got = crate::metadata::select_capture_date(
            crate::metadata::MediaKind::Photo,
            &raw,
            MissingDatePolicy::Skip,
            None,
        )
        .expect("bmp exif date");
        assert_eq!(
            got.provenance,
            crate::metadata::DateProvenance::ExifOriginal
        );
        assert_eq!(got.offset, None);
    }

    /// Type alias for the boxed metadata handler used by test providers.
    pub type Handler = Box<dyn Fn(&Path) -> Result<RawMetadata, MetadataError>>;

    /// Type alias for the optional boxed visual-features handler.
    pub type VisualHandler = Box<dyn Fn(&Path) -> Option<crate::burst::VisualFeatures>>;

    /// A [`MetadataProvider`] backed by a boxed closure.
    pub struct TestProvider {
        pub handler: Handler,
        pub visual: Option<VisualHandler>,
    }

    impl TestProvider {
        pub fn new(handler: Handler) -> Self {
            Self {
                handler,
                visual: None,
            }
        }
        /// Provider returning `raw_for` with a fixed optional date.
        pub fn with_date(date: Option<String>) -> Self {
            Self::new(Box::new(move |path| Ok(raw_for(path, date.as_deref()))))
        }
        /// Attach an optional visual-features handler.
        pub fn with_visual(
            mut self,
            visual: impl Fn(&Path) -> Option<crate::burst::VisualFeatures> + 'static,
        ) -> Self {
            self.visual = Some(Box::new(visual));
            self
        }
    }

    impl MetadataProvider for TestProvider {
        fn check_available(&self) -> Result<(), MetadataError> {
            Ok(())
        }
        fn read_raw(&self, path: &Path) -> Result<RawMetadata, MetadataError> {
            (self.handler)(path)
        }
        fn visual_features(
            &self,
            path: &Path,
            _raw: &RawMetadata,
        ) -> Result<Option<crate::burst::VisualFeatures>, MetadataError> {
            Ok(self.visual.as_ref().and_then(|f| f(path)))
        }
    }

    /// Collecting [`EventSink`]; `fail_item_call` errors on that `on_item` call,
    /// and `cancel_after_item` raises the flag once that many items are collected.
    pub struct CollectSink {
        pub items: Vec<ItemRecord>,
        pub run_errors: Vec<RunErrorRecord>,
        pub best_shots: Vec<BestShotRecord>,
        pub fail_item_call: Option<usize>,
        pub cancel_after_item: Option<(usize, std::sync::Arc<AtomicBool>)>,
        item_calls: usize,
    }

    impl CollectSink {
        pub fn new() -> Self {
            Self {
                items: Vec::new(),
                run_errors: Vec::new(),
                best_shots: Vec::new(),
                fail_item_call: None,
                cancel_after_item: None,
                item_calls: 0,
            }
        }
    }
    impl Default for CollectSink {
        fn default() -> Self {
            Self::new()
        }
    }

    impl EventSink for CollectSink {
        fn on_item(&mut self, record: &ItemRecord) -> io::Result<()> {
            self.item_calls += 1;
            if self.fail_item_call == Some(self.item_calls) {
                return Err(io::Error::other("simulated report write failure"));
            }
            self.items.push(record.clone());
            if let Some((n, flag)) = &self.cancel_after_item {
                if self.items.len() == *n {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            Ok(())
        }
        fn on_run_error(&mut self, record: &RunErrorRecord) -> io::Result<()> {
            self.run_errors.push(record.clone());
            Ok(())
        }
        fn on_best_shot(&mut self, record: &BestShotRecord) -> io::Result<()> {
            self.best_shots.push(record.clone());
            Ok(())
        }
    }

    /// Write `bytes` under `root`, creating parent directories.
    pub fn write_file(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, bytes).unwrap();
        path
    }

    /// Validate `options` with `provider` and unwrap the prepared run.
    pub fn prepared(options: &RunOptions, provider: &dyn MetadataProvider) -> PreparedRun {
        validate_setup(options, provider).unwrap()
    }

    /// Visual features for burst tests: one perceptual hash and a quality
    /// score.
    pub fn feat(hash: u64, score: f64) -> crate::burst::VisualFeatures {
        crate::burst::VisualFeatures {
            hash,
            quality: crate::burst::Quality {
                sharpness: score,
                exposure: 1.0,
                resolution: 100,
                score,
            },
        }
    }

    /// Count regular files under `dir`, skipping the index state directory.
    /// A missing directory counts as zero.
    pub fn media_count(dir: &Path) -> usize {
        if !dir.exists() {
            return 0;
        }
        let mut count = 0;
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().unwrap() != crate::index::STATE_DIR_NAME {
                    count += media_count(&path);
                }
            } else {
                count += 1;
            }
        }
        count
    }
}

#[cfg(test)]
mod tests_setup {
    use super::tests_support::*;
    use super::*;
    use crate::metadata::{MetadataError, MetadataProvider, RawMetadata};
    use crate::test_support::{symlink_dir, symlink_file, unreadable_dir};
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn raw_formats_are_photos_with_exif_provenance() {
        for ext in [
            "nef", "nrw", "cr2", "cr3", "crw", "arw", "sr2", "srf", "raf", "orf", "rw2", "rwl",
            "pef", "srw", "x3f", "3fr", "iiq", "mrw",
        ] {
            let path = PathBuf::from(format!("photo.{ext}"));
            let raw = raw_for(&path, Some("2012:09:09 07:36:11"));
            assert_eq!(
                raw.file_type.as_deref(),
                Some(ext.to_ascii_uppercase().as_str()),
                "{ext}"
            );
            let date = select_capture_date(MediaKind::Photo, &raw, MissingDatePolicy::Skip, None)
                .unwrap_or_else(|| panic!("missing exif date for {ext}"));
            assert_eq!(
                date.provenance,
                crate::metadata::DateProvenance::ExifOriginal,
                "{ext}"
            );
        }
    }

    #[test]
    fn resolve_actual_path_cases() {
        let dir = tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        assert_eq!(
            resolve_actual_path(&root.join("missing/../next")).unwrap(),
            root.join("next")
        );
        assert_eq!(
            resolve_actual_path(&root.join("a/b")).unwrap(),
            root.join("a/b")
        );
        fs::create_dir(root.join("real")).unwrap();
        symlink_dir(&root.join("real"), &root.join("link"));
        assert_eq!(
            resolve_actual_path(&root.join("link/new.txt")).unwrap(),
            root.join("real/new.txt")
        );
    }

    #[test]
    fn resolve_roots_errors_and_symlink() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("file.txt"), b"data").unwrap();
        let dest = dir.path().join("dest");
        assert_eq!(
            resolve_roots(&dir.path().join("nope"), &dest)
                .unwrap_err()
                .code,
            "INVALID_SOURCE"
        );
        assert_eq!(
            resolve_roots(&src.join("file.txt"), &dest)
                .unwrap_err()
                .code,
            "SOURCE_NOT_DIRECTORY"
        );
        let dest_file = dir.path().join("existing.txt");
        fs::write(&dest_file, b"data").unwrap();
        assert_eq!(
            resolve_roots(&src, &dest_file).unwrap_err().code,
            "INVALID_DESTINATION"
        );
        let err = resolve_roots(&src, &src.join("archive")).unwrap_err();
        assert_eq!(err.code, "OVERLAPPING_ROOTS");
        assert_eq!(err.message, "Source and destination directories overlap.\nChoose a destination outside the source tree.");
        let outer = dir.path().join("outer");
        fs::create_dir_all(outer.join("src")).unwrap();
        assert_eq!(
            resolve_roots(&outer.join("src"), &outer).unwrap_err().code,
            "OVERLAPPING_ROOTS"
        );
        assert_eq!(
            resolve_roots(&src, &src).unwrap_err().code,
            "OVERLAPPING_ROOTS"
        );
        let realdest = dir.path().join("realdest");
        fs::create_dir(&realdest).unwrap();
        let linkdest = dir.path().join("linkdest");
        symlink_dir(&realdest, &linkdest);
        let (_source_root, dest_root) = resolve_roots(&src, &linkdest).unwrap();
        assert_eq!(dest_root, fs::canonicalize(&realdest).unwrap());
        let (_source_root, dest_root) =
            resolve_roots(&src, &dir.path().join("newdest/sub")).unwrap();
        assert!(dest_root.is_absolute());
        assert!(dest_root.ends_with("newdest/sub"));
    }

    #[test]
    fn validate_log_path_cases() {
        let dir = tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let src = root.join("src");
        let dest = root.join("dest");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(root.join("existing.txt"), b"data").unwrap();
        let resolved = validate_log_path(&root.join("run.log"), false, &src, &dest).unwrap();
        assert!(resolved.ends_with("run.log"));
        assert_eq!(
            validate_log_path(&root.join("existing.txt"), false, &src, &dest)
                .unwrap_err()
                .code,
            "LOG_EXISTS"
        );
        assert_eq!(
            validate_log_path(&src.join("run.log"), false, &src, &dest)
                .unwrap_err()
                .code,
            "LOG_INSIDE_SOURCE"
        );
        assert_eq!(
            validate_log_path(&dest.join(".pixmov/x.log"), false, &src, &dest)
                .unwrap_err()
                .code,
            "LOG_RESERVED_PATH"
        );
        assert_eq!(
            validate_log_path(&dest.join("out.JPG"), false, &src, &dest)
                .unwrap_err()
                .code,
            "LOG_MEDIA_EXTENSION"
        );
        assert!(validate_log_path(&dest.join("import.log"), false, &src, &dest).is_ok());
        let nested = root.join("newparent/run.log");
        assert_eq!(
            validate_log_path(&nested, true, &src, &dest)
                .unwrap_err()
                .code,
            "LOG_PARENT_MISSING"
        );
        assert!(validate_log_path(&nested, false, &src, &dest).is_ok());
        fs::write(root.join("blocker"), b"data").unwrap();
        assert_eq!(
            validate_log_path(&root.join("blocker/run.log"), false, &src, &dest)
                .unwrap_err()
                .code,
            "INVALID_LOG_PATH"
        );
    }

    struct Unavailable;

    impl MetadataProvider for Unavailable {
        fn check_available(&self) -> Result<(), MetadataError> {
            Err(MetadataError::Unavailable("no exiftool".into()))
        }
        fn read_raw(&self, _path: &Path) -> Result<RawMetadata, MetadataError> {
            unreachable!()
        }
    }

    #[test]
    fn validate_setup_and_unavailable_provider() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir(&src).unwrap();
        let dest = dir.path().join("out");
        let opts = options(&src, &dest, false);
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let prepared = validate_setup(&opts, &provider).unwrap();
        assert_eq!(prepared.source_root, fs::canonicalize(&src).unwrap());
        assert_eq!(
            prepared.destination_root,
            fs::canonicalize(dir.path()).unwrap().join("out")
        );
        assert!(prepared.log_file.is_none());
        assert_eq!(
            validate_setup(&opts, &Unavailable).unwrap_err().code,
            "METADATA_UNAVAILABLE"
        );
    }

    #[test]
    fn open_report_file_cases() {
        let dir = tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let src = root.join("src");
        let dest = root.join("dest");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        let provider = TestProvider::with_date(None);
        let mut opts = options(&src, &dest, false);
        opts.log_file = Some(root.join("newlogs/run.log"));
        let mut prepared = validate_setup(&opts, &provider).unwrap();
        prepared.log_file = None;
        assert!(open_report_file(&prepared).unwrap().is_none());
        prepared.log_file = Some(root.join("newlogs/run.log"));
        let (path, file) = open_report_file(&prepared).unwrap().unwrap();
        assert!(path.exists());
        assert!(root.join("newlogs").is_dir());
        drop(file);
        assert_eq!(
            open_report_file(&prepared).unwrap_err().code,
            "LOG_OPEN_FAILED"
        );
        let mut dry = options(&src, &dest, true);
        dry.log_file = Some(root.join("dry.log"));
        let mut prepared = validate_setup(&dry, &provider).unwrap();
        let (path, _file) = open_report_file(&prepared).unwrap().unwrap();
        assert!(path.exists());
        prepared.log_file = Some(root.join("missing/x.log"));
        assert_eq!(
            open_report_file(&prepared).unwrap_err().code,
            "LOG_OPEN_FAILED"
        );
        assert!(!root.join("missing").exists());
    }

    #[test]
    fn resolve_roots_source_metadata_error_and_unreadable_source() {
        let dir = tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let src = root.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("file.txt"), b"data").unwrap();
        let dest = root.join("dest");

        // Metadata probing a path under an existing file fails with a
        // platform-specific error (ENOTDIR on Unix), which is not NotFound,
        // so the source is reported inaccessible. Derive the expected
        // message from the actual probe error kind to keep the branch
        // mapping exact on every platform.
        let probe = src.join("file.txt").join("child");
        let probe_kind = fs::metadata(&probe).unwrap_err().kind();
        let err = resolve_roots(&probe, &dest).unwrap_err();
        assert_eq!(err.code, "INVALID_SOURCE");
        let expected_prefix = if probe_kind == std::io::ErrorKind::NotFound {
            "Source directory does not exist: "
        } else {
            "Source directory is not accessible: "
        };
        assert!(err.message.starts_with(expected_prefix), "{}", err.message);

        // A source directory that exists but cannot be listed fails the
        // read_dir probe.
        let locked = root.join("locked-src");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("file.txt"), b"data").unwrap();
        let guard = unreadable_dir(&locked);
        let result = resolve_roots(&locked, &dest);
        drop(guard);
        let err = result.unwrap_err();
        assert_eq!(err.code, "SOURCE_UNREADABLE");
        assert!(
            err.message
                .starts_with("Source directory is not readable: "),
            "{}",
            err.message
        );
    }

    #[test]
    fn resolve_roots_invalid_destination_variants() {
        let dir = tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let src = root.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("file.txt"), b"data").unwrap();

        // Destination under an existing file: the probe fails with a
        // platform-specific error. Derive the expected message from the
        // actual probe error kind to keep the branch mapping exact.
        let blocker = root.join("blocker.txt");
        fs::write(&blocker, b"data").unwrap();
        let probe = blocker.join("child");
        let probe_kind = fs::symlink_metadata(&probe).unwrap_err().kind();
        let err = resolve_roots(&src, &probe).unwrap_err();
        assert_eq!(err.code, "INVALID_DESTINATION");
        if probe_kind == std::io::ErrorKind::NotFound {
            assert_eq!(err.message, "Destination parent path is not a directory.");
        } else {
            assert!(
                err.message
                    .starts_with("Destination path is not accessible: "),
                "{}",
                err.message
            );
        }

        // A dangling symlink destination exists but is not a directory.
        symlink_file(&root.join("ghost"), &root.join("dangling"));
        let err = resolve_roots(&src, &root.join("dangling")).unwrap_err();
        assert_eq!(err.code, "INVALID_DESTINATION");
        assert_eq!(
            err.message,
            "Destination path exists and is not a directory."
        );

        // A path below a dangling symlink cannot be resolved at all.
        let err = resolve_roots(&src, &root.join("dangling").join("child")).unwrap_err();
        assert_eq!(err.code, "INVALID_DESTINATION");
        assert_eq!(
            err.message,
            format!(
                "Invalid destination path: {}",
                std::io::Error::from_raw_os_error(2)
            )
        );

        // A lexical `..` fold lands on an existing file, so the deepest
        // existing destination ancestor is not a directory. Platform path
        // handling of the `missing/..` fold differs: derive the expected
        // message from the native probe result.
        let holder = root.join("holder");
        fs::create_dir(&holder).unwrap();
        fs::write(holder.join("photo.log"), b"data").unwrap();
        let lexical = holder.join("missing").join("..").join("photo.log");
        let lexical_probe = fs::symlink_metadata(&lexical);
        let err = resolve_roots(&src, &lexical).unwrap_err();
        assert_eq!(err.code, "INVALID_DESTINATION");
        if lexical_probe.is_ok() {
            assert_eq!(
                err.message,
                "Destination path exists and is not a directory."
            );
        } else {
            assert_eq!(err.message, "Destination parent path is not a directory.");
        }

        // An invalid path (embedded NUL) fails the destination probe with a
        // non-NotFound error, which is mapped to inaccessible.
        let invalid_dest = root.join("bad\0dest");
        let err = resolve_roots(&src, &invalid_dest).unwrap_err();
        assert_eq!(err.code, "INVALID_DESTINATION");
        assert!(
            err.message
                .starts_with("Destination path is not accessible: "),
            "{}",
            err.message
        );
    }

    #[test]
    fn validate_log_path_missing_name_and_permission_error() {
        let dir = tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let src = root.join("src");
        let dest = root.join("dest");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();

        // A bare root path has no file name.
        let err = validate_log_path(Path::new("/"), false, &src, &dest).unwrap_err();
        assert_eq!(err.code, "INVALID_LOG_PATH");
        assert_eq!(err.message, "Log path must name a file.");

        // The first probe fails with a non-NotFound error (invalid path),
        // which is mapped to INVALID_LOG_PATH.
        let err = validate_log_path(&root.join("bad\0run.log"), false, &src, &dest).unwrap_err();
        assert_eq!(err.code, "INVALID_LOG_PATH");
        assert!(
            err.message.starts_with("Invalid log path: "),
            "{}",
            err.message
        );

        // A missing component below a file blocker cannot be probed. On
        // Windows the native probe reports NotFound (not ENOTDIR like Unix),
        // so validate_log_path falls through the ancestor loop and returns
        // the "Log parent path is not a directory." branch instead.
        fs::write(root.join("blocker"), b"data").unwrap();
        let blocker_path = root.join("blocker").join("missing").join("run.log");
        let probe_kind = fs::symlink_metadata(&blocker_path).unwrap_err().kind();
        let err = validate_log_path(&blocker_path, false, &src, &dest).unwrap_err();
        assert_eq!(err.code, "INVALID_LOG_PATH");
        if probe_kind == std::io::ErrorKind::NotFound {
            assert_eq!(err.message, "Log parent path is not a directory.");
        } else {
            assert!(
                err.message.starts_with("Invalid log path: "),
                "{}",
                err.message
            );
        }

        // A dangling symlink in the path fails canonicalization.
        symlink_file(&root.join("ghost"), &root.join("dangling"));
        let err = validate_log_path(&root.join("dangling").join("run.log"), false, &src, &dest)
            .unwrap_err();
        assert_eq!(err.code, "INVALID_LOG_PATH");
        assert_eq!(
            err.message,
            format!("Invalid log path: {}", std::io::Error::from_raw_os_error(2))
        );

        // Resolution through `..` can surface an existing log file.
        let holder = root.join("holder");
        fs::create_dir(&holder).unwrap();
        fs::write(holder.join("run.log"), b"data").unwrap();
        let err = validate_log_path(
            &holder.join("missing").join("..").join("run.log"),
            false,
            &src,
            &dest,
        )
        .unwrap_err();
        assert_eq!(err.code, "LOG_EXISTS");
        assert!(
            err.message.starts_with("Log file already exists: "),
            "{}",
            err.message
        );

        // A lexical `..` fold can land the log path under an existing file,
        // making the resolved parent a non-directory.
        fs::write(holder.join("file.log"), b"data").unwrap();
        let err = validate_log_path(
            &holder
                .join("missing")
                .join("..")
                .join("file.log")
                .join("run.log"),
            false,
            &src,
            &dest,
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_LOG_PATH");
        assert_eq!(err.message, "Log parent path is not a directory.");
    }

    #[test]
    fn open_report_file_cannot_create_parent_directory() {
        let dir = tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let src = root.join("src");
        let dest = root.join("dest");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(root.join("blocker"), b"data").unwrap();
        let provider = TestProvider::with_date(None);
        let mut opts = options(&src, &dest, false);
        opts.log_file = Some(root.join("logs/run.log"));
        let mut prepared = validate_setup(&opts, &provider).unwrap();
        // Point the run at a log whose parent is an existing file.
        prepared.log_file = Some(root.join("blocker").join("run.log"));
        let err = open_report_file(&prepared).unwrap_err();
        assert_eq!(err.code, "LOG_OPEN_FAILED");
        assert!(
            err.message.starts_with("Could not create log directory: "),
            "{}",
            err.message
        );
        assert!(!root.join("blocker").join("run.log").exists());
    }

    #[test]
    fn transfer_error_code_maps_every_variant() {
        assert_eq!(
            transfer_error_code(&TransferError::SourceChanged("x".into())),
            "SOURCE_CHANGED"
        );
        assert_eq!(
            transfer_error_code(&TransferError::TargetExists("x".into())),
            "TARGET_EXISTS"
        );
        assert_eq!(
            transfer_error_code(&TransferError::UnsafeTargetParent("x".into())),
            "UNSAFE_TARGET_PARENT"
        );
        assert_eq!(
            transfer_error_code(&TransferError::StagedVerificationMismatch("x".into())),
            "COPY_VERIFICATION_FAILED"
        );
        assert_eq!(
            transfer_error_code(&TransferError::PublishUnsupported("x".into())),
            "PUBLISH_UNSUPPORTED"
        );
        assert_eq!(
            transfer_error_code(&TransferError::Io("x".into())),
            "COPY_FAILED"
        );
    }

    #[test]
    fn not_found_error_and_resolve_actual_path_relative_and_errors() {
        // The shared NotFound constructor used by path resolution.
        let err = not_found_error();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(err.to_string(), "path does not exist");

        // Relative paths resolve against the current directory.
        let resolved = resolve_actual_path(Path::new("cov17-relative-missing")).unwrap();
        assert!(resolved.is_absolute());
        assert!(resolved.ends_with("cov17-relative-missing"));

        // A lexical `.` component folds away during resolution.
        let dir = tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        assert_eq!(
            resolve_actual_path(&root.join("missing/./next")).unwrap(),
            root.join("missing/next")
        );

        // A non-NotFound probe error is propagated unchanged.
        let err = resolve_actual_path(&root.join("bad\0child")).unwrap_err();
        assert_ne!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(!err.to_string().is_empty());
    }
}

#[cfg(test)]
mod tests_workflow {
    use super::tests_support::*;
    use super::*;
    use crate::index::index_path;
    use crate::metadata::{DateProvenance, MetadataError, RawMetadata};
    use crate::report::{ItemStatus, RunStatus};
    use std::fs;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// Build the worked scenario: a camera card plus one archived destination clip.
    fn build() -> (tempfile::TempDir, PathBuf, PathBuf, TestProvider) {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let dest = dir.path().join("Events");
        write_file(&source, "a/IMG_0001.JPG", &[b'A'; 30]);
        write_file(&source, "b/IMG_0001-copy.jpg", &[b'A'; 30]);
        write_file(&source, "b/IMG_0002.jpg", &[b'B'; 40]);
        write_file(&source, "b/old.mp4", &[b'C'; 80]);
        write_file(&source, "b/clip.MOV", &[b'D'; 100]);
        write_file(&source, "notes.txt", &[b'E'; 20]);
        write_file(&source, "unknown.png", &[b'F'; 12]);
        write_file(&dest, "misc/archived.mp4", &[b'C'; 80]);
        let provider = TestProvider::new(Box::new(
            move |p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name.starts_with("unknown") || name.starts_with("old") {
                    None
                } else {
                    Some("2012:09:09 07:36:11+08:00")
                };
                Ok(raw_for(p, date))
            },
        ));
        (dir, source, dest, provider)
    }

    #[test]
    fn worked_scenario_real_run_and_idempotent_rerun() {
        let (_dir, source, dest, provider) = build();
        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let cancel = AtomicBool::new(false);

        let mut sink = CollectSink::new();
        let result = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(result.exit_code(), 0);
        assert!(result.report_write_error.is_none());
        assert_eq!(result.summary.status, RunStatus::Completed);
        assert!(!result.summary.dry_run);
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.would_transfer), (7, 3, 0));
        assert_eq!((c.duplicates, c.unsupported, c.missing_date), (2, 1, 1));
        assert_eq!((c.special, c.failed, c.run_errors), (0, 0, 0));
        assert_eq!((c.bytes_transferred, c.bytes_planned), (170, 0));
        assert!(c.arithmetic_valid());
        let d = &result.summary.diagnostics;
        assert_eq!(d.destination_paths_inspected, 1);
        assert_eq!(d.cached_digests_reused, 0);
        assert_eq!(d.destination_digests_computed, 1);
        // Preflight hashing in check_duplicate: 30 bytes for the duplicate copy
        // plus 80 bytes for old.mp4 (both sizes exist in the destination index).
        assert_eq!(d.source_hash_bytes_read, 110);
        assert_eq!(d.destination_hash_bytes_read, 80);
        assert_eq!(d.copy_verify_bytes_read, 170);
        assert_eq!(d.strict_compare_bytes_read, 0);

        assert_eq!(sink.items.len(), 7);
        let got: Vec<String> = sink
            .items
            .iter()
            .map(|r| r.source.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            got,
            [
                "a/IMG_0001.JPG",
                "b/IMG_0001-copy.jpg",
                "b/IMG_0002.jpg",
                "b/clip.MOV",
                "b/old.mp4",
                "notes.txt",
                "unknown.png"
            ]
        );
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg".into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Duplicate {
                existing: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg".into(),
            }
        );
        assert_eq!(
            sink.items[2].status,
            ItemStatus::Transferred {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg".into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert_eq!(
            sink.items[3].status,
            ItemStatus::Transferred {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov".into(),
                provenance: DateProvenance::QuicktimeKeys,
            }
        );
        assert_eq!(
            sink.items[4].status,
            ItemStatus::Duplicate {
                existing: "misc/archived.mp4".into()
            }
        );
        assert_eq!(sink.items[5].status, ItemStatus::Unsupported);
        assert_eq!(sink.items[6].status, ItemStatus::MissingDate);

        let dated = dest.join("2012").join("09_Sep").join("2012-09-09");
        assert_eq!(
            fs::read(dated.join("2012-09-09 07.36.11.jpg")).unwrap(),
            vec![b'A'; 30]
        );
        assert_eq!(
            fs::read(dated.join("2012-09-09 07.36.11__2.jpg")).unwrap(),
            vec![b'B'; 40]
        );
        assert_eq!(
            fs::read(dated.join("2012-09-09 07.36.11.mov")).unwrap(),
            vec![b'D'; 100]
        );
        assert_eq!(
            fs::read(dest.join("misc").join("archived.mp4")).unwrap(),
            vec![b'C'; 80]
        );
        for (name, bytes) in [
            ("a/IMG_0001.JPG", vec![b'A'; 30]),
            ("b/IMG_0001-copy.jpg", vec![b'A'; 30]),
            ("b/IMG_0002.jpg", vec![b'B'; 40]),
            ("b/old.mp4", vec![b'C'; 80]),
            ("b/clip.MOV", vec![b'D'; 100]),
            ("notes.txt", vec![b'E'; 20]),
            ("unknown.png", vec![b'F'; 12]),
        ] {
            assert_eq!(fs::read(source.join(name)).unwrap(), bytes);
        }
        assert!(index_path(&dest).exists());

        let mut sink2 = CollectSink::new();
        let result2 = execute(&prepared, &provider, &mut sink2, &cancel);
        assert_eq!(result2.exit_code(), 0);
        let c2 = &result2.summary.counters;
        assert_eq!((c2.scanned, c2.transferred, c2.duplicates), (7, 0, 5));
        assert_eq!(
            (c2.unsupported, c2.missing_date, c2.failed, c2.run_errors),
            (1, 1, 0, 0)
        );
        assert_eq!(c2.bytes_transferred, 0);
        let d2 = &result2.summary.diagnostics;
        assert_eq!(d2.cached_digests_reused, 4);
        // All five media sizes are indexed: every source is preflight-hashed.
        assert_eq!(d2.source_hash_bytes_read, 280);
        assert_eq!(d2.destination_hash_bytes_read, 0);
        assert_eq!(d2.destination_digests_computed, 0);
        assert_eq!(d2.copy_verify_bytes_read, 0);
        assert_eq!(sink2.items.len(), 7);
        assert_eq!(fs::read_dir(&dated).unwrap().count(), 3);
    }
}

#[cfg(test)]
mod tests_dry_run {
    use super::tests_support::*;
    use super::*;
    use crate::index::state_dir;
    use crate::metadata::{DateProvenance, MetadataError, RawMetadata};
    use crate::report::{ItemStatus, RunStatus};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// Recursively snapshot every file under `dir`: relative path (lossy) -> bytes.
    fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut map = BTreeMap::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(current) = stack.pop() {
            for entry in fs::read_dir(&current).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let rel = path
                        .strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    map.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        map
    }

    #[test]
    fn dry_run_worked_scenario_matches_decisions_without_writes() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let dest = dir.path().join("Events");
        write_file(&source, "a/IMG_0001.JPG", &[b'A'; 30]);
        write_file(&source, "b/IMG_0001-copy.jpg", &[b'A'; 30]);
        write_file(&source, "b/IMG_0002.jpg", &[b'B'; 40]);
        write_file(&source, "b/old.mp4", &[b'C'; 80]);
        write_file(&source, "b/clip.MOV", &[b'D'; 100]);
        write_file(&source, "notes.txt", &[b'E'; 20]);
        write_file(&source, "unknown.png", &[b'F'; 12]);
        write_file(&dest, "misc/archived.mp4", &[b'C'; 80]);
        let provider = TestProvider::new(Box::new(
            move |p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name.starts_with("unknown") || name.starts_with("old") {
                    None
                } else {
                    Some("2012:09:09 07:36:11+08:00")
                };
                Ok(raw_for(p, date))
            },
        ));

        let before = snapshot(&dest);
        let opts = options(&source, &dest, true);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let result = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(result.exit_code(), 0);
        assert_eq!(result.summary.status, RunStatus::Completed);
        assert!(result.summary.dry_run);
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.would_transfer), (7, 0, 3));
        assert_eq!((c.duplicates, c.unsupported, c.missing_date), (2, 1, 1));
        assert_eq!((c.failed, c.run_errors), (0, 0));
        assert_eq!((c.bytes_transferred, c.bytes_planned), (0, 170));
        assert!(c.arithmetic_valid());
        let d = &result.summary.diagnostics;
        assert_eq!(
            (
                d.destination_paths_inspected,
                d.destination_digests_computed
            ),
            (1, 1)
        );
        assert_eq!(
            (
                d.destination_hash_bytes_read,
                d.copy_verify_bytes_read,
                d.strict_compare_bytes_read
            ),
            (80, 0, 0)
        );

        let jpg = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        assert_eq!(sink.items.len(), 7);
        assert_eq!(
            sink.items[0].status,
            ItemStatus::WouldTransfer {
                target: jpg.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Duplicate {
                existing: jpg.into()
            }
        );
        assert_eq!(
            sink.items[2].status,
            ItemStatus::WouldTransfer {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg".into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert_eq!(
            sink.items[3].status,
            ItemStatus::WouldTransfer {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov".into(),
                provenance: DateProvenance::QuicktimeKeys,
            }
        );
        assert_eq!(
            sink.items[4].status,
            ItemStatus::Duplicate {
                existing: "misc/archived.mp4".into()
            }
        );
        assert_eq!(sink.items[5].status, ItemStatus::Unsupported);
        assert_eq!(sink.items[6].status, ItemStatus::MissingDate);

        assert_eq!(snapshot(&dest), before);
        assert!(!state_dir(&dest).exists());
        assert!(!dest.join("2012").exists());
    }

    #[test]
    fn dry_run_missing_destination_creates_nothing() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"hello");
        let dest = dir.path().join("newdest");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, true);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let result = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(result.exit_code(), 0);
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.would_transfer), (1, 1));
        assert_eq!(c.bytes_planned, 5);
        assert_eq!(sink.items.len(), 1);
        assert_eq!(
            sink.items[0].status,
            ItemStatus::WouldTransfer {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg".into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert!(!dest.exists());
        assert_eq!(result.summary.diagnostics.destination_paths_inspected, 0);
        assert_eq!(result.summary.diagnostics.source_hash_bytes_read, 5);
    }
}

#[cfg(test)]
mod tests_cancel_report {
    use super::tests_support::*;
    use super::*;
    use crate::config::{LogLevel, MissingDatePolicy, OperationMode};
    use crate::report::{ItemStatus, RunStatus};
    use std::fs;
    use std::io;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tempfile::tempdir;

    struct FailingSink;
    impl EventSink for FailingSink {
        fn on_item(&mut self, _record: &ItemRecord) -> io::Result<()> {
            Err(io::Error::other("sink dead"))
        }
        fn on_run_error(&mut self, _record: &RunErrorRecord) -> io::Result<()> {
            Err(io::Error::other("sink dead"))
        }
    }

    #[test]
    fn cancelled_before_start() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let source = root.join("card");
        write_file(&source, "a.jpg", b"abc");
        let dest = root.join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(true);
        let result = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(result.exit_code(), 130);
        assert_eq!(result.summary.status, RunStatus::Interrupted);
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.run_errors), (0, 0, 0));
        assert!(sink.items.is_empty());
    }

    #[test]
    fn cancel_after_first_item_stops_before_next() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let source = root.join("card");
        write_file(&source, "a.jpg", b"aaa");
        write_file(&source, "b.jpg", b"bbb");
        let dest = root.join("Events");
        let cancel = Arc::new(AtomicBool::new(false));
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        sink.cancel_after_item = Some((1, cancel.clone()));
        let result = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(result.exit_code(), 130);
        assert_eq!(result.summary.status, RunStatus::Interrupted);
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.transferred), (1, 1));
        assert_eq!(sink.items.len(), 1);
        assert!(matches!(
            sink.items[0].status,
            ItemStatus::Transferred { .. }
        ));
        let dated = dest.join("2012").join("09_Sep").join("2012-09-09");
        assert_eq!(fs::read_dir(&dated).unwrap().count(), 1);
    }

    #[test]
    fn report_write_failure_stops_processing() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let source = root.join("card");
        write_file(&source, "a.jpg", b"aaa");
        write_file(&source, "b.jpg", b"bbb");
        let dest = root.join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, true);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        sink.fail_item_call = Some(1);
        let cancel = AtomicBool::new(false);
        let result = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(result.exit_code(), 1);
        assert_eq!(result.summary.status, RunStatus::PartialError);
        let err = result.report_write_error.as_deref().unwrap();
        assert!(err.contains("simulated"), "unexpected: {err}");
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.would_transfer, c.run_errors), (1, 1, 1));
        assert!(c.arithmetic_valid());
        assert!(sink.items.is_empty());
    }

    #[test]
    fn setup_error_with_failing_sink_counts_two_run_errors() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("notdir"), b"x").unwrap();
        let prepared = PreparedRun {
            source_root: root.join("src"),
            destination_root: root.join("notdir"),
            dry_run: false,
            verify_duplicates: false,
            clean_source_duplicates: false,
            reclassify: false,
            inplace: false,
            skip_bursts: true,
            rebuild_index: false,
            log_file: None,
            log_level: LogLevel::Info,
            missing_date: MissingDatePolicy::Skip,
            mode: OperationMode::Copy,
            template: default_template(),
            burst_window_seconds: 2.0,
            burst_threshold: 12,
            best_shot_mode: BestShotMode::Basic,
            best_shot_profile: BestShotProfile::Auto,
        };
        let provider = TestProvider::with_date(None);
        let mut sink = FailingSink;
        let cancel = AtomicBool::new(false);
        let result = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(result.exit_code(), 1);
        assert_eq!(result.summary.status, RunStatus::PartialError);
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.run_errors), (0, 2));
        assert!(result.report_write_error.is_some());
    }
}

#[cfg(test)]
mod tests_run_errors {
    use super::tests_support::*;
    use super::*;
    use crate::index::{ensure_state_dir, index_path, state_dir};
    use crate::report::{ItemStatus, RunStatus};
    use crate::test_support::{unreadable_dir, RestoreGuard};
    use std::fs;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// tempdir root with `root/card/a.jpg` (b"hi") and a created `root/Events`.
    fn scenario() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempdir().unwrap();
        let (source, dest) = (dir.path().join("card"), dir.path().join("Events"));
        write_file(&source, "a.jpg", b"hi");
        fs::create_dir(&dest).unwrap();
        (dir, source, dest)
    }

    /// Prepare `opts` with `provider`, execute, and return the result with its sink.
    fn run(opts: &RunOptions, provider: &TestProvider) -> (RunResult, CollectSink) {
        let prepared = prepared(opts, provider);
        let cancel = AtomicBool::new(false);
        let mut sink = CollectSink::new();
        let result = execute(&prepared, provider, &mut sink, &cancel);
        (result, sink)
    }

    fn locked_dir(parent: &Path, name: &str, file: &str) -> (PathBuf, RestoreGuard) {
        let dir = parent.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(file), b"h").unwrap();
        let guard = unreadable_dir(&dir);
        (dir, guard)
    }

    fn state_names(dest: &Path) -> Vec<String> {
        fs::read_dir(state_dir(dest))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    fn assert_single_error(sink: &CollectSink, code: &str) {
        assert_eq!(sink.run_errors.len(), 1);
        assert_eq!(sink.run_errors[0].code, code);
    }

    #[test]
    fn corrupt_index_fails_and_rebuild_recovers() {
        let (_dir, source, dest) = scenario();
        ensure_state_dir(&dest).unwrap();
        fs::write(index_path(&dest), b"garbage").unwrap();
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let (result, sink) = run(&opts, &provider);
        assert_eq!(result.exit_code(), 1);
        assert_eq!(result.summary.status, RunStatus::PartialError);
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.run_errors), (0, 0, 1));
        assert_single_error(&sink, "INDEX_CORRUPT");
        assert!(!dest.join("2012").exists());
        let mut opts2 = opts.clone();
        opts2.rebuild_index = true;
        let (result2, _sink2) = run(&opts2, &provider);
        assert_eq!(
            (result2.exit_code(), result2.summary.status),
            (0, RunStatus::Completed)
        );
        let c2 = &result2.summary.counters;
        assert_eq!((c2.scanned, c2.transferred, c2.run_errors), (1, 1, 0));
        assert_eq!(
            state_names(&dest)
                .iter()
                .filter(|n| n.starts_with("index.sqlite3.corrupt."))
                .count(),
            1
        );
    }

    #[test]
    fn dry_run_corrupt_index_fails_or_rebuilds_in_memory() {
        let (_dir, source, dest) = scenario();
        ensure_state_dir(&dest).unwrap();
        fs::write(index_path(&dest), b"garbage").unwrap();
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, true);
        let (result, sink) = run(&opts, &provider);
        assert_eq!(result.exit_code(), 1);
        assert_eq!(result.summary.counters.run_errors, 1);
        assert_single_error(&sink, "INDEX_CORRUPT");
        assert_eq!(fs::read(index_path(&dest)).unwrap(), b"garbage");
        let mut opts2 = opts.clone();
        opts2.rebuild_index = true;
        let (result2, _sink2) = run(&opts2, &provider);
        assert_eq!(
            (result2.exit_code(), result2.summary.status),
            (0, RunStatus::Completed)
        );
        let c2 = &result2.summary.counters;
        assert_eq!((c2.would_transfer, c2.transferred), (1, 0));
        assert_eq!(fs::read(index_path(&dest)).unwrap(), b"garbage");
        assert_eq!(state_names(&dest), vec!["index.sqlite3"]);
    }

    #[test]
    fn destination_inventory_incomplete_aborts() {
        let (_dir, source, dest) = scenario();
        let (_locked, guard) = locked_dir(&dest, "locked", "x.jpg");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let (result, sink) = run(&opts, &provider);
        drop(guard);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.run_errors), (0, 0, 1));
        assert_single_error(&sink, "DESTINATION_INVENTORY_INCOMPLETE");
        assert!(!dest.join("2012").exists());
    }

    #[test]
    fn source_traversal_error_continues_with_reachable_files() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "ok.jpg", b"ok");
        let (_locked, guard) = locked_dir(&source, "locked", "hidden.jpg");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let (result, sink) = run(&opts, &provider);
        drop(guard);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!(
            (c.scanned, c.transferred, c.failed, c.run_errors),
            (1, 1, 0, 1)
        );
        assert_eq!(sink.items.len(), 1);
        assert_eq!(sink.items[0].source, PathBuf::from("ok.jpg"));
        assert!(matches!(
            sink.items[0].status,
            ItemStatus::Transferred { .. }
        ));
        assert_single_error(&sink, "SOURCE_TRAVERSAL_ERROR");
    }
}

#[cfg(test)]
mod tests_media_edges {
    use super::tests_support::*;
    use super::*;
    use crate::config::MissingDatePolicy;
    use crate::metadata::{DateProvenance, MetadataError, RawMetadata};
    use crate::report::{ItemStatus, RunStatus};
    use crate::template::NameTemplate;
    use crate::test_support::symlink_dir;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    fn run(
        opts: &RunOptions,
        provider: &TestProvider,
        cancel: &AtomicBool,
    ) -> (RunResult, CollectSink) {
        let prepared = prepared(opts, provider);
        let mut sink = CollectSink::new();
        (execute(&prepared, provider, &mut sink, cancel), sink)
    }

    #[test]
    fn missing_date_policy_skip_then_mtime_utc() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.png", b"aa");
        write_file(&source, "b.jpg", b"bb");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(None);
        let opts = options(&source, &dest, false);
        let cancel = AtomicBool::new(false);
        let (result, sink) = run(&opts, &provider, &cancel);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.missing_date, c.transferred), (2, 2, 0));
        assert_eq!(sink.items.len(), 2);
        assert!(sink
            .items
            .iter()
            .all(|r| r.status == ItemStatus::MissingDate));
        assert!(!dest.join("2012").exists());
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1347176171); // 2012-09-09 07:36:11 UTC
        for name in ["a.png", "b.jpg"] {
            std::fs::File::options()
                .write(true)
                .open(source.join(name))
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(mtime))
                .unwrap();
        }
        let mut opts2 = opts.clone();
        opts2.missing_date = MissingDatePolicy::MtimeUtc;
        // Both files share one mtime second and folder, which the burst
        // logic would collapse; disable burst skipping so the test keeps
        // exercising the mtime date policy.
        opts2.skip_bursts = false;
        let (result2, sink2) = run(&opts2, &provider, &cancel);
        assert_eq!(
            (result2.exit_code(), result2.summary.status),
            (0, RunStatus::Completed)
        );
        let c2 = &result2.summary.counters;
        assert_eq!((c2.scanned, c2.transferred, c2.missing_date), (2, 2, 0));
        assert_eq!(
            sink2.items[0].status,
            ItemStatus::Transferred {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.png".into(),
                provenance: DateProvenance::MtimeUtc
            }
        );
        assert_eq!(
            sink2.items[1].status,
            ItemStatus::Transferred {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg".into(),
                provenance: DateProvenance::MtimeUtc
            }
        );
    }

    #[test]
    fn provider_failure_and_invalid_media() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        write_file(&source, "b.jpg", b"bb");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == "a.jpg" {
                    Err(MetadataError::ProviderFailed {
                        path: p.display().to_string(),
                        message: "boom".into(),
                    })
                } else {
                    Ok(RawMetadata {
                        file_type: Some("TXT".into()),
                        ..Default::default()
                    })
                }
            }));
        let opts = options(&source, &dest, false);
        let cancel = AtomicBool::new(false);
        let (result, sink) = run(&opts, &provider, &cancel);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!(
            (c.scanned, c.failed, c.transferred, c.run_errors),
            (2, 2, 0, 0)
        );
        assert_eq!(sink.items.len(), 2);
        assert!(
            matches!(&sink.items[0], ItemRecord { source, status: ItemStatus::Failed { code, .. }, .. } if source == Path::new("a.jpg") && code == "METADATA_FAILED")
        );
        assert!(
            matches!(&sink.items[1], ItemRecord { source, status: ItemStatus::Failed { code, .. }, .. } if source == Path::new("b.jpg") && code == "INVALID_MEDIA")
        );
    }

    #[test]
    fn render_too_long_is_item_error() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let mut opts = options(&source, &dest, false);
        opts.template = NameTemplate::new(&"a".repeat(256), ".{ext}").unwrap();
        let cancel = AtomicBool::new(false);
        let (result, sink) = run(&opts, &provider, &cancel);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed), (1, 1));
        assert!(
            matches!(&sink.items[0].status, ItemStatus::Failed { code, .. } if code == "TARGET_PATH_TOO_LONG")
        );
        assert!(!dest.join("2012").exists());
    }

    #[test]
    fn unsafe_parent_symlink_fails_in_real_and_dry_run() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        fs::create_dir_all(dest.join("real")).unwrap();
        symlink_dir(&dest.join("real"), &dest.join("2012"));
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let cancel = AtomicBool::new(false);
        let (result, sink) = run(&opts, &provider, &cancel);
        assert_eq!(result.exit_code(), 1);
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed, c.transferred), (1, 1, 0));
        assert!(
            matches!(&sink.items[0].status, ItemStatus::Failed { code, .. } if code == "UNSAFE_TARGET_PARENT")
        );
        assert_eq!(fs::read_dir(dest.join("real")).unwrap().count(), 0);
        let mut opts2 = opts.clone();
        opts2.dry_run = true;
        let (result2, sink2) = run(&opts2, &provider, &cancel);
        assert_eq!(result2.exit_code(), 1);
        let c2 = &result2.summary.counters;
        assert_eq!((c2.scanned, c2.failed, c2.would_transfer), (1, 1, 0));
        assert!(
            matches!(&sink2.items[0].status, ItemStatus::Failed { code, .. } if code == "UNSAFE_TARGET_PARENT")
        );
    }

    #[test]
    fn source_mutated_during_metadata_is_detected() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"orig");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let _ = std::fs::write(p, b"mutated-content");
                Ok(raw_for(p, Some("2012:09:09 07:36:11")))
            }));
        let opts = options(&source, &dest, false);
        let cancel = AtomicBool::new(false);
        let (result, sink) = run(&opts, &provider, &cancel);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed, c.transferred), (1, 1, 0));
        assert!(
            matches!(&sink.items[0].status, ItemStatus::Failed { code, .. } if code == "SOURCE_CHANGED")
        );
        assert!(!dest.join("2012").exists());
    }
}

#[cfg(test)]
mod tests_index_update {
    use super::tests_support::*;
    use super::*;
    use crate::index::{ensure_state_dir, index_path};
    use crate::report::{ItemStatus, RunStatus};
    use rusqlite::Connection;
    use std::fs;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// Recursively assert no file under `dir` is a leftover staging file.
    fn assert_no_stage_files(dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                assert_no_stage_files(&path);
            } else {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                assert!(
                    !name.starts_with(".pixmov-stage-"),
                    "leftover stage: {name}"
                );
            }
        }
    }

    #[test]
    fn index_update_failure_after_publication_preserves_media_and_recovers() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"abc");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        fs::create_dir(&dest).unwrap();
        ensure_state_dir(&dest).unwrap();
        let init = Index::open_persistent(&dest, false).unwrap();
        drop(init);

        // Fail the index update for exactly the rendered target path.
        let target_rel = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        let hex = target_rel
            .as_bytes()
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect::<String>();
        let raw = Connection::open(index_path(&dest)).unwrap();
        raw.execute_batch(&format!(
            "CREATE TRIGGER fail_pub BEFORE INSERT ON media_files \
             WHEN NEW.relative_path = X'{hex}' \
             BEGIN SELECT RAISE(ABORT,'simulated index failure'); END;"
        ))
        .unwrap();
        drop(raw);

        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let cancel = AtomicBool::new(false);
        let mut sink = CollectSink::new();
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(res.exit_code(), 1);
        assert_eq!(res.summary.status, RunStatus::PartialError);
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bytes_transferred), (1, 1, 3));
        assert_eq!((c.run_errors, c.failed), (1, 0));
        assert_eq!(sink.items.len(), 1);
        assert!(matches!(
            &sink.items[0].status,
            ItemStatus::Transferred { target, .. } if target == target_rel
        ));
        assert_eq!(sink.run_errors.len(), 1);
        assert_eq!(sink.run_errors[0].code, "INDEX_UPDATE_FAILED");
        let published = dest.join(target_rel);
        assert_eq!(fs::read(&published).unwrap(), b"abc");
        assert_no_stage_files(&dest);

        // Recovery: drop the trigger; the rerun sees the published file as a duplicate.
        let raw2 = Connection::open(index_path(&dest)).unwrap();
        raw2.execute_batch("DROP TRIGGER fail_pub;").unwrap();
        drop(raw2);
        let mut sink2 = CollectSink::new();
        let res2 = execute(&prepared, &provider, &mut sink2, &cancel);
        assert_eq!(res2.exit_code(), 0);
        assert_eq!(res2.summary.status, RunStatus::Completed);
        let c2 = &res2.summary.counters;
        assert_eq!((c2.scanned, c2.transferred, c2.duplicates), (1, 0, 1));
        assert_eq!(c2.run_errors, 0);
        assert_eq!(sink2.items.len(), 1);
        assert!(matches!(
            &sink2.items[0].status,
            ItemStatus::Duplicate { existing } if existing == target_rel
        ));
        assert_eq!(fs::read(&published).unwrap(), b"abc");
    }
}

#[cfg(test)]
mod tests_burst_enhanced {
    use super::tests_support::*;
    use super::*;
    use crate::burst::{Quality, VisualFeatures};
    use crate::metadata::{DateProvenance, MetadataError, RawMetadata};
    use crate::report::{ItemStatus, RunStatus};
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// Collect regular files under `dir`, skipping the index state directory.
    fn media_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().unwrap() != crate::index::STATE_DIR_NAME {
                    media_files(&path, out);
                }
            } else {
                out.push(path);
            }
        }
    }

    /// Fixture visual features by photo name. `a2` is sharp and 3 bits from
    /// `a1`'s hash (joins its cluster); `a3` is 13 bits from the `a1` anchor
    /// (over the threshold of 12, so it starts its own cluster).
    fn photo_feat(p: &Path) -> Option<VisualFeatures> {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let (hash, score) = match name {
            "a1.jpg" => (0x0, 1.0),
            "a2.jpg" => (0x7, 5.0),
            "a3.jpg" => (0x1FFF, 2.0),
            "a4.jpg" => (0x0, 1.0),
            "a5.jpg" => (0x0, 1.0),
            _ => (0, 0.0),
        };
        Some(VisualFeatures {
            hash,
            quality: Quality {
                sharpness: score,
                exposure: 1.0,
                resolution: 100,
                score,
            },
        })
    }

    #[test]
    fn explicit_burst_groups_and_keeps_best_quality_with_persisted_features() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/p1.jpg", b"one");
        write_file(&source, "b/p2.jpg", b"two");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name == "p1.jpg" {
                    "2012:09:09 07:36:11"
                } else {
                    "2012:09:09 08:00:00"
                };
                let mut raw = raw_for(p, Some(date));
                raw.burst_id_google = Some("BURST-1".into());
                Ok(raw)
            }))
            .with_visual(|p: &Path| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == "p2.jpg" {
                    Some(feat(0xdead, 5.0))
                } else {
                    Some(feat(0xbeef, 1.0))
                }
            });
        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (2, 1, 1));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert_eq!(c.bytes_transferred, 3);
        assert!(c.arithmetic_valid());

        let kept = "2012/09_Sep/2012-09-09/2012-09-09 08.00.00.jpg";
        assert_eq!(sink.items.len(), 2);
        assert_eq!(sink.items[0].source, Path::new("a/p1.jpg"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        assert_eq!(sink.items[1].source, Path::new("b/p2.jpg"));
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Transferred {
                target: kept.into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );

        let mut media = Vec::new();
        media_files(&dest, &mut media);
        assert_eq!(media, vec![dest.join(kept)]);
        assert_eq!(fs::read(dest.join(kept)).unwrap(), b"two");

        let index = Index::open_persistent(&dest, false).unwrap();
        let stored = index.features_for_path(Path::new(kept)).unwrap().unwrap();
        assert_eq!(stored.perceptual_hash, Some(0xdead));
        assert_eq!(
            stored.perceptual_algo,
            Some(crate::burst::PERCEPTUAL_ALGO.to_string())
        );
        assert_eq!(stored.burst_id, Some("BURST-1".into()));
        assert_eq!(stored.relation, Some("burst".into()));
        assert_eq!(stored.quality_score, Some(5.0));
    }

    #[test]
    fn inferred_burst_requires_camera_window_similarity_and_leader_clustering() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let dest = dir.path().join("Events");
        write_file(&source, "a/a1.jpg", b"1");
        write_file(&source, "a/a2.jpg", b"2");
        write_file(&source, "a/a3.jpg", b"3");
        write_file(&source, "a/a4.jpg", b"4");
        write_file(&source, "a/a5.jpg", b"5");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name == "a4.jpg" {
                    "2012:09:09 07:36:20"
                } else if name == "a3.jpg" {
                    "2012:09:09 07:36:12"
                } else {
                    "2012:09:09 07:36:11"
                };
                let mut raw = raw_for(p, Some(date));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some(if name == "a5.jpg" { "ModelY" } else { "ModelX" }.into());
                Ok(raw)
            }))
            .with_visual(photo_feat);
        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (5, 4, 1));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert_eq!(c.bytes_transferred, 4);
        assert!(c.arithmetic_valid());

        // a2 (score 5.0) keeps the {a1, a2} pair; a3 is 13 bits from the a1
        // anchor (over threshold); a4 is outside the window; a5's model differs.
        let dir = "2012/09_Sep/2012-09-09";
        let kept = format!("{dir}/2012-09-09 07.36.11.jpg");
        assert_eq!(sink.items.len(), 5);
        assert_eq!(sink.items[0].source, Path::new("a/a1.jpg"));
        assert_eq!(sink.items[1].source, Path::new("a/a2.jpg"));
        assert_eq!(sink.items[2].source, Path::new("a/a3.jpg"));
        assert_eq!(sink.items[3].source, Path::new("a/a4.jpg"));
        assert_eq!(sink.items[4].source, Path::new("a/a5.jpg"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Burst {
                kept: kept.clone().into()
            }
        );
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Transferred {
                target: kept.into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert_eq!(
            sink.items[2].status,
            ItemStatus::Transferred {
                target: format!("{dir}/2012-09-09 07.36.12.jpg").into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert_eq!(
            sink.items[3].status,
            ItemStatus::Transferred {
                target: format!("{dir}/2012-09-09 07.36.20.jpg").into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        let ItemStatus::Transferred { target, .. } = &sink.items[4].status else {
            panic!("unexpected a5 status: {:?}", sink.items[4].status)
        };
        assert!(target.ends_with("2012-09-09 07.36.11__2.jpg"), "{target:?}");

        let mut media = Vec::new();
        media_files(&dest, &mut media);
        assert_eq!(media.len(), 4);
    }

    #[test]
    fn mtime_fallback_visual_matches_are_similar_not_burst() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let m1 = write_file(&source, "a/m1.jpg", b"1");
        let m2 = write_file(&source, "a/m2.jpg", b"2");
        let dest = dir.path().join("Events");
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_347_176_171);
        for p in [&m1, &m2] {
            let f = std::fs::File::options().write(true).open(p).unwrap();
            f.set_times(std::fs::FileTimes::new().set_modified(mtime))
                .unwrap();
        }
        let provider = TestProvider::with_date(None).with_visual(|p: &Path| {
            match p.file_name().and_then(|n| n.to_str()).unwrap_or("") {
                "m1.jpg" => Some(feat(0, 5.0)),
                "m2.jpg" => Some(feat(1, 1.0)),
                _ => None,
            }
        });
        let mut opts = options(&source, &dest, false);
        opts.missing_date = crate::config::MissingDatePolicy::MtimeUtc;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!(
            (c.scanned, c.transferred, c.similars, c.bursts),
            (2, 1, 1, 0)
        );
        assert_eq!((c.failed, c.run_errors, c.bytes_transferred), (0, 0, 1));
        assert!(c.arithmetic_valid());
        let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        assert_eq!(sink.items.len(), 2);
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: target.into(),
                provenance: DateProvenance::MtimeUtc
            }
        );
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Similar {
                kept: target.into()
            }
        );
        let index = Index::open_persistent(&dest, false).unwrap();
        let stored = index.features_for_path(Path::new(target)).unwrap().unwrap();
        assert_eq!(stored.relation, Some("similar".into()));
        assert_eq!(stored.perceptual_hash, Some(0));
        assert_eq!(stored.quality_score, Some(5.0));
    }

    #[test]
    fn duplicates_take_precedence_and_skip_bursts_false_imports_all() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/d1.jpg", b"same");
        write_file(&source, "a/d2.jpg", b"same");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()))
            .with_visual(|_| Some(feat(7, 1.0)));
        let prep = prepared(&options(&source, &dest, false), &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prep, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!(
            (c.scanned, c.transferred, c.duplicates, c.bursts),
            (2, 1, 1, 0)
        );
        let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        assert_eq!(sink.items.len(), 2);
        let prov = DateProvenance::ExifOriginal;
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: target.into(),
                provenance: prov
            }
        );
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Duplicate {
                existing: target.into()
            }
        );

        let dir2 = tempdir().unwrap();
        let source2 = dir2.path().join("card");
        write_file(&source2, "a/s1.jpg", b"1");
        write_file(&source2, "a/s2.jpg", b"2");
        let dest2 = dir2.path().join("Events");
        let provider2 = TestProvider::with_date(Some("2012:09:09 07:36:11".into()))
            .with_visual(|_| Some(feat(7, 1.0)));
        let mut opts2 = options(&source2, &dest2, false);
        opts2.skip_bursts = false;
        let prep2 = prepared(&opts2, &provider2);
        let mut sink2 = CollectSink::new();
        let res2 = execute(&prep2, &provider2, &mut sink2, &cancel);
        assert_eq!(
            (res2.exit_code(), res2.summary.status),
            (0, RunStatus::Completed)
        );
        let c2 = &res2.summary.counters;
        assert_eq!((c2.scanned, c2.transferred, c2.bursts), (2, 2, 0));
        assert_eq!(sink2.items.len(), 2);
        assert_eq!(
            sink2.items[0].status,
            ItemStatus::Transferred {
                target: target.into(),
                provenance: prov
            }
        );
        assert_eq!(
            sink2.items[1].status,
            ItemStatus::Transferred {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg".into(),
                provenance: prov
            }
        );
    }

    #[test]
    fn inferred_burst_reruns_are_idempotent() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/p1.jpg", b"1");
        write_file(&source, "a/p2.jpg", b"2");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let mut raw = raw_for(p, Some("2012:09:09 07:36:11"));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some("ModelX".into());
                Ok(raw)
            }))
            .with_visual(|p: &Path| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                Some(feat(0, if name == "p1.jpg" { 1.0 } else { 5.0 }))
            });
        let prepared = prepared(&options(&source, &dest, false), &provider);
        let cancel = AtomicBool::new(false);
        let kept = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        // Run 1: fresh destination; p2 (score 5.0) keeps the inferred burst.
        let mut sink = CollectSink::new();
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!(
            (
                c.scanned,
                c.transferred,
                c.bursts,
                c.duplicates,
                c.bytes_transferred
            ),
            (2, 1, 1, 0, 1)
        );
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Transferred {
                target: kept.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        let mut media = Vec::new();
        media_files(&dest, &mut media);
        assert_eq!(media, vec![dest.join(kept)]);
        // Runs 2-3: p1 resolves against the existing anchor, p2 is a duplicate.
        for _ in 0..2 {
            let mut sink2 = CollectSink::new();
            let res2 = execute(&prepared, &provider, &mut sink2, &cancel);
            assert_eq!(
                (res2.exit_code(), res2.summary.status),
                (0, RunStatus::Completed)
            );
            let c2 = &res2.summary.counters;
            assert_eq!(
                (c2.scanned, c2.transferred, c2.would_transfer, c2.bursts),
                (2, 0, 0, 1)
            );
            assert_eq!(
                (
                    c2.duplicates,
                    c2.bytes_transferred,
                    c2.failed,
                    c2.run_errors
                ),
                (1, 0, 0, 0)
            );
            assert_eq!(
                sink2.items[0].status,
                ItemStatus::Burst { kept: kept.into() }
            );
            assert_eq!(
                sink2.items[1].status,
                ItemStatus::Duplicate {
                    existing: kept.into()
                }
            );
            let mut media2 = Vec::new();
            media_files(&dest, &mut media2);
            assert_eq!(media2, vec![dest.join(kept)]);
        }
    }

    #[test]
    fn explicit_anchor_backfill_and_similar_rerun_idempotent() {
        // Part A: explicit burst ids; legacy anchor rows missing metadata.
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/p1.jpg", b"1");
        write_file(&source, "b/p2.jpg", b"2");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name == "p1.jpg" {
                    "2012:09:09 07:36:11"
                } else {
                    "2012:09:09 08:00:00"
                };
                let mut raw = raw_for(p, Some(date));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some("ModelX".into());
                raw.camera_serial = Some("SERIAL1".into());
                raw.burst_id_google = Some("ID-1".into());
                Ok(raw)
            }))
            .with_visual(|p: &Path| {
                let sharp = p.file_name().and_then(|n| n.to_str()) == Some("p2.jpg");
                Some(feat(
                    if sharp { 2 } else { 1 },
                    if sharp { 5.0 } else { 1.0 },
                ))
            });
        let prep = prepared(&options(&source, &dest, false), &provider);
        let cancel = AtomicBool::new(false);
        let kept = "2012/09_Sep/2012-09-09/2012-09-09 08.00.00.jpg";
        // Run 1: p2 (score 5.0) keeps the explicit burst group.
        let mut sink = CollectSink::new();
        let res = execute(&prep, &provider, &mut sink, &cancel);
        let c = &res.summary.counters;
        assert_eq!(
            (res.exit_code(), c.scanned, c.transferred, c.bursts),
            (0, 2, 1, 1)
        );
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        assert!(
            matches!(&sink.items[1].status, ItemStatus::Transferred { target, .. } if target == kept)
        );
        // Simulate legacy v2 anchor rows missing capture/camera metadata.
        let conn = rusqlite::Connection::open(crate::index::index_path(&dest)).unwrap();
        conn.execute_batch(
            "UPDATE media_files SET capture_time = NULL, camera_make = NULL, \
                            camera_model = NULL, camera_serial = NULL;",
        )
        .unwrap();
        drop(conn);
        // Run 2: the anchor is backfilled from the destination file.
        let mut sink2 = CollectSink::new();
        let res2 = execute(&prep, &provider, &mut sink2, &cancel);
        let c2 = &res2.summary.counters;
        assert_eq!(
            (res2.exit_code(), c2.transferred, c2.duplicates, c2.bursts),
            (0, 0, 1, 1)
        );
        assert_eq!(
            sink2.items[0].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        assert_eq!(
            sink2.items[1].status,
            ItemStatus::Duplicate {
                existing: kept.into()
            }
        );
        let mut media = Vec::new();
        media_files(&dest, &mut media);
        assert_eq!(media, vec![dest.join(kept)]);
        let index = Index::open_persistent(&dest, false).unwrap();
        let stored = index.features_for_path(Path::new(kept)).unwrap().unwrap();
        assert!(stored
            .capture_time
            .as_deref()
            .is_some_and(|s| !s.is_empty()));
        assert_eq!(stored.camera_make.as_deref(), Some("Cam"));
        assert_eq!(stored.camera_model.as_deref(), Some("ModelX"));
        assert_eq!(stored.camera_serial.as_deref(), Some("SERIAL1"));
        // Part B: mtime-dated similar frames stay idempotent across reruns.
        let dir2 = tempdir().unwrap();
        let source2 = dir2.path().join("card");
        let m1 = write_file(&source2, "a/m1.jpg", b"1");
        let m2 = write_file(&source2, "a/m2.jpg", b"2");
        let dest2 = dir2.path().join("Events");
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_347_176_171);
        for p in [&m1, &m2] {
            let f = std::fs::File::options().write(true).open(p).unwrap();
            f.set_times(std::fs::FileTimes::new().set_modified(mtime))
                .unwrap();
        }
        let provider2 = TestProvider::with_date(None).with_visual(|p: &Path| {
            match p.file_name().and_then(|n| n.to_str()).unwrap_or("") {
                "m1.jpg" => Some(feat(0, 5.0)),
                "m2.jpg" => Some(feat(1, 1.0)),
                _ => None,
            }
        });
        let mut opts2 = options(&source2, &dest2, false);
        opts2.missing_date = crate::config::MissingDatePolicy::MtimeUtc;
        let prepared2 = prepared(&opts2, &provider2);
        let target2 = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        let mut sink3 = CollectSink::new();
        let res3 = execute(&prepared2, &provider2, &mut sink3, &cancel);
        let c3 = &res3.summary.counters;
        assert_eq!(
            (res3.exit_code(), c3.transferred, c3.similars, c3.bursts),
            (0, 1, 1, 0)
        );
        assert_eq!(
            sink3.items[0].status,
            ItemStatus::Transferred {
                target: target2.into(),
                provenance: DateProvenance::MtimeUtc
            }
        );
        assert_eq!(
            sink3.items[1].status,
            ItemStatus::Similar {
                kept: target2.into()
            }
        );
        // Rerun: m1 is a duplicate, m2 resolves against the existing anchor.
        let mut sink4 = CollectSink::new();
        let res4 = execute(&prepared2, &provider2, &mut sink4, &cancel);
        let c4 = &res4.summary.counters;
        assert_eq!(
            (
                res4.exit_code(),
                c4.transferred,
                c4.duplicates,
                c4.similars,
                c4.bursts
            ),
            (0, 0, 1, 1, 0)
        );
        assert_eq!(
            sink4.items[0].status,
            ItemStatus::Duplicate {
                existing: target2.into()
            }
        );
        assert_eq!(
            sink4.items[1].status,
            ItemStatus::Similar {
                kept: target2.into()
            }
        );
        let mut media2 = Vec::new();
        media_files(&dest2, &mut media2);
        assert_eq!(media2, vec![dest2.join(target2)]);
    }

    #[test]
    fn rerun_matches_chain_member_via_cluster_anchor_hash() {
        // Regression: the cluster anchor (a1, hash 0) differs visually from the
        // kept frame (a2, hash 0xFFF); reruns must match members via the anchor.
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/a1.jpg", b"1");
        write_file(&source, "a/a2.jpg", b"2");
        write_file(&source, "a/a3.jpg", b"3");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = match name {
                    "a1.jpg" => "2012:09:09 07:36:10",
                    "a2.jpg" => "2012:09:09 07:36:11",
                    _ => "2012:09:09 07:36:12",
                };
                let mut raw = raw_for(p, Some(date));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some("ModelX".into());
                Ok(raw)
            }))
            .with_visual(|p: &Path| {
                match p.file_name().and_then(|n| n.to_str()).unwrap_or("") {
                    "a1.jpg" => Some(feat(0x0, 1.0)),
                    "a2.jpg" => Some(feat(0xFFF, 5.0)),
                    "a3.jpg" => Some(feat(0xFFF000, 1.0)),
                    _ => None,
                }
            });
        let prepared = prepared(&options(&source, &dest, false), &provider);
        let cancel = AtomicBool::new(false);
        // Run 1: a2/a3 are 12 bits from the a1 anchor within the 2s window; a2 (5.0) keeps.
        let mut sink = CollectSink::new();
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!(
            (
                c.scanned,
                c.transferred,
                c.bursts,
                c.duplicates,
                c.bytes_transferred
            ),
            (3, 1, 2, 0, 1)
        );
        let kept = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        sink.items.sort_by(|a, b| a.source.cmp(&b.source));
        assert_eq!(sink.items.len(), 3);
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Transferred {
                target: kept.into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert_eq!(
            sink.items[2].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        let mut media = Vec::new();
        media_files(&dest, &mut media);
        assert_eq!(media, vec![dest.join(kept)]);
        let index = Index::open_persistent(&dest, false).unwrap();
        let stored = index.features_for_path(Path::new(kept)).unwrap().unwrap();
        assert_eq!(stored.perceptual_hash, Some(0xFFF));
        assert_eq!(stored.anchor_hash, Some(0));
        assert_eq!(stored.relation, Some("burst".into()));
        // Run 2: a2 resolves as a duplicate against the persisted anchor hash.
        let mut sink2 = CollectSink::new();
        let res2 = execute(&prepared, &provider, &mut sink2, &cancel);
        assert_eq!(
            (res2.exit_code(), res2.summary.status),
            (0, RunStatus::Completed)
        );
        let c2 = &res2.summary.counters;
        assert_eq!(
            (c2.scanned, c2.transferred, c2.would_transfer, c2.bursts),
            (3, 0, 0, 2)
        );
        assert_eq!(
            (
                c2.duplicates,
                c2.bytes_transferred,
                c2.failed,
                c2.run_errors
            ),
            (1, 0, 0, 0)
        );
        sink2.items.sort_by(|a, b| a.source.cmp(&b.source));
        assert_eq!(
            sink2.items[0].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        assert_eq!(
            sink2.items[1].status,
            ItemStatus::Duplicate {
                existing: kept.into()
            }
        );
        assert_eq!(
            sink2.items[2].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        let mut media2 = Vec::new();
        media_files(&dest, &mut media2);
        assert_eq!(media2, vec![dest.join(kept)]);
    }

    #[test]
    fn rerun_matches_ten_frame_cluster_via_anchor_hash() {
        // Ten frames chain onto the a01 anchor (12 bits each, within 0.9s);
        // a02 (score 5.0) keeps, so reruns must match via the anchor hash.
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        for i in 1..=10 {
            write_file(
                &source,
                &format!("a/a{i:02}.jpg"),
                format!("{}", i).as_bytes(),
            );
        }
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let stem = name.trim_end_matches(".jpg").trim_start_matches('a');
                let i: usize = stem.parse().unwrap();
                let mut raw = raw_for(p, Some("2012:09:09 07:36:10"));
                raw.subsec_time_original = Some(format!("{}", i - 1));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some("ModelX".into());
                Ok(raw)
            }))
            .with_visual(|p: &Path| {
                match p.file_name().and_then(|n| n.to_str()).unwrap_or("") {
                    "a01.jpg" => Some(feat(0x0, 1.0)),
                    "a02.jpg" => Some(feat(0xFFF, 5.0)),
                    _ => Some(feat(0xFFF000, 1.0)),
                }
            });
        let prepared = prepared(&options(&source, &dest, false), &provider);
        let cancel = AtomicBool::new(false);
        let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.10.jpg";
        // Run 1: the {a01..a10} cluster forms around a01; a02 keeps the frame.
        let mut sink = CollectSink::new();
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!(
            (
                c.scanned,
                c.transferred,
                c.bursts,
                c.duplicates,
                c.bytes_transferred
            ),
            (10, 1, 9, 0, 1)
        );
        assert_eq!(sink.items.len(), 10);
        let burst = ItemStatus::Burst {
            kept: target.into(),
        };
        let transferred = ItemStatus::Transferred {
            target: target.into(),
            provenance: DateProvenance::ExifOriginal,
        };
        assert_eq!(
            sink.items
                .iter()
                .filter(|r| r.status == transferred)
                .count(),
            1
        );
        assert!(sink
            .items
            .iter()
            .all(|r| r.status == burst || r.status == transferred));
        let mut media = Vec::new();
        media_files(&dest, &mut media);
        assert_eq!(media, vec![dest.join(target)]);
        let index = Index::open_persistent(&dest, false).unwrap();
        let stored = index.features_for_path(Path::new(target)).unwrap().unwrap();
        assert_eq!(stored.perceptual_hash, Some(0xFFF));
        assert_eq!(stored.anchor_hash, Some(0));
        assert_eq!(stored.relation, Some("burst".into()));
        // Run 2: a02 resolves as a duplicate against the persisted anchor hash.
        let mut sink2 = CollectSink::new();
        let res2 = execute(&prepared, &provider, &mut sink2, &cancel);
        assert_eq!(
            (res2.exit_code(), res2.summary.status),
            (0, RunStatus::Completed)
        );
        let c2 = &res2.summary.counters;
        assert_eq!((c2.scanned, c2.transferred, c2.bursts), (10, 0, 9));
        assert_eq!(
            (
                c2.duplicates,
                c2.bytes_transferred,
                c2.failed,
                c2.run_errors
            ),
            (1, 0, 0, 0)
        );
        assert_eq!(sink2.items.len(), 10);
        let duplicate = ItemStatus::Duplicate {
            existing: target.into(),
        };
        assert_eq!(
            sink2.items.iter().filter(|r| r.status == duplicate).count(),
            1
        );
        assert!(sink2
            .items
            .iter()
            .all(|r| r.status == burst || r.status == duplicate));
        let mut media2 = Vec::new();
        media_files(&dest, &mut media2);
        assert_eq!(media2, vec![dest.join(target)]);
    }

    #[test]
    fn basic_best_shot_default_selects_sharp_image_and_off_uses_legacy_quality() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let dest_basic = dir.path().join("EventsBasic");
        let dest_off = dir.path().join("EventsOff");
        fs::create_dir_all(source.join("a")).unwrap();

        // Real PNGs: a smooth gradient (soft) and a fine checker (sharp), so
        // the basic technical engine ranks sharp.png above blur.png.
        let blur = image::RgbImage::from_fn(160, 120, |x, y| {
            let v = ((x * 255) / 159 + (y * 255) / 119) / 2;
            image::Rgb([v as u8, v as u8, v as u8])
        });
        blur.save(source.join("a/blur.png")).unwrap();
        let sharp = image::RgbImage::from_fn(160, 120, |x, y| {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            image::Rgb([v, v, v])
        });
        sharp.save(source.join("a/sharp.png")).unwrap();

        // Identical visual features (same dHash and quality score) for both
        // frames: they burst-group together and tie under legacy selection.
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name == "blur.png" {
                    "2012:09:09 07:36:10"
                } else {
                    "2012:09:09 07:36:11"
                };
                let mut raw = raw_for(p, Some(date));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some("ModelX".into());
                Ok(raw)
            }))
            .with_visual(|_| Some(feat(0, 1.0)));

        // Default options: best-shot mode Basic. The sharp checker wins the
        // group and is emitted as the best-shot record.
        let opts = options(&source, &dest_basic, false);
        let prep = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prep, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (2, 1, 1));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert!(c.arithmetic_valid());

        // Items are in source order: blur (Burst) first, sharp (Transferred).
        let kept = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.png";
        assert_eq!(sink.items.len(), 2);
        assert_eq!(sink.items[0].source, Path::new("a/blur.png"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Burst { kept: kept.into() }
        );
        assert_eq!(sink.items[1].source, Path::new("a/sharp.png"));
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Transferred {
                target: kept.into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );

        assert_eq!(sink.best_shots.len(), 1);
        let record = &sink.best_shots[0];
        assert_eq!(record.mode, "basic");
        assert_eq!(record.profile, "auto");
        assert_eq!(record.model_version, crate::bestshot::BASIC_MODEL_VERSION);
        assert_eq!(record.selected_source, Path::new("a/sharp.png"));
        let target_str = record.target.to_string_lossy();
        assert!(target_str.ends_with("07.36.11.png"), "{target_str}");
        assert_eq!(record.ranked.len(), 2);
        assert_eq!(record.ranked[0].source, Path::new("a/sharp.png"));
        assert_eq!(record.ranked[1].source, Path::new("a/blur.png"));
        assert!(record.ranked[0].score > record.ranked[1].score);
        assert!(!record.ranked[0].reasons.is_empty());
        assert!(record.ranked[0]
            .reasons
            .iter()
            .any(|r| r == "top-ranked of 2 frame(s) in group"));

        // Off mode preserves legacy behavior: the quality-score tie keeps the
        // first plan-order frame (blur), and no best-shot record is emitted.
        let mut off_opts = options(&source, &dest_off, false);
        off_opts.best_shot_mode = BestShotMode::Off;
        let prepared_off = prepared(&off_opts, &provider);
        let mut sink_off = CollectSink::new();
        let res = execute(&prepared_off, &provider, &mut sink_off, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (2, 1, 1));
        assert!(sink_off.best_shots.is_empty());
        let legacy_kept = "2012/09_Sep/2012-09-09/2012-09-09 07.36.10.png";
        assert_eq!(sink_off.items.len(), 2);
        assert_eq!(sink_off.items[0].source, Path::new("a/blur.png"));
        assert_eq!(
            sink_off.items[0].status,
            ItemStatus::Transferred {
                target: legacy_kept.into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert_eq!(sink_off.items[1].source, Path::new("a/sharp.png"));
        assert_eq!(
            sink_off.items[1].status,
            ItemStatus::Burst {
                kept: legacy_kept.into()
            }
        );
    }

    #[test]
    fn smart_best_shot_runs_bundled_models_and_falls_back_without_faces() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        fs::create_dir_all(source.join("a")).unwrap();

        // Real PNGs: smooth dark and light gradients with different bytes.
        // Neither frame contains a face, so smart analysis reports a
        // technical fallback for both.
        let dark = image::RgbImage::from_fn(160, 120, |x, y| {
            let v = ((x * 255) / 159 + (y * 255) / 119) / 4; // 0..=127
            image::Rgb([v as u8, v as u8, v as u8])
        });
        dark.save(source.join("a/dark.png")).unwrap();
        let light = image::RgbImage::from_fn(160, 120, |x, y| {
            let v = 128 + ((x * 255) / 159 + (y * 255) / 119) / 4; // 128..=255
            image::Rgb([v as u8, v as u8, v as u8])
        });
        light.save(source.join("a/light.png")).unwrap();
        assert_ne!(
            fs::read(source.join("a/dark.png")).unwrap(),
            fs::read(source.join("a/light.png")).unwrap()
        );

        // Identical visual features (same dHash and quality score) for both
        // frames: they burst-group together.
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name == "dark.png" {
                    "2012:09:09 07:36:10"
                } else {
                    "2012:09:09 07:36:11"
                };
                let mut raw = raw_for(p, Some(date));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some("ModelX".into());
                Ok(raw)
            }))
            .with_visual(|_| Some(feat(0, 1.0)));

        let dest = dir.path().join("Events");
        let mut opts = options(&source, &dest, false);
        opts.best_shot_mode = BestShotMode::Smart;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (2, 1, 1));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));

        // Exactly one frame transfers and the other is a burst member of it.
        // The winner depends on the exposure metrics, so derive the
        // expectations from the emitted items instead of hard-coding it.
        assert_eq!(sink.items.len(), 2);
        let transferred = sink
            .items
            .iter()
            .find(|r| matches!(r.status, ItemStatus::Transferred { .. }))
            .expect("exactly one frame must transfer");
        let ItemStatus::Transferred { target, .. } = &transferred.status else {
            panic!("unexpected transferred status: {:?}", transferred.status)
        };
        let burst = sink
            .items
            .iter()
            .find(|r| matches!(r.status, ItemStatus::Burst { .. }))
            .expect("the other frame must be a burst member");
        let ItemStatus::Burst { kept } = &burst.status else {
            panic!("unexpected burst status: {:?}", burst.status)
        };
        assert_eq!(kept, target);
        assert!(dest.join(target).is_file());

        assert_eq!(sink.best_shots.len(), 1);
        let record = &sink.best_shots[0];
        assert_eq!(record.mode, "smart");
        assert_eq!(record.model_version, crate::smartshot::SMART_MODEL_VERSION);
        assert_eq!(record.selected_source, transferred.source);
        assert_eq!(record.target.as_path(), Path::new(target));
        assert_eq!(record.ranked.len(), 2);
        // Blank/smooth images contain no faces: every ranked frame reports a
        // technical-fallback reason.
        for frame in &record.ranked {
            assert!(
                frame
                    .reasons
                    .iter()
                    .any(|r| r.contains("no faces detected") || r.contains("technical fallback")),
                "unexpected reasons for {}: {:?}",
                frame.source.display(),
                frame.reasons
            );
        }
    }
}

#[cfg(test)]
mod tests_events {
    use super::tests_support::*;
    use super::*;
    use crate::report::{ItemRecord, ItemStatus, RunErrorRecord, RunPhase, RunStatus};
    use std::io;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// An [`EventSink`] recording phases, source-scan totals, planning
    /// progress, item outcomes, and run errors.
    struct RecordingSink {
        phases: Vec<RunPhase>,
        source_scanned: Option<(usize, usize)>,
        planning_progress: Vec<(usize, usize)>,
        items: Vec<ItemRecord>,
        run_errors: Vec<RunErrorRecord>,
    }

    impl RecordingSink {
        fn new() -> Self {
            Self {
                phases: Vec::new(),
                source_scanned: None,
                planning_progress: Vec::new(),
                items: Vec::new(),
                run_errors: Vec::new(),
            }
        }
    }

    impl EventSink for RecordingSink {
        fn on_item(&mut self, record: &ItemRecord) -> io::Result<()> {
            self.items.push(record.clone());
            Ok(())
        }
        fn on_run_error(&mut self, record: &RunErrorRecord) -> io::Result<()> {
            self.run_errors.push(record.clone());
            Ok(())
        }
        fn on_phase(&mut self, phase: RunPhase) -> io::Result<()> {
            self.phases.push(phase);
            Ok(())
        }
        fn on_source_scanned(
            &mut self,
            total_entries: usize,
            photo_entries: usize,
        ) -> io::Result<()> {
            self.source_scanned = Some((total_entries, photo_entries));
            Ok(())
        }
        fn on_planning_progress(&mut self, done: usize, total: usize) -> io::Result<()> {
            self.planning_progress.push((done, total));
            Ok(())
        }
    }

    #[test]
    fn dry_run_emits_phase_and_progress_events() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let dest = dir.path().join("Events");
        write_file(&source, "a/IMG_0001.JPG", &[b'A'; 30]);
        write_file(&source, "b/IMG_0002.jpg", &[b'B'; 40]);
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let mut opts = options(&source, &dest, true);
        opts.skip_bursts = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = RecordingSink::new();
        let cancel = AtomicBool::new(false);
        let result = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(result.summary.status, RunStatus::Completed);
        assert!(result.report_write_error.is_none());
        assert!(sink.run_errors.is_empty());
        // The phases arrive in order, exactly once each.
        assert_eq!(
            sink.phases,
            vec![
                RunPhase::Setup,
                RunPhase::IndexRefresh,
                RunPhase::SourceScan,
                RunPhase::Planning,
                RunPhase::Processing,
                RunPhase::Finishing,
            ]
        );
        // Both source entries are photos.
        assert_eq!(sink.source_scanned, Some((2, 2)));
        // Planning reports the initial and the completed counts.
        assert_eq!(sink.planning_progress.first(), Some(&(0, 2)));
        assert_eq!(sink.planning_progress.last(), Some(&(2, 2)));
        // Both photos were planned as would-transfer items.
        assert_eq!(sink.items.len(), 2);
        assert!(sink
            .items
            .iter()
            .all(|r| matches!(r.status, ItemStatus::WouldTransfer { .. })));
    }
}

#[cfg(test)]
mod tests_move {
    use super::tests_support::*;
    use super::*;
    use crate::metadata::{DateProvenance, MetadataError, RawMetadata};
    use crate::test_support::undeletable_file;
    use std::path::Path;
    use tempfile::tempdir;

    /// Standard options switched to move mode.
    fn move_options(source: &Path, dest: &Path, dry_run: bool) -> RunOptions {
        let mut opts = options(source, dest, dry_run);
        opts.mode = OperationMode::Move;
        opts
    }

    #[test]
    fn move_mode_removes_source_after_verified_copy() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/photo.jpg", b"move-me");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = move_options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 1);
        assert_eq!(c.moved, 1);
        assert_eq!(c.transferred, 0);
        assert_eq!(c.bytes_transferred, 7);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 1);
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Moved {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg".into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );
        assert!(sink.run_errors.is_empty());

        // The source is gone and the destination holds the verified copy.
        assert!(!source.join("a/photo.jpg").exists());
        assert_eq!(
            fs::read(dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg")).unwrap(),
            b"move-me"
        );
    }

    #[test]
    fn move_dry_run_reports_would_move_and_keeps_source() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/photo.jpg", b"move-me");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = move_options(&source, &dest, true);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 1);
        assert_eq!(c.would_move, 1);
        assert_eq!(c.moved, 0);
        assert_eq!(c.bytes_planned, 7);
        assert_eq!(c.bytes_transferred, 0);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 1);
        assert_eq!(
            sink.items[0].status,
            ItemStatus::WouldMove {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg".into(),
                provenance: DateProvenance::ExifOriginal,
            }
        );

        // Planning deletes nothing: the source stays and no media is written.
        assert_eq!(fs::read(source.join("a/photo.jpg")).unwrap(), b"move-me");
        assert_eq!(media_count(&dest), 0);
    }

    #[test]
    fn move_leaves_duplicate_source_in_place() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/one.jpg", b"dup");
        write_file(&source, "b/two.jpg", b"dup");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = move_options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.moved, c.duplicates), (2, 1, 1));
        assert!(c.arithmetic_valid());

        // The first (sorted) file moved and its source is gone; the second
        // identical file was skipped as a duplicate and its source stays.
        assert!(!source.join("a/one.jpg").exists());
        assert!(source.join("b/two.jpg").is_file());

        // Exactly one file was published to the destination.
        assert_eq!(media_count(&dest), 1);
    }

    #[test]
    fn move_leaves_burst_skipped_source_in_place() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/one.jpg", b"1");
        write_file(&source, "b/two.jpg", b"2");
        let dest = dir.path().join("Events");
        // Same camera, timestamps one second apart, identical perceptual
        // hashes: the two photos form one inferred burst group.
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name == "one.jpg" {
                    "2012:09:09 07:36:10"
                } else {
                    "2012:09:09 07:36:11"
                };
                let mut raw = raw_for(p, Some(date));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some("ModelX".into());
                Ok(raw)
            }))
            .with_visual(|_p: &Path| Some(feat(0, 1.0)));
        let opts = move_options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.moved, c.bursts), (2, 1, 1));
        assert_eq!(c.bytes_transferred, 1);
        assert!(c.arithmetic_valid());

        // Exactly one burst member moved (its source removed); the skipped
        // member's source stays in place.
        let a_gone = !source.join("a/one.jpg").exists();
        let b_gone = !source.join("b/two.jpg").exists();
        assert_ne!(a_gone, b_gone, "exactly one burst member should move");
        let kept = if a_gone { "b/two.jpg" } else { "a/one.jpg" };
        assert!(source.join(kept).is_file(), "kept source is missing");

        // Only the kept frame was published to the destination.
        assert_eq!(media_count(&dest), 1);
    }

    #[test]
    fn move_delete_failure_keeps_copy_and_reports_error() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/photo.jpg", b"move-me");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = move_options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);

        // Block removal of the source file; the verified copy must stay.
        let guard = undeletable_file(&source.join("a/photo.jpg"));
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        drop(guard);

        assert_eq!(res.exit_code(), 1);
        assert_eq!(res.summary.status, RunStatus::PartialError);
        assert_eq!(res.summary.counters.moved, 1);

        // The item is reported as moved despite the removal failure.
        assert!(sink
            .items
            .iter()
            .any(|i| matches!(i.status, ItemStatus::Moved { .. })));
        assert_eq!(sink.run_errors.len(), 1);
        assert_eq!(sink.run_errors[0].code, "SOURCE_DELETE_FAILED");
        assert!(sink.run_errors[0]
            .message
            .contains("verified destination copy kept at"));

        // The verified copy stays and the undeletable source stays.
        assert_eq!(
            fs::read(dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg")).unwrap(),
            b"move-me"
        );
        assert!(source.join("a/photo.jpg").exists());
    }

    #[test]
    fn verify_and_remove_source_detects_changed_source() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("f.jpg");
        write_file(dir.path(), "f.jpg", b"one");
        let sig = signature_of_regular_file(&path).unwrap();
        let digest_one = *blake3::hash(b"one").as_bytes();

        // Overwrite with different content but WITHOUT advancing the
        // modification time: on platforms with coarse timestamp granularity
        // the signature can still match, so the content check must catch the
        // change and refuse deletion, leaving the file in place.
        fs::write(&path, b"two").unwrap();
        let err = verify_and_remove_source(&path, &sig, SourceExpectation::Digest(&digest_one))
            .unwrap_err();
        assert!(
            matches!(err, SourceRemoveError::Changed(_)),
            "expected Changed, got {err:?}"
        );
        assert!(path.exists(), "changed source must not be removed");

        // With a matching signature and digest the file is removed.
        fs::write(&path, b"three").unwrap();
        let sig = signature_of_regular_file(&path).unwrap();
        let digest_three = *blake3::hash(b"three").as_bytes();
        verify_and_remove_source(&path, &sig, SourceExpectation::Digest(&digest_three)).unwrap();
        assert!(!path.exists(), "verified source must be removed");
    }
}

#[cfg(test)]
mod tests_clean_duplicates {
    use super::tests_support::*;
    use super::*;
    use crate::metadata::{DateProvenance, MetadataError, RawMetadata};
    use crate::report::{ItemStatus, RunStatus};
    use crate::test_support::{sync_blocked_dir, undeletable_file};
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn clean_source_duplicates_removes_verified_duplicate_from_planning() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/one.jpg", b"dup");
        write_file(&source, "b/two.jpg", b"dup");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let mut opts = options(&source, &dest, false);
        opts.clean_source_duplicates = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 2);
        assert_eq!(c.transferred, 1);
        assert_eq!(c.duplicates, 1);
        assert_eq!(c.duplicates_removed, 1);
        assert_eq!(c.would_remove_duplicate, 0);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 2);
        // The copy target is the EXIF-derived timestamp path under the
        // year/month/day template.
        let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: target.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        assert_eq!(
            sink.items[1].status,
            ItemStatus::DuplicateRemoved {
                existing: target.into()
            }
        );

        // Copy mode: the copied source stays; the duplicate source is
        // removed after its content is verified against the destination.
        assert!(source.join("a/one.jpg").is_file());
        assert!(!source.join("b/two.jpg").exists());
        assert_eq!(media_count(&dest), 1);
    }

    #[test]
    fn clean_source_duplicates_keep_bursts_process_media_path() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/one.jpg", b"dup");
        write_file(&source, "b/two.jpg", b"dup");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let mut opts = options(&source, &dest, false);
        opts.skip_bursts = false;
        opts.clean_source_duplicates = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 2);
        assert_eq!(c.transferred, 1);
        assert_eq!(c.duplicates, 1);
        assert_eq!(c.duplicates_removed, 1);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 2);
        let target = match &sink.items[0].status {
            ItemStatus::Transferred { target, .. } => target.clone(),
            other => panic!("expected Transferred, got {other:?}"),
        };
        assert_eq!(
            sink.items[1].status,
            ItemStatus::DuplicateRemoved { existing: target }
        );

        assert!(source.join("a/one.jpg").is_file());
        assert!(!source.join("b/two.jpg").exists());
        assert_eq!(media_count(&dest), 1);
    }

    #[test]
    fn clean_source_duplicates_dry_run_leaves_sources() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/one.jpg", b"dup");
        write_file(&source, "b/two.jpg", b"dup");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let mut opts = options(&source, &dest, true);
        opts.clean_source_duplicates = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 2);
        assert_eq!(c.would_transfer, 1);
        assert_eq!(c.duplicates, 1);
        assert_eq!(c.would_remove_duplicate, 1);
        assert_eq!(c.duplicates_removed, 0);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 2);
        assert!(matches!(
            sink.items[0].status,
            ItemStatus::WouldTransfer { .. }
        ));
        assert!(matches!(
            sink.items[1].status,
            ItemStatus::WouldRemoveDuplicate { .. }
        ));

        // A dry run deletes nothing and writes no media.
        assert!(source.join("a/one.jpg").is_file());
        assert!(source.join("b/two.jpg").is_file());
        assert_eq!(media_count(&dest), 0);
    }

    #[test]
    fn clean_source_duplicates_does_not_remove_burst_skipped_source() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/one.jpg", b"1");
        write_file(&source, "b/two.jpg", b"2");
        let dest = dir.path().join("Events");
        // Same camera, timestamps one second apart, identical perceptual
        // hashes: the two photos form one inferred burst group.
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let date = if name == "one.jpg" {
                    "2012:09:09 07:36:10"
                } else {
                    "2012:09:09 07:36:11"
                };
                let mut raw = raw_for(p, Some(date));
                raw.camera_make = Some("Cam".into());
                raw.camera_model = Some("ModelX".into());
                Ok(raw)
            }))
            .with_visual(|_p: &Path| Some(feat(0, 1.0)));
        let mut opts = options(&source, &dest, false);
        opts.clean_source_duplicates = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 2);
        assert_eq!(c.transferred, 1);
        assert_eq!(c.bursts, 1);
        assert_eq!(c.duplicates_removed, 0);
        assert!(c.arithmetic_valid());

        // Exactly one transferred frame and one burst-skipped frame.
        assert_eq!(sink.items.len(), 2);
        assert!(sink
            .items
            .iter()
            .any(|i| matches!(i.status, ItemStatus::Transferred { .. })));
        assert!(sink
            .items
            .iter()
            .any(|i| matches!(i.status, ItemStatus::Burst { .. })));

        // Copy mode: the burst-skipped source is not a duplicate and stays.
        assert!(source.join("a/one.jpg").is_file());
        assert!(source.join("b/two.jpg").is_file());
        assert_eq!(media_count(&dest), 1);
    }

    #[test]
    fn clean_source_duplicates_delete_failure_keeps_source_and_reports_error() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a/one.jpg", b"dup");
        write_file(&source, "b/two.jpg", b"dup");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let mut opts = options(&source, &dest, false);
        opts.clean_source_duplicates = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);

        // Block removal of the duplicate source; the destination copy must
        // stay. Restore before the temp directory is cleaned up.
        let guard = undeletable_file(&source.join("b/two.jpg"));
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        drop(guard);

        assert_eq!(res.exit_code(), 1);
        assert_eq!(res.summary.status, RunStatus::PartialError);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 2);
        assert_eq!(c.transferred, 1);
        assert_eq!(c.duplicates, 1);
        assert_eq!(c.duplicates_removed, 0);
        assert!(c.arithmetic_valid());

        // The duplicate is reported as a plain Duplicate, not removed.
        assert_eq!(sink.items.len(), 2);
        assert!(matches!(
            sink.items[0].status,
            ItemStatus::Transferred { .. }
        ));
        assert!(matches!(sink.items[1].status, ItemStatus::Duplicate { .. }));
        assert_eq!(sink.run_errors.len(), 1);
        assert_eq!(sink.run_errors[0].code, "SOURCE_DELETE_FAILED");
        assert!(sink.run_errors[0]
            .message
            .contains("existing destination copy kept at"));

        // The verified destination copy stays and the undeletable source stays.
        assert_eq!(media_count(&dest), 1);
        assert!(source.join("b/two.jpg").exists());
    }

    #[test]
    fn clean_source_duplicates_changed_source_before_delete_keeps_destination_copy() {
        let dir = tempdir().unwrap();
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));

        // Seed the destination with one real copy run so the index and the
        // base target exist before the fresh card is imported.
        let seed_card = dir.path().join("seed-card");
        write_file(&seed_card, "seed.jpg", b"original duplicate payload");
        let seed_opts = options(&seed_card, &dest, false);
        let seed_prepared = prepared(&seed_opts, &provider);
        let mut seed_sink = CollectSink::new();
        let seed_cancel = AtomicBool::new(false);
        let seed_res = execute(&seed_prepared, &provider, &mut seed_sink, &seed_cancel);
        assert_eq!(seed_res.exit_code(), 0);
        assert_eq!(seed_res.summary.status, RunStatus::Completed);

        let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        let target_two = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg";

        // Fresh card: changed.jpg repeats the seeded payload, second.jpg is
        // unique and must land at the collision-suffixed target.
        let card = dir.path().join("card");
        write_file(&card, "changed.jpg", b"original duplicate payload");
        write_file(&card, "second.jpg", b"second unique payload");

        let mut opts = options(&card, &dest, false);
        opts.clean_source_duplicates = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);

        // After duplicate confirmation, replace the duplicate source with
        // different-length bytes so the deletion revalidation fails. The
        // source root is canonicalized under the tempdir, so match the hook
        // path by file name.
        test_hooks::set_before_duplicate_revalidate(|path| {
            if path.file_name().and_then(|n| n.to_str()) == Some("changed.jpg") {
                fs::write(path, b"changed source bytes with different length").unwrap();
            }
        });
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        test_hooks::clear();

        assert_eq!(res.exit_code(), 1);
        assert_eq!(res.summary.status, RunStatus::PartialError);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 2);
        assert_eq!(c.duplicates, 1);
        assert_eq!(c.transferred, 1);
        assert_eq!(c.duplicates_removed, 0);
        assert_eq!(c.run_errors, 1);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 2);
        let changed = sink
            .items
            .iter()
            .find(|i| i.source.as_path() == Path::new("changed.jpg"))
            .expect("changed.jpg item");
        assert_eq!(
            changed.status,
            ItemStatus::Duplicate {
                existing: target.into()
            }
        );
        let second = sink
            .items
            .iter()
            .find(|i| i.source.as_path() == Path::new("second.jpg"))
            .expect("second.jpg item");
        assert_eq!(
            second.status,
            ItemStatus::Transferred {
                target: target_two.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );

        // Exactly one run error: the source changed before deletion and the
        // existing destination copy was kept.
        assert_eq!(sink.run_errors.len(), 1);
        assert_eq!(sink.run_errors[0].code, "SOURCE_CHANGED_BEFORE_DELETE");
        assert!(sink.run_errors[0]
            .message
            .contains("existing destination copy kept at"));

        // The destination keeps the original payload at the target and the
        // unique payload at the suffixed target; the changed source keeps its
        // replacement bytes; copy mode leaves the second source in place.
        assert_eq!(
            fs::read(dest.join(target)).unwrap(),
            b"original duplicate payload"
        );
        assert_eq!(
            fs::read(dest.join(target_two)).unwrap(),
            b"second unique payload"
        );
        assert_eq!(
            fs::read(card.join("changed.jpg")).unwrap(),
            b"changed source bytes with different length"
        );
        assert!(card.join("second.jpg").is_file());
    }

    #[test]
    fn clean_source_duplicates_control_removes_identical_source() {
        let dir = tempdir().unwrap();
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));

        // Seed the destination with one real copy run.
        let seed_card = dir.path().join("seed-card");
        write_file(&seed_card, "seed.jpg", b"control duplicate payload");
        let seed_opts = options(&seed_card, &dest, false);
        let seed_prepared = prepared(&seed_opts, &provider);
        let mut seed_sink = CollectSink::new();
        let seed_cancel = AtomicBool::new(false);
        let seed_res = execute(&seed_prepared, &provider, &mut seed_sink, &seed_cancel);
        assert_eq!(seed_res.exit_code(), 0);
        assert_eq!(seed_res.summary.status, RunStatus::Completed);

        // Fresh card: dup.jpg repeats the seeded payload, other.jpg is
        // unique. Without a hook the cleanup must succeed normally.
        let card = dir.path().join("card");
        write_file(&card, "dup.jpg", b"control duplicate payload");
        write_file(&card, "other.jpg", b"control unique payload");

        let mut opts = options(&card, &dest, false);
        opts.clean_source_duplicates = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 2);
        assert_eq!(c.duplicates, 1);
        assert_eq!(c.duplicates_removed, 1);
        assert_eq!(c.transferred, 1);
        assert_eq!(c.run_errors, 0);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 2);
        let dup = sink
            .items
            .iter()
            .find(|i| i.source.as_path() == Path::new("dup.jpg"))
            .expect("dup.jpg item");
        assert_eq!(
            dup.status,
            ItemStatus::DuplicateRemoved {
                existing: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg".into()
            }
        );
        let other = sink
            .items
            .iter()
            .find(|i| i.source.as_path() == Path::new("other.jpg"))
            .expect("other.jpg item");
        assert_eq!(
            other.status,
            ItemStatus::Transferred {
                target: "2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg".into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        assert!(sink.run_errors.is_empty());

        // Only the duplicate source is removed from the card; copy mode
        // keeps the unique source. The destination holds both payloads.
        assert!(!card.join("dup.jpg").exists());
        assert!(card.join("other.jpg").is_file());
        assert_eq!(
            fs::read(dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg")).unwrap(),
            b"control duplicate payload"
        );
        assert_eq!(
            fs::read(dest.join("2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg")).unwrap(),
            b"control unique payload"
        );
        assert_eq!(media_count(&dest), 2);
    }

    /// A source that vanished before deletion cannot be revalidated: the
    /// failure must be reported as `Changed` naming the source path, and
    /// nothing is ever deleted on that path.
    #[test]
    fn verify_remove_missing_source_reports_revalidation_change() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("f.jpg");
        write_file(dir.path(), "f.jpg", b"one");
        let sig = signature_of_regular_file(&path).unwrap();
        let digest_one = *blake3::hash(b"one").as_bytes();

        // Remove the source after capturing its signature: revalidation
        // fails with an I/O error instead of a signature mismatch.
        fs::remove_file(&path).unwrap();
        let err = verify_and_remove_source(&path, &sig, SourceExpectation::Digest(&digest_one))
            .unwrap_err();
        match &err {
            SourceRemoveError::Changed(message) => {
                assert!(
                    message.contains("Source file could not be revalidated before deletion"),
                    "unexpected message: {message}"
                );
                assert!(
                    message.contains(&path.display().to_string()),
                    "message must name the source path: {message}"
                );
            }
            other => panic!("expected Changed, got {other:?}"),
        }
    }

    /// A parent directory blocked for sync still allows the verified
    /// removal inside it, but syncing the parent cannot open it, so the
    /// outcome is a `Sync` failure and the source file is gone. Platforms
    /// where the sync still succeeds accept `Ok` as well.
    #[test]
    fn verify_remove_unreadable_parent_reports_sync_failure() {
        let dir = tempdir().unwrap();
        let parent = dir.path().join("card");
        fs::create_dir_all(&parent).unwrap();
        let path = parent.join("f.jpg");
        fs::write(&path, b"one").unwrap();
        let sig = signature_of_regular_file(&path).unwrap();
        let digest_one = *blake3::hash(b"one").as_bytes();

        // Block sync of the parent directory: removal inside succeeds, but
        // `sync_dir` cannot open the directory. Restore immediately so
        // cleanup and assertions are safe.
        let guard = sync_blocked_dir(&parent);
        let result = verify_and_remove_source(&path, &sig, SourceExpectation::Digest(&digest_one));
        drop(guard);

        match result {
            Err(SourceRemoveError::Sync(message)) => {
                assert!(!message.is_empty(), "sync error must carry detail");
            }
            Ok(()) => {
                // Platforms where syncing a blocked parent still
                // succeeds; the removal itself must have worked either way.
            }
            other => panic!("expected Sync failure, got {other:?}"),
        }
        assert!(!path.exists(), "verified source must be removed");
    }
}

#[cfg(test)]
mod tests_publication_collision {
    use super::tests_support::*;
    use super::*;
    use crate::metadata::DateProvenance;
    use crate::report::{ItemStatus, RunStatus};
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// Full relative target paths for the `"2012:09:09 07:36:11"` provider
    /// date under the default template: the reserved base target and its
    /// first collision suffix.
    const TARGET: &str = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
    const TARGET_TWO: &str = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg";

    /// Enumerate regular media files under `dir` recursively, excluding the
    /// `.pixmov` index state directory. Returned paths are relative to
    /// `dir` and sorted for stable assertions.
    fn publication_media_files(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        collect_publication_media_files(dir, dir, &mut files);
        files.sort();
        files
    }

    fn collect_publication_media_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        if !dir.exists() {
            return;
        }
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().unwrap() != crate::index::STATE_DIR_NAME {
                    collect_publication_media_files(root, &path, out);
                }
            } else {
                out.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }

    /// Recursively assert no `.pixmov-stage-*` staging file remains under
    /// `dir`, skipping the `.pixmov` index state directory.
    fn assert_no_publication_stage_files(dir: &Path) {
        assert_no_publication_stage_files_in(dir);
    }

    fn assert_no_publication_stage_files_in(dir: &Path) {
        if !dir.exists() {
            return;
        }
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().unwrap() != crate::index::STATE_DIR_NAME {
                    assert_no_publication_stage_files_in(&path);
                }
            } else {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                assert!(
                    !name.starts_with(".pixmov-stage-"),
                    "leftover stage: {name}"
                );
            }
        }
    }

    #[test]
    fn occupied_target_replaced_during_check_reports_candidate_changed() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "photo.jpg", b"source intact payload");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);

        // First publication attempt: create the occupant at the reserved
        // target path so the no-clobber publish fails with TargetExists.
        let mut created = false;
        test_hooks::set_before_copy_publish(move |path| {
            if !created {
                created = true;
                fs::write(path, b"occupant initial bytes").unwrap();
            }
        });
        // After the occupant has been hashed, replace it with different
        // length bytes so the post-hash signature re-check fails.
        test_hooks::set_after_occupant_hash(|path| {
            fs::write(path, b"replacement occupant bytes after hash (longer)").unwrap();
        });

        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        test_hooks::clear();

        assert_eq!(res.exit_code(), 1);
        assert_eq!(res.summary.status, RunStatus::PartialError);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 1);
        assert_eq!(c.failed, 1);
        assert_eq!(c.transferred, 0);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 1);
        assert_eq!(sink.items[0].source.as_path(), Path::new("photo.jpg"));
        match &sink.items[0].status {
            ItemStatus::Failed { code, message } => {
                assert_eq!(code, "CANDIDATE_CHANGED");
                assert!(message.contains("Occupied target changed during check"));
            }
            other => panic!("expected Failed item, got {other:?}"),
        }

        // The source is untouched; the destination target holds the
        // replacement bytes; no collision suffix and no staging leftovers.
        assert_eq!(
            fs::read(source.join("photo.jpg")).unwrap(),
            b"source intact payload"
        );
        assert_eq!(
            fs::read(dest.join(TARGET)).unwrap(),
            b"replacement occupant bytes after hash (longer)"
        );
        assert!(!dest.join(TARGET_TWO).exists());
        assert_no_publication_stage_files(&dest);
        assert_eq!(publication_media_files(&dest).len(), 1);
    }

    #[test]
    fn occupied_target_matching_source_reports_duplicate() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "photo.jpg", b"same content for duplicate");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);

        // First publication attempt: create an occupant at the reserved
        // target path with content identical to the source.
        let mut created = false;
        test_hooks::set_before_copy_publish(move |path| {
            if !created {
                created = true;
                fs::write(path, b"same content for duplicate").unwrap();
            }
        });

        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        test_hooks::clear();

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 1);
        assert_eq!(c.duplicates, 1);
        assert_eq!(c.transferred, 0);
        assert_eq!(c.failed, 0);
        assert_eq!(c.run_errors, 0);
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 1);
        assert_eq!(sink.items[0].source.as_path(), Path::new("photo.jpg"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Duplicate {
                existing: TARGET.into()
            }
        );

        // Source and destination occupant keep the shared payload; no
        // collision suffix, staging leftovers, or extra media files.
        assert_eq!(
            fs::read(source.join("photo.jpg")).unwrap(),
            b"same content for duplicate"
        );
        assert_eq!(
            fs::read(dest.join(TARGET)).unwrap(),
            b"same content for duplicate"
        );
        assert!(!dest.join(TARGET_TWO).exists());
        assert_no_publication_stage_files(&dest);
        assert_eq!(publication_media_files(&dest).len(), 1);
    }

    #[test]
    fn occupied_target_different_source_publishes_collision_suffix_and_rerun_duplicates() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "photo.jpg", b"source payload for collision suffix");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false);
        let prepared = prepared(&opts, &provider);

        // First publication attempt: create a different occupant at the
        // reserved target path so the copy retries under the collision suffix.
        let mut created = false;
        test_hooks::set_before_copy_publish(move |path| {
            if !created {
                created = true;
                fs::write(path, b"occupant different content").unwrap();
            }
        });

        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        test_hooks::clear();

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 1);
        assert_eq!(c.transferred, 1);
        assert_eq!(c.duplicates, 0);
        assert_eq!(
            c.bytes_transferred,
            b"source payload for collision suffix".len() as u64
        );
        assert!(c.arithmetic_valid());

        assert_eq!(sink.items.len(), 1);
        assert_eq!(sink.items[0].source.as_path(), Path::new("photo.jpg"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: TARGET_TWO.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );

        // The occupant keeps its own content at the base target; the source
        // publishes under the collision suffix and stays on the card.
        assert_eq!(
            fs::read(source.join("photo.jpg")).unwrap(),
            b"source payload for collision suffix"
        );
        assert_eq!(
            fs::read(dest.join(TARGET)).unwrap(),
            b"occupant different content"
        );
        assert_eq!(
            fs::read(dest.join(TARGET_TWO)).unwrap(),
            b"source payload for collision suffix"
        );
        assert_no_publication_stage_files(&dest);
        assert_eq!(publication_media_files(&dest).len(), 2);

        // Rerun with the same prepared run and a fresh sink: the index now
        // knows the suffixed target, so the identical source is a duplicate.
        let mut sink2 = CollectSink::new();
        let cancel2 = AtomicBool::new(false);
        let res2 = execute(&prepared, &provider, &mut sink2, &cancel2);

        assert_eq!(res2.exit_code(), 0);
        assert_eq!(res2.summary.status, RunStatus::Completed);
        let c2 = &res2.summary.counters;
        assert_eq!(c2.scanned, 1);
        assert_eq!(c2.transferred, 0);
        assert_eq!(c2.duplicates, 1);
        assert!(c2.arithmetic_valid());

        assert_eq!(sink2.items.len(), 1);
        assert_eq!(sink2.items[0].source.as_path(), Path::new("photo.jpg"));
        assert_eq!(
            sink2.items[0].status,
            ItemStatus::Duplicate {
                existing: TARGET_TWO.into()
            }
        );

        // The rerun changed nothing on disk.
        assert_eq!(
            fs::read(source.join("photo.jpg")).unwrap(),
            b"source payload for collision suffix"
        );
        assert_eq!(
            fs::read(dest.join(TARGET)).unwrap(),
            b"occupant different content"
        );
        assert_eq!(
            fs::read(dest.join(TARGET_TWO)).unwrap(),
            b"source payload for collision suffix"
        );
        assert_no_publication_stage_files(&dest);
        assert_eq!(publication_media_files(&dest).len(), 2);
    }

    #[test]
    fn inplace_copy_move_and_collision_work_directly() {
        // In-place copy: the verified target appears directly under the date
        // folders, the source stays on the card, and no staging file is ever
        // written.
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"inplace-copy");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let mut opts = options(&source, &dest, false);
        opts.inplace = true;
        let prep = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prep, &provider, &mut sink, &cancel);

        assert_eq!(res.exit_code(), 0);
        assert_eq!(res.summary.status, RunStatus::Completed);
        let c = &res.summary.counters;
        assert_eq!(c.scanned, 1);
        assert_eq!(c.transferred, 1);
        assert_eq!(c.bytes_transferred, b"inplace-copy".len() as u64);
        assert!(c.arithmetic_valid());
        assert_eq!(sink.run_errors.len(), 0);
        assert_eq!(fs::read(dest.join(TARGET)).unwrap(), b"inplace-copy");
        assert_eq!(fs::read(source.join("a.jpg")).unwrap(), b"inplace-copy");
        assert_no_publication_stage_files(&dest);
        assert_eq!(publication_media_files(&dest).len(), 1);

        // In-place collision: a pre-existing occupant at the base target is
        // never overwritten; the source publishes directly under the
        // collision suffix and no staging file appears.
        let dir2 = tempdir().unwrap();
        let source2 = dir2.path().join("card");
        write_file(&source2, "photo.jpg", b"one");
        let dest2 = dir2.path().join("Events");
        fs::create_dir_all(dest2.join("2012/09_Sep/2012-09-09")).unwrap();
        fs::write(dest2.join(TARGET), b"occupied").unwrap();
        let mut opts2 = options(&source2, &dest2, false);
        opts2.inplace = true;
        let prep2 = prepared(&opts2, &provider);
        let mut sink2 = CollectSink::new();
        let cancel2 = AtomicBool::new(false);
        let res2 = execute(&prep2, &provider, &mut sink2, &cancel2);

        assert_eq!(res2.exit_code(), 0);
        assert_eq!(res2.summary.status, RunStatus::Completed);
        let c2 = &res2.summary.counters;
        assert_eq!(c2.scanned, 1);
        assert_eq!(c2.transferred, 1);
        assert_eq!(c2.bytes_transferred, b"one".len() as u64);
        assert!(c2.arithmetic_valid());
        assert_eq!(sink2.run_errors.len(), 0);
        assert_eq!(fs::read(dest2.join(TARGET)).unwrap(), b"occupied");
        assert_eq!(fs::read(dest2.join(TARGET_TWO)).unwrap(), b"one");
        assert_no_publication_stage_files(&dest2);
        assert_eq!(publication_media_files(&dest2).len(), 2);

        // In-place move: the directly written target keeps the source bytes,
        // the source file is removed, and no staging file appears.
        let dir3 = tempdir().unwrap();
        let source3 = dir3.path().join("card");
        write_file(&source3, "move.jpg", b"move-inplace");
        let dest3 = dir3.path().join("Events");
        let mut opts3 = options(&source3, &dest3, false);
        opts3.mode = OperationMode::Move;
        opts3.inplace = true;
        let prep3 = prepared(&opts3, &provider);
        let mut sink3 = CollectSink::new();
        let cancel3 = AtomicBool::new(false);
        let res3 = execute(&prep3, &provider, &mut sink3, &cancel3);

        assert_eq!(res3.exit_code(), 0);
        assert_eq!(res3.summary.status, RunStatus::Completed);
        let c3 = &res3.summary.counters;
        assert_eq!(c3.scanned, 1);
        assert_eq!(c3.moved, 1);
        assert_eq!(c3.transferred, 0);
        assert_eq!(c3.bytes_transferred, b"move-inplace".len() as u64);
        assert!(c3.arithmetic_valid());
        assert_eq!(sink3.run_errors.len(), 0);
        assert!(!source3.join("move.jpg").exists());
        assert_eq!(fs::read(dest3.join(TARGET)).unwrap(), b"move-inplace");
        assert_no_publication_stage_files(&dest3);
        assert_eq!(publication_media_files(&dest3).len(), 1);
    }
}

#[cfg(test)]
mod tests_media_error_edges {
    use super::tests_support::*;
    use super::*;
    use crate::metadata::{MetadataError, RawMetadata};
    use crate::report::{ItemStatus, RunErrorRecord, RunStatus};
    use crate::template::NameTemplate;
    use std::io;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    // Error-branch coverage for the `process_media` path (skip_bursts=false)
    // and the remaining `plan_photo_entries` (skip_bursts=true) failures:
    // metadata, format, date, source-change, and template errors plus
    // planning-progress report-write failures.

    /// Prepare `opts` and run it with a fresh [`CollectSink`].
    fn run(opts: &RunOptions, provider: &TestProvider) -> (RunResult, CollectSink) {
        let prepared = prepared(opts, provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        (execute(&prepared, provider, &mut sink, &cancel), sink)
    }

    /// An [`EventSink`] that fails the `fail_progress_call`-th
    /// `on_planning_progress` call and records every other notification.
    struct ProgressFailSink {
        items: Vec<ItemRecord>,
        run_errors: Vec<RunErrorRecord>,
        progress_calls: Vec<(usize, usize)>,
        fail_progress_call: usize,
    }

    impl ProgressFailSink {
        fn new(fail_progress_call: usize) -> Self {
            Self {
                items: Vec::new(),
                run_errors: Vec::new(),
                progress_calls: Vec::new(),
                fail_progress_call,
            }
        }
    }

    impl EventSink for ProgressFailSink {
        fn on_item(&mut self, record: &ItemRecord) -> io::Result<()> {
            self.items.push(record.clone());
            Ok(())
        }
        fn on_run_error(&mut self, record: &RunErrorRecord) -> io::Result<()> {
            self.run_errors.push(record.clone());
            Ok(())
        }
        fn on_planning_progress(&mut self, done: usize, total: usize) -> io::Result<()> {
            self.progress_calls.push((done, total));
            if self.progress_calls.len() == self.fail_progress_call {
                return Err(io::Error::other(format!(
                    "simulated planning progress failure at {done}/{total}"
                )));
            }
            Ok(())
        }
    }

    /// With burst planning disabled, a provider failure becomes a
    /// METADATA_FAILED item in `process_media`; the source stays untouched.
    #[test]
    fn metadata_failure_is_item_error_without_burst_planning() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                Err(MetadataError::ProviderFailed {
                    path: p.display().to_string(),
                    message: "boom".into(),
                })
            }));
        let mut opts = options(&source, &dest, false);
        opts.skip_bursts = false;
        let (result, sink) = run(&opts, &provider);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!(
            (c.scanned, c.failed, c.transferred, c.run_errors),
            (1, 1, 0, 0)
        );
        assert_eq!(sink.items.len(), 1);
        assert!(matches!(
            &sink.items[0],
            ItemRecord {
                source,
                status: ItemStatus::Failed { code, message, .. },
                ..
            } if source == Path::new("a.jpg")
                && code == "METADATA_FAILED"
                && message.contains("boom")
        ));
        assert_eq!(media_count(&dest), 0);
        assert_eq!(fs::read(source.join("a.jpg")).unwrap(), b"aa");
    }

    /// A .jpg whose detection is MACOS with reclassification enabled is
    /// Unsupported both in `process_media` (skip_bursts=false) and in
    /// `plan_photo_entries` (skip_bursts=true); nothing reaches the
    /// destination in either mode.
    #[test]
    fn macos_sidecar_is_unsupported_in_both_planning_modes() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        let provider = TestProvider::new(Box::new(
            |_p: &Path| -> Result<RawMetadata, MetadataError> {
                Ok(RawMetadata {
                    file_type: Some("MACOS".into()),
                    ..Default::default()
                })
            },
        ));
        let mut opts = options(&source, &dest, false);
        opts.reclassify = true;

        // process_media path (skip_bursts=false).
        let mut direct = opts.clone();
        direct.skip_bursts = false;
        let (result, sink) = run(&direct, &provider);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.unsupported, c.failed), (1, 1, 0));
        assert_eq!(sink.items.len(), 1);
        assert_eq!(sink.items[0].source, Path::new("a.jpg"));
        assert_eq!(sink.items[0].status, ItemStatus::Unsupported);
        assert_eq!(sink.items[0].size_bytes, 0);
        assert_eq!(media_count(&dest), 0);

        // plan_photo_entries path (skip_bursts=true).
        let mut planned = opts.clone();
        planned.skip_bursts = true;
        let (result2, sink2) = run(&planned, &provider);
        assert_eq!(
            (result2.exit_code(), result2.summary.status),
            (0, RunStatus::Completed)
        );
        let c2 = &result2.summary.counters;
        assert_eq!((c2.scanned, c2.unsupported, c2.failed), (1, 1, 0));
        assert_eq!(sink2.items.len(), 1);
        assert_eq!(sink2.items[0].source, Path::new("a.jpg"));
        assert_eq!(sink2.items[0].status, ItemStatus::Unsupported);
        assert_eq!(sink2.items[0].size_bytes, 0);
        assert_eq!(media_count(&dest), 0);
    }

    /// With burst planning disabled, an unmapped detection on a supported
    /// extension is an INVALID_MEDIA item in `process_media`.
    #[test]
    fn invalid_media_is_item_error_without_burst_planning() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        let provider = TestProvider::new(Box::new(
            |_p: &Path| -> Result<RawMetadata, MetadataError> {
                Ok(RawMetadata {
                    file_type: Some("TXT".into()),
                    ..Default::default()
                })
            },
        ));
        let mut opts = options(&source, &dest, false);
        opts.skip_bursts = false;
        let (result, sink) = run(&opts, &provider);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed, c.transferred), (1, 1, 0));
        assert_eq!(sink.items.len(), 1);
        assert!(matches!(
            &sink.items[0],
            ItemRecord {
                source,
                status: ItemStatus::Failed { code, message, .. },
                ..
            } if source == Path::new("a.jpg")
                && code == "INVALID_MEDIA"
                && message.contains("TXT")
        ));
        assert_eq!(media_count(&dest), 0);
    }

    /// With burst planning disabled and the Skip policy, a file without any
    /// capture date is skipped as MissingDate by `process_media`.
    #[test]
    fn missing_date_is_skipped_without_burst_planning() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(None);
        let mut opts = options(&source, &dest, false);
        opts.skip_bursts = false;
        let (result, sink) = run(&opts, &provider);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.missing_date, c.transferred), (1, 1, 0));
        assert_eq!(sink.items.len(), 1);
        assert_eq!(sink.items[0].status, ItemStatus::MissingDate);
        assert_eq!(sink.items[0].size_bytes, 2);
        assert_eq!(media_count(&dest), 0);
    }

    /// With burst planning disabled, a source overwritten during metadata
    /// extraction fails as SOURCE_CHANGED; the mutated bytes stay in place
    /// and nothing lands in the destination.
    #[test]
    fn source_change_after_metadata_is_item_error_without_burst_planning() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"orig");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let _ = std::fs::write(p, b"mutated-content");
                Ok(raw_for(p, Some("2012:09:09 07:36:11")))
            }));
        let mut opts = options(&source, &dest, false);
        opts.skip_bursts = false;
        let (result, sink) = run(&opts, &provider);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed, c.transferred), (1, 1, 0));
        assert_eq!(sink.items.len(), 1);
        assert!(matches!(
            &sink.items[0],
            ItemRecord {
                source,
                status: ItemStatus::Failed { code, message, .. },
                ..
            } if source == Path::new("a.jpg")
                && code == "SOURCE_CHANGED"
                && message.contains("Source file changed after metadata extraction")
        ));
        assert_eq!(fs::read(source.join("a.jpg")).unwrap(), b"mutated-content");
        assert_eq!(media_count(&dest), 0);
    }

    /// A source removed during metadata extraction fails as
    /// SOURCE_READ_FAILED both in `process_media` (skip_bursts=false) and in
    /// `plan_photo_entries` (skip_bursts=true).
    #[test]
    fn source_removed_during_metadata_fails_in_both_planning_modes() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let _ = std::fs::remove_file(p);
                Ok(raw_for(p, Some("2012:09:09 07:36:11")))
            }));
        let opts = options(&source, &dest, false);

        // process_media path (skip_bursts=false): the post-metadata
        // revalidation cannot read the removed source.
        let mut direct = opts.clone();
        direct.skip_bursts = false;
        let (result, sink) = run(&direct, &provider);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed, c.transferred), (1, 1, 0));
        assert_eq!(sink.items.len(), 1);
        assert!(matches!(
            &sink.items[0],
            ItemRecord {
                source,
                status: ItemStatus::Failed { code, .. },
                ..
            } if source == Path::new("a.jpg") && code == "SOURCE_READ_FAILED"
        ));
        assert_eq!(media_count(&dest), 0);

        // plan_photo_entries path (skip_bursts=true): restore the source for
        // a second run and assert the planned item fails the same way.
        write_file(&source, "a.jpg", b"aa");
        let mut planned = opts.clone();
        planned.skip_bursts = true;
        let (result2, sink2) = run(&planned, &provider);
        assert_eq!(
            (result2.exit_code(), result2.summary.status),
            (1, RunStatus::PartialError)
        );
        let c2 = &result2.summary.counters;
        assert_eq!((c2.scanned, c2.failed, c2.transferred), (1, 1, 0));
        assert_eq!(sink2.items.len(), 1);
        assert!(matches!(
            &sink2.items[0],
            ItemRecord {
                source,
                status: ItemStatus::Failed { code, .. },
                ..
            } if source == Path::new("a.jpg") && code == "SOURCE_READ_FAILED"
        ));
        assert_eq!(media_count(&dest), 0);
    }

    /// With burst planning disabled, a target path that renders too long is a
    /// TARGET_PATH_TOO_LONG item error from `process_media`.
    #[test]
    fn too_long_target_is_item_error_without_burst_planning() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let mut opts = options(&source, &dest, false);
        opts.skip_bursts = false;
        opts.template = NameTemplate::new(&"a".repeat(256), ".{ext}").unwrap();
        let (result, sink) = run(&opts, &provider);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed), (1, 1));
        assert_eq!(sink.items.len(), 1);
        assert!(matches!(
            &sink.items[0].status,
            ItemStatus::Failed { code, .. } if code == "TARGET_PATH_TOO_LONG"
        ));
        assert_eq!(media_count(&dest), 0);
    }

    /// A failing initial planning-progress notification aborts planning with
    /// a run-level report error before any item is processed.
    #[test]
    fn initial_planning_progress_failure_aborts_the_run() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aa");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false); // skip_bursts defaults to true.
        let prepared = prepared(&opts, &provider);
        let mut sink = ProgressFailSink::new(1);
        let cancel = AtomicBool::new(false);
        let result = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        assert!(result.report_write_error.is_some());
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed, c.run_errors), (0, 0, 1));
        // The first progress call (0/1) fails; planning aborts and the entry
        // loop never runs, so no items are emitted.
        assert_eq!(sink.progress_calls, vec![(0, 1)]);
        assert!(sink.items.is_empty());
        assert!(sink.run_errors.is_empty());
        assert_eq!(media_count(&dest), 0);
    }

    /// A failing mid-run planning-progress notification also aborts planning
    /// with a run-level report error. With 26 photo entries the second
    /// progress call is deterministic: index 25 satisfies the
    /// every-25-entries rule even if the 100ms rule never fires earlier.
    #[test]
    fn midrun_planning_progress_failure_aborts_the_run() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        for i in 1..=26 {
            write_file(&source, &format!("photo{i:02}.jpg"), b"payload");
        }
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let opts = options(&source, &dest, false); // skip_bursts defaults to true.
        let prepared = prepared(&opts, &provider);
        let mut sink = ProgressFailSink::new(2);
        let cancel = AtomicBool::new(false);
        let result = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (result.exit_code(), result.summary.status),
            (1, RunStatus::PartialError)
        );
        assert!(result.report_write_error.is_some());
        let c = &result.summary.counters;
        assert_eq!((c.scanned, c.failed, c.run_errors), (0, 0, 1));
        // Exactly two progress calls happen: the initial (0, 26) and the
        // failing one. The failing call is at some index greater than zero;
        // which index depends on the 100ms rule, but the second call is
        // guaranteed to exist for 26 entries.
        assert_eq!(sink.progress_calls.len(), 2);
        assert_eq!(sink.progress_calls[0], (0, 26));
        assert_eq!(sink.progress_calls[1].1, 26);
        assert!(sink.progress_calls[1].0 > 0);
        assert!(sink.items.is_empty());
        assert!(sink.run_errors.is_empty());
        assert_eq!(media_count(&dest), 0);
    }
}

#[cfg(test)]
mod tests_cov17_branches {
    use super::tests_support::*;
    use super::*;
    use crate::metadata::{DateProvenance, MetadataError, RawMetadata};
    use crate::report::{ItemRecord, ItemStatus, RunErrorRecord, RunPhase, RunStatus};
    use std::fs;
    use std::io;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    // -----------------------------------------------------------------------
    // Target A: the `PhotoPlan::Direct` branch of `execute_photo_plan`,
    // produced when reclassification turns a photo-extension source file
    // into a video plan entry.
    // -----------------------------------------------------------------------

    /// A provider reporting every file as a QuickTime MOV clip captured at
    /// a fixed date (QuickTime keys `CreationDate` with a UTC offset, so the
    /// provenance is `QuicktimeKeys` rather than `QuicktimeUnzoned`).
    fn cov17_mov_provider() -> TestProvider {
        TestProvider::new(Box::new(
            |_p: &Path| -> Result<RawMetadata, MetadataError> {
                Ok(RawMetadata {
                    file_type: Some("MOV".into()),
                    quicktime_keys_creation_date: Some("2012:09:09 07:36:11+00:00".into()),
                    ..RawMetadata::default()
                })
            },
        ))
    }

    /// A `.jpg` source detected as MOV plans a `Direct` video entry: the
    /// dry run reports one planned `.mov` transfer with QuickTime-keys
    /// provenance and writes no media.
    #[test]
    fn cov17_direct_photo_plan_dry_run_reclassified_video() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let bytes = b"quicktime-payload";
        write_file(&source, "clip.jpg", bytes);
        let dest = dir.path().join("Events");
        let provider = cov17_mov_provider();
        let mut opts = options(&source, &dest, true);
        opts.reclassify = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.would_transfer, c.transferred), (1, 1, 0));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert_eq!(c.bytes_planned, bytes.len() as u64);
        assert_eq!(c.bytes_transferred, 0);
        assert!(c.arithmetic_valid());

        let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov";
        assert_eq!(sink.items.len(), 1);
        assert_eq!(sink.items[0].source, Path::new("clip.jpg"));
        assert_eq!(sink.items[0].size_bytes, bytes.len() as u64);
        assert_eq!(
            sink.items[0].status,
            ItemStatus::WouldTransfer {
                target: target.into(),
                provenance: DateProvenance::QuicktimeKeys
            }
        );
        // Only the index state directory may exist; no media was written.
        assert_eq!(media_count(&dest), 0);
    }

    /// The same `Direct` plan in a real run copies the source bytes to the
    /// canonical `.mov` target and leaves the source untouched.
    #[test]
    fn cov17_direct_photo_plan_real_run_reclassified_video() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let bytes = b"quicktime-payload";
        write_file(&source, "clip.jpg", bytes);
        let dest = dir.path().join("Events");
        let provider = cov17_mov_provider();
        let mut opts = options(&source, &dest, false);
        opts.reclassify = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.would_transfer), (1, 1, 0));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert_eq!(c.bytes_transferred, bytes.len() as u64);
        assert_eq!(c.bytes_planned, 0);
        assert!(c.arithmetic_valid());

        let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov";
        assert_eq!(sink.items.len(), 1);
        assert_eq!(sink.items[0].source, Path::new("clip.jpg"));
        assert_eq!(sink.items[0].size_bytes, bytes.len() as u64);
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: target.into(),
                provenance: DateProvenance::QuicktimeKeys
            }
        );
        assert_eq!(fs::read(dest.join(target)).unwrap(), bytes);
        // Copy mode: the source file is untouched.
        assert_eq!(fs::read(source.join("clip.jpg")).unwrap(), bytes);
        assert_eq!(media_count(&dest), 1);
    }

    // -----------------------------------------------------------------------
    // Target B: early sink failures in `execute` before and during the
    // source-scan announcement.
    // -----------------------------------------------------------------------

    /// A sink failing every `on_phase` announcement with a simulated error.
    struct FailPhaseSink;
    impl EventSink for FailPhaseSink {
        fn on_item(&mut self, _record: &ItemRecord) -> io::Result<()> {
            Ok(())
        }
        fn on_run_error(&mut self, _record: &RunErrorRecord) -> io::Result<()> {
            Ok(())
        }
        fn on_phase(&mut self, _phase: RunPhase) -> io::Result<()> {
            Err(io::Error::other("simulated phase failure"))
        }
    }

    /// A sink failing only the source-scan inventory announcement.
    struct ScanFailSink;
    impl EventSink for ScanFailSink {
        fn on_item(&mut self, _record: &ItemRecord) -> io::Result<()> {
            Ok(())
        }
        fn on_run_error(&mut self, _record: &RunErrorRecord) -> io::Result<()> {
            Ok(())
        }
        fn on_source_scanned(
            &mut self,
            _total_entries: usize,
            _photo_entries: usize,
        ) -> io::Result<()> {
            Err(io::Error::other("simulated scan failure"))
        }
    }

    /// Both initial phase announcements (Setup and IndexRefresh) fail, so
    /// the run aborts before any setup work with two run errors and no items.
    #[test]
    fn cov17_early_phase_sink_failure_aborts_before_setup() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aaa");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let prepared = prepared(&options(&source, &dest, false), &provider);
        let mut sink = FailPhaseSink;
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(res.exit_code(), 1);
        assert_eq!(res.summary.status, RunStatus::PartialError);
        let err = res.report_write_error.as_deref().unwrap();
        assert!(err.contains("simulated phase failure"), "unexpected: {err}");
        let c = &res.summary.counters;
        // One run error per failed phase announcement, before any scanning.
        assert_eq!((c.scanned, c.run_errors), (0, 2));
        assert!(c.arithmetic_valid());
        assert_eq!(media_count(&dest), 0);
    }

    /// A failing `on_source_scanned` announcement aborts planning and
    /// processing after the inventory, leaving the run a partial error with
    /// one run error and no items.
    #[test]
    fn cov17_source_scanned_sink_failure_aborts_run() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        write_file(&source, "a.jpg", b"aaa");
        let dest = dir.path().join("Events");
        let provider = TestProvider::with_date(Some("2012:09:09 07:36:11".into()));
        let prepared = prepared(&options(&source, &dest, false), &provider);
        let mut sink = ScanFailSink;
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(res.exit_code(), 1);
        assert_eq!(res.summary.status, RunStatus::PartialError);
        let err = res.report_write_error.as_deref().unwrap();
        assert!(err.contains("simulated scan failure"), "unexpected: {err}");
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.run_errors), (0, 1));
        assert!(c.arithmetic_valid());
        // The destination index exists but no media was transferred.
        assert_eq!(media_count(&dest), 0);
    }

    // -----------------------------------------------------------------------
    // Target C: reclassification promotion of unknown-extension sources in
    // `execute`, including ignored sidecars and provider probe failures.
    // -----------------------------------------------------------------------

    /// With reclassification on, `unknown.bin` is promoted to a photo and
    /// transferred under its canonical `.jpg` target; the `._sidecar` junk
    /// file is ignored at scan time and never becomes an entry, while `err.bin`
    /// stays unsupported after a probe error.
    #[test]
    fn cov17_reclassify_promotes_unknown_extension_and_keeps_junk_unsupported() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("card");
        let payload = b"jpeg-payload";
        write_file(&source, "unknown.bin", payload);
        write_file(&source, "._sidecar", b"sidecar");
        write_file(&source, "err.bin", b"err");
        let dest = dir.path().join("Events");
        let provider =
            TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                match name {
                    "unknown.bin" => Ok(RawMetadata {
                        file_type: Some("JPEG".into()),
                        exif_datetime_original: Some("2012:09:09 07:36:11".into()),
                        ..RawMetadata::default()
                    }),
                    "err.bin" => Err(MetadataError::ProviderFailed {
                        path: p.display().to_string(),
                        message: "probe failed".into(),
                    }),
                    _ => Ok(RawMetadata::default()),
                }
            }));
        let mut opts = options(&source, &dest, false);
        opts.reclassify = true;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        // `._sidecar` is ignored at scan time, so only `err.bin` and
        // `unknown.bin` are scanned.
        assert_eq!((c.scanned, c.transferred, c.unsupported), (2, 1, 1));
        assert_eq!((c.failed, c.run_errors, c.missing_date), (0, 0, 0));
        assert_eq!(c.bytes_transferred, payload.len() as u64);
        assert!(c.arithmetic_valid());

        // Entries are processed in sorted relative-path order; the ignored
        // `._sidecar` never becomes an item.
        assert_eq!(sink.items.len(), 2);
        assert_eq!(sink.items[0].source, Path::new("err.bin"));
        assert_eq!(sink.items[0].status, ItemStatus::Unsupported);
        assert_eq!(sink.items[0].size_bytes, 0);
        let target = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        assert_eq!(sink.items[1].source, Path::new("unknown.bin"));
        assert_eq!(sink.items[1].size_bytes, payload.len() as u64);
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Transferred {
                target: target.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        assert_eq!(fs::read(dest.join(target)).unwrap(), payload);
        // Copy mode: every source file is untouched, including the ignored
        // sidecar.
        assert_eq!(fs::read(source.join("unknown.bin")).unwrap(), payload);
        assert_eq!(fs::read(source.join("._sidecar")).unwrap(), b"sidecar");
        assert_eq!(fs::read(source.join("err.bin")).unwrap(), b"err");
        assert_eq!(media_count(&dest), 1);
    }

    // -----------------------------------------------------------------------
    // Target D: the `select_best_member` branches for explicit burst groups
    // without decodable images (fake bytes), covering Smart/Basic no-data
    // scores, stored-quality fallbacks, and the Off-mode photo-score
    // comparison.
    // -----------------------------------------------------------------------

    /// A two-frame card whose `.jpg` files share one explicit Apple burst id
    /// and (absent) camera identity, so they always group together. The
    /// frames are fake bytes: they never decode as images.
    fn cov17_burst_card(dir: &Path) -> PathBuf {
        let source = dir.join("card");
        write_file(&source, "a.jpg", b"aaa");
        write_file(&source, "b.jpg", b"bbb");
        source
    }

    /// Provider tagging both frames with `burst-1`; per-name capture dates
    /// keep the rendered targets distinct.
    fn cov17_burst_provider() -> TestProvider {
        TestProvider::new(Box::new(|p: &Path| -> Result<RawMetadata, MetadataError> {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let date = if name == "a.jpg" {
                "2012:09:09 07:36:10"
            } else {
                "2012:09:09 07:36:11"
            };
            let mut raw = raw_for(p, Some(date));
            raw.burst_id_apple = Some("burst-1".into());
            Ok(raw)
        }))
    }

    /// Smart mode without visual features or a decodable image: both frames
    /// score 0.0 with the smart-unavailable reason, the tie keeps the
    /// first frame, and the ranked record uses the smart model version.
    #[test]
    fn cov17_best_shot_smart_without_analysis_data() {
        let dir = tempdir().unwrap();
        let source = cov17_burst_card(dir.path());
        let dest = dir.path().join("Events");
        // No visual handler and fake bytes: neither stored features nor a
        // decoded image exist for either frame.
        let provider = cov17_burst_provider();
        let mut opts = options(&source, &dest, false);
        opts.best_shot_mode = BestShotMode::Smart;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (2, 1, 1));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert!(c.arithmetic_valid());

        // Both frames tie at 0.0, so the earlier member (a.jpg) is kept.
        let kept_a = "2012/09_Sep/2012-09-09/2012-09-09 07.36.10.jpg";
        assert_eq!(sink.items.len(), 2);
        assert_eq!(sink.items[0].source, Path::new("a.jpg"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: kept_a.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        assert_eq!(sink.items[1].source, Path::new("b.jpg"));
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Burst {
                kept: kept_a.into()
            }
        );

        assert_eq!(sink.best_shots.len(), 1);
        let record = &sink.best_shots[0];
        assert_eq!(record.mode, "smart");
        assert_eq!(record.profile, "auto");
        assert_eq!(record.model_version, crate::smartshot::SMART_MODEL_VERSION);
        assert_eq!(record.selected_source, Path::new("a.jpg"));
        assert_eq!(record.target.as_path(), Path::new(kept_a));
        assert_eq!(record.ranked.len(), 2);
        assert_eq!(record.ranked[0].source, Path::new("a.jpg"));
        assert_eq!(record.ranked[0].score, 0.0);
        assert_eq!(record.ranked[0].confidence, 0.0);
        assert!(record.ranked[0].face_details.is_empty());
        assert_eq!(
            record.ranked[0].reasons,
            vec![
                "no analysis data; smart analysis unavailable".to_string(),
                "top-ranked of 2 frame(s) in group".to_string(),
            ]
        );
        assert_eq!(record.ranked[1].source, Path::new("b.jpg"));
        assert_eq!(record.ranked[1].score, 0.0);
        assert_eq!(record.ranked[1].confidence, 0.0);
        assert_eq!(
            record.ranked[1].reasons,
            vec!["no analysis data; smart analysis unavailable".to_string()]
        );
        assert_eq!(fs::read(dest.join(kept_a)).unwrap(), b"aaa");
        assert_eq!(media_count(&dest), 1);
    }

    /// Basic mode with stored visual quality but no decodable image: both
    /// frames fall back to `basic_from_quality` (score `100*(q/(q+50))`,
    /// confidence 0.3), the tie keeps the first frame.
    #[test]
    fn cov17_best_shot_basic_falls_back_to_stored_quality() {
        let dir = tempdir().unwrap();
        let source = cov17_burst_card(dir.path());
        let dest = dir.path().join("Events");
        let provider = cov17_burst_provider().with_visual(|_| Some(feat(7, 5.0)));
        // Default options: best-shot mode Basic, skip_bursts true.
        let prepared = prepared(&options(&source, &dest, false), &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (2, 1, 1));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert!(c.arithmetic_valid());

        let kept_a = "2012/09_Sep/2012-09-09/2012-09-09 07.36.10.jpg";
        assert_eq!(sink.items.len(), 2);
        assert_eq!(sink.items[0].source, Path::new("a.jpg"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: kept_a.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        assert_eq!(sink.items[1].source, Path::new("b.jpg"));
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Burst {
                kept: kept_a.into()
            }
        );

        // Same expression as `basic_from_quality` for quality score 5.0.
        let expected_score = 100.0 * (5.0 / 55.0);
        assert_eq!(sink.best_shots.len(), 1);
        let record = &sink.best_shots[0];
        assert_eq!(record.mode, "basic");
        assert_eq!(record.profile, "auto");
        assert_eq!(record.model_version, crate::bestshot::BASIC_MODEL_VERSION);
        assert_eq!(record.selected_source, Path::new("a.jpg"));
        assert_eq!(record.target.as_path(), Path::new(kept_a));
        assert_eq!(record.ranked.len(), 2);
        assert_eq!(record.ranked[0].source, Path::new("a.jpg"));
        assert_eq!(record.ranked[0].score, expected_score);
        assert_eq!(record.ranked[0].confidence, 0.3);
        assert!(record.ranked[0].face_details.is_empty());
        assert_eq!(
            record.ranked[0].reasons,
            vec![
                "derived from existing visual quality".to_string(),
                "top-ranked of 2 frame(s) in group".to_string(),
            ]
        );
        assert_eq!(record.ranked[1].source, Path::new("b.jpg"));
        assert_eq!(record.ranked[1].score, expected_score);
        assert_eq!(record.ranked[1].confidence, 0.3);
        assert_eq!(
            record.ranked[1].reasons,
            vec!["derived from existing visual quality".to_string()]
        );
        assert_eq!(fs::read(dest.join(kept_a)).unwrap(), b"aaa");
        assert_eq!(media_count(&dest), 1);
    }

    /// Smart mode with stored visual quality but no decodable image: the
    /// basic fallback gains the smart-fallback reason and half confidence.
    #[test]
    fn cov17_best_shot_smart_falls_back_to_stored_quality() {
        let dir = tempdir().unwrap();
        let source = cov17_burst_card(dir.path());
        let dest = dir.path().join("Events");
        let provider = cov17_burst_provider().with_visual(|_| Some(feat(7, 5.0)));
        let mut opts = options(&source, &dest, false);
        opts.best_shot_mode = BestShotMode::Smart;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (2, 1, 1));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert!(c.arithmetic_valid());

        let kept_a = "2012/09_Sep/2012-09-09/2012-09-09 07.36.10.jpg";
        assert_eq!(sink.items.len(), 2);
        assert_eq!(sink.items[0].source, Path::new("a.jpg"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Transferred {
                target: kept_a.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        assert_eq!(sink.items[1].source, Path::new("b.jpg"));
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Burst {
                kept: kept_a.into()
            }
        );

        let expected_score = 100.0 * (5.0 / 55.0);
        assert_eq!(sink.best_shots.len(), 1);
        let record = &sink.best_shots[0];
        assert_eq!(record.mode, "smart");
        assert_eq!(record.model_version, crate::smartshot::SMART_MODEL_VERSION);
        assert_eq!(record.selected_source, Path::new("a.jpg"));
        assert_eq!(record.ranked.len(), 2);
        assert_eq!(record.ranked[0].source, Path::new("a.jpg"));
        assert_eq!(record.ranked[0].score, expected_score);
        // Halved fallback confidence: 0.3 * 0.5 clamped to [0, 1].
        assert_eq!(record.ranked[0].confidence, 0.3 * 0.5);
        assert!(record.ranked[0].face_details.is_empty());
        assert_eq!(
            record.ranked[0].reasons,
            vec![
                "derived from existing visual quality".to_string(),
                "smart model requires decoded image; technical fallback".to_string(),
                "top-ranked of 2 frame(s) in group".to_string(),
            ]
        );
        assert_eq!(record.ranked[1].source, Path::new("b.jpg"));
        assert_eq!(record.ranked[1].score, expected_score);
        assert_eq!(record.ranked[1].confidence, 0.3 * 0.5);
        assert_eq!(
            record.ranked[1].reasons,
            vec![
                "derived from existing visual quality".to_string(),
                "smart model requires decoded image; technical fallback".to_string(),
            ]
        );
        assert_eq!(fs::read(dest.join(kept_a)).unwrap(), b"aaa");
        assert_eq!(media_count(&dest), 1);
    }

    /// Off mode compares raw `photo_score` values: the higher-quality frame
    /// (b.jpg, 90 vs 10) is kept and no best-shot record is emitted.
    #[test]
    fn cov17_best_shot_off_keeps_highest_photo_score() {
        let dir = tempdir().unwrap();
        let source = cov17_burst_card(dir.path());
        let dest = dir.path().join("Events");
        let provider = cov17_burst_provider().with_visual(|p: &Path| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "a.jpg" {
                Some(feat(1, 10.0))
            } else {
                Some(feat(2, 90.0))
            }
        });
        let mut opts = options(&source, &dest, false);
        opts.best_shot_mode = BestShotMode::Off;
        let prepared = prepared(&opts, &provider);
        let mut sink = CollectSink::new();
        let cancel = AtomicBool::new(false);
        let res = execute(&prepared, &provider, &mut sink, &cancel);
        assert_eq!(
            (res.exit_code(), res.summary.status),
            (0, RunStatus::Completed)
        );
        let c = &res.summary.counters;
        assert_eq!((c.scanned, c.transferred, c.bursts), (2, 1, 1));
        assert_eq!((c.duplicates, c.failed, c.run_errors), (0, 0, 0));
        assert!(c.arithmetic_valid());

        // Legacy selection: no record; the higher photo_score (b.jpg) wins.
        assert!(sink.best_shots.is_empty());
        let kept_b = "2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg";
        assert_eq!(sink.items.len(), 2);
        assert_eq!(sink.items[0].source, Path::new("a.jpg"));
        assert_eq!(
            sink.items[0].status,
            ItemStatus::Burst {
                kept: kept_b.into()
            }
        );
        assert_eq!(sink.items[1].source, Path::new("b.jpg"));
        assert_eq!(
            sink.items[1].status,
            ItemStatus::Transferred {
                target: kept_b.into(),
                provenance: DateProvenance::ExifOriginal
            }
        );
        assert_eq!(fs::read(dest.join(kept_b)).unwrap(), b"bbb");
        assert!(!dest
            .join("2012/09_Sep/2012-09-09/2012-09-09 07.36.10.jpg")
            .exists());
        assert_eq!(media_count(&dest), 1);
    }
}

#[cfg(test)]
mod tests_source_digest {
    use super::tests_support::*;
    use super::*;
    use std::sync::atomic::AtomicBool;
    use tempfile::tempdir;

    /// Minimal prepared run for helper tests: roots point at scratch
    /// directories; the digest helper never reads these fields.
    fn helper_prepared(source: &Path, destination: &Path) -> PreparedRun {
        PreparedRun {
            source_root: source.to_path_buf(),
            destination_root: destination.to_path_buf(),
            dry_run: true,
            verify_duplicates: false,
            clean_source_duplicates: false,
            reclassify: false,
            inplace: false,
            skip_bursts: true,
            rebuild_index: false,
            log_file: None,
            log_level: LogLevel::Info,
            missing_date: MissingDatePolicy::Skip,
            mode: OperationMode::Copy,
            template: default_template(),
            burst_window_seconds: 2.0,
            burst_threshold: 12,
            best_shot_mode: BestShotMode::Basic,
            best_shot_profile: BestShotProfile::Auto,
        }
    }

    /// Minimal engine state: in-memory index, empty reservations and
    /// diagnostics, collecting sink, and an uncancelled flag.
    fn helper_state<'a>(
        prepared: &'a PreparedRun,
        sink: &'a mut CollectSink,
        cancel: &'a AtomicBool,
    ) -> EngineState<'a> {
        EngineState {
            prepared,
            index: Index::open_in_memory().unwrap(),
            _lock: None,
            reservations: NameReservations::new(false),
            diagnostics: IndexDiagnostics::default(),
            timings: Timings::default(),
            counters: RunCounters::default(),
            last_success_target: None,
            sink,
            cancel,
            report_write_error: None,
            sniffed_raw: HashMap::new(),
        }
    }

    /// A provided preflight digest is returned unchanged: the source is
    /// never hashed and the source hash byte counter stays at zero even
    /// though the file exists and would hash.
    #[test]
    fn source_digest_preflight_digest_skips_hashing() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("src");
        let dest = dir.path().join("dst");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let file = write_file(&source, "a.jpg", b"hashable content");
        let sig = signature_of_regular_file(&file).unwrap();
        let prepared = helper_prepared(&source, &dest);
        let cancel = AtomicBool::new(false);
        let mut sink = CollectSink::new();
        let mut state = helper_state(&prepared, &mut sink, &cancel);

        let preflight = [9u8; 32];
        let got =
            source_digest_for_transfer(&mut state, &file, &sig, Some(preflight)).expect("digest");
        assert_eq!(got, preflight);
        assert_eq!(state.diagnostics.source_hash_bytes_read, 0);
    }

    /// Without a preflight digest the file is hashed: the BLAKE3 digest of
    /// its contents is returned and `source_hash_bytes_read` grows by the
    /// exact file length.
    #[test]
    fn source_digest_missing_preflight_hashes_and_counts_bytes() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("src");
        let dest = dir.path().join("dst");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let contents = b"pixmov digest helper test";
        let file = write_file(&source, "b.jpg", contents);
        let sig = signature_of_regular_file(&file).unwrap();
        let prepared = helper_prepared(&source, &dest);
        let cancel = AtomicBool::new(false);
        let mut sink = CollectSink::new();
        let mut state = helper_state(&prepared, &mut sink, &cancel);

        let got = source_digest_for_transfer(&mut state, &file, &sig, None).expect("digest");
        assert_eq!(got, *blake3::hash(contents).as_bytes());
        assert_eq!(
            state.diagnostics.source_hash_bytes_read,
            contents.len() as u64
        );
    }

    /// A stale expected signature after hashing reports `Changed`, and the
    /// bytes hashed before the mismatch are still counted.
    #[test]
    fn source_digest_stale_signature_reports_changed() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("src");
        let dest = dir.path().join("dst");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let contents = b"stale signature contents";
        let file = write_file(&source, "c.jpg", contents);
        let sig = signature_of_regular_file(&file).unwrap();
        // Simulate a source that changed between signing and hashing: the
        // revalidated signature differs from the expected one.
        let stale = FileSignature {
            mtime_sec: sig.mtime_sec + 1,
            ..sig.clone()
        };
        let prepared = helper_prepared(&source, &dest);
        let cancel = AtomicBool::new(false);
        let mut sink = CollectSink::new();
        let mut state = helper_state(&prepared, &mut sink, &cancel);

        let err = source_digest_for_transfer(&mut state, &file, &stale, None)
            .expect_err("changed source");
        assert_eq!(err, SourceDigestError::Changed);
        assert_eq!(
            state.diagnostics.source_hash_bytes_read,
            contents.len() as u64
        );
    }

    /// A missing source with no preflight digest reports `Read` with the
    /// exact hashing error message; nothing is counted.
    #[test]
    fn source_digest_missing_source_reports_read_error() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("src");
        let dest = dir.path().join("dst");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let missing = source.join("missing.jpg");
        let dummy = FileSignature {
            size_bytes: 0,
            device_id: 0,
            file_id: 0,
            mtime_sec: 0,
            mtime_nsec: 0,
            ctime_sec: 0,
            ctime_nsec: 0,
        };
        let prepared = helper_prepared(&source, &dest);
        let cancel = AtomicBool::new(false);
        let mut sink = CollectSink::new();
        let mut state = helper_state(&prepared, &mut sink, &cancel);

        let err = source_digest_for_transfer(&mut state, &missing, &dummy, None)
            .expect_err("missing source");
        let expected = std::fs::File::open(&missing).unwrap_err().to_string();
        match err {
            SourceDigestError::Read(message) => assert_eq!(message, expected),
            other => panic!("expected Read variant, got {other:?}"),
        }
        assert_eq!(state.diagnostics.source_hash_bytes_read, 0);
    }
}
