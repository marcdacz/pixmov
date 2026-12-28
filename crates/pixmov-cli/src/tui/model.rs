//! TUI state and event reducer (part 1: state, events, activity log).
//!
//! This module is terminal-agnostic: it owns the run state and folds
//! [`TuiEvent`]s into it. Rendering and key handling are layered on top.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use pixmov_core::config::OperationMode;
use pixmov_core::report::{
    escape_path, escape_text, BestShotRecord, IndexDiagnostics, ItemRecord, ItemStatus,
    RunCounters, RunErrorRecord, RunPhase, RunStatus, RunSummary,
};

/// Maximum number of activity entries retained before the oldest is dropped.
pub const ACTIVITY_CAPACITY: usize = 2000;

/// Maximum retained entries per filter lane before the oldest is dropped.
pub const FILTER_CAPACITY: usize = 2000;

/// Number of one-second throughput buckets retained.
pub const THROUGHPUT_BUCKETS: usize = 60;

/// The category an activity entry belongs to, for filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityCategory {
    /// A file was copied or planned for copy.
    Copied,
    /// A file was skipped as a content duplicate.
    Duplicate,
    /// A file was skipped by the burst filter.
    Burst,
    /// A file was skipped as a similar duplicate.
    Similar,
    /// Generic skips (unsupported, missing date, special).
    Skipped,
    /// A file failed or a run-level error occurred.
    Error,
}

/// The activity-log filter selected by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityFilter {
    /// Show every category.
    All,
    /// Show only copied/planned items.
    Copied,
    /// Show only duplicate skips.
    Duplicates,
    /// Show only burst skips.
    Bursts,
    /// Show only similar skips.
    Similars,
    /// Show all skipped entries (duplicate, burst, similar, generic).
    Skipped,
    /// Show only errors.
    Errors,
}

impl ActivityFilter {
    /// The next filter in the cycle
    /// All -> Copied -> Duplicates -> Bursts -> Similars -> Skipped -> Errors -> All.
    pub fn next(self) -> Self {
        match self {
            ActivityFilter::All => ActivityFilter::Copied,
            ActivityFilter::Copied => ActivityFilter::Duplicates,
            ActivityFilter::Duplicates => ActivityFilter::Bursts,
            ActivityFilter::Bursts => ActivityFilter::Similars,
            ActivityFilter::Similars => ActivityFilter::Skipped,
            ActivityFilter::Skipped => ActivityFilter::Errors,
            ActivityFilter::Errors => ActivityFilter::All,
        }
    }

    /// The short label shown for this filter.
    pub fn label(self) -> &'static str {
        match self {
            ActivityFilter::All => "ALL",
            ActivityFilter::Copied => "COPIED",
            ActivityFilter::Duplicates => "DUPLICATES",
            ActivityFilter::Bursts => "BURSTS",
            ActivityFilter::Similars => "SIMILARS",
            ActivityFilter::Skipped => "SKIPPED",
            ActivityFilter::Errors => "ERRORS",
        }
    }

    /// Whether an entry of `category` is visible under this filter.
    pub fn matches(self, category: ActivityCategory) -> bool {
        match self {
            ActivityFilter::All => true,
            ActivityFilter::Copied => category == ActivityCategory::Copied,
            ActivityFilter::Duplicates => category == ActivityCategory::Duplicate,
            ActivityFilter::Bursts => category == ActivityCategory::Burst,
            ActivityFilter::Similars => category == ActivityCategory::Similar,
            ActivityFilter::Skipped => matches!(
                category,
                ActivityCategory::Duplicate
                    | ActivityCategory::Burst
                    | ActivityCategory::Similar
                    | ActivityCategory::Skipped
            ),
            ActivityFilter::Errors => category == ActivityCategory::Error,
        }
    }

    /// Lane index for this filter (All has no lane).
    fn lane(self) -> usize {
        match self {
            ActivityFilter::Copied => 0,
            ActivityFilter::Duplicates => 1,
            ActivityFilter::Bursts => 2,
            ActivityFilter::Similars => 3,
            ActivityFilter::Skipped => 4,
            ActivityFilter::Errors => 5,
            // All never indexes a lane; any index keeps the match exhaustive.
            ActivityFilter::All => 0,
        }
    }
}

/// Every filter that owns a retention lane, in lane-index order.
const FILTER_LANES: [ActivityFilter; 6] = [
    ActivityFilter::Copied,
    ActivityFilter::Duplicates,
    ActivityFilter::Bursts,
    ActivityFilter::Similars,
    ActivityFilter::Skipped,
    ActivityFilter::Errors,
];

/// One line of the scrolling activity log.
#[derive(Debug, Clone)]
pub struct ActivityEntry {
    /// Local wall-clock time the event was folded in.
    pub at: DateTime<Local>,
    /// Short outcome label (e.g. "COPY", "DUPLICATE", "ERROR").
    pub label: &'static str,
    /// Filter category of the entry.
    pub category: ActivityCategory,
    /// Escaped source path (or escaped error code for run errors).
    pub path: String,
    /// Escaped detail text (target, kept file, or message).
    pub info: String,
    /// Size of the source file in bytes (None for BEST-SHOT/RUN ERROR
    /// entries that have no single item size).
    pub size_bytes: Option<u64>,
}

/// The high-level status of a TUI-observed run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiStatus {
    /// The run is executing.
    Running,
    /// Cancellation was requested; the run is winding down.
    Cancelling,
    /// The run completed without errors.
    Completed,
    /// The run completed but recorded errors.
    PartialError,
    /// The run was interrupted before completion.
    Interrupted,
}

/// Immutable configuration the TUI was started with.
#[derive(Debug, Clone)]
pub struct TuiConfig {
    /// pixmov version string.
    pub version: String,
    /// Source root of the run.
    pub source: PathBuf,
    /// Destination root of the run.
    pub destination: PathBuf,
    /// Whether the run is a dry run.
    pub dry_run: bool,
    /// Whether verified files are copied (kept) or moved (sources removed).
    pub operation: OperationMode,
}

/// An event folded into the TUI state by the event pump.
#[derive(Debug, Clone)]
pub enum TuiEvent {
    /// The run entered a new phase.
    Phase(RunPhase),
    /// The source scan finished with these entry counts.
    SourceScanned {
        /// Total entries discovered.
        total_entries: usize,
        /// Photo entries discovered.
        photo_entries: usize,
    },
    /// Planning progress: `done` of `total` items planned.
    PlanningProgress {
        /// Items planned so far.
        done: usize,
        /// Total items to plan.
        total: usize,
    },
    /// One item outcome record.
    Item(ItemRecord),
    /// One best-shot selection record.
    BestShot(BestShotRecord),
    /// One run-level error record.
    RunError(RunErrorRecord),
    /// `n` events were dropped because the channel was full.
    Dropped(u64),
}

/// A key press interpreted by the TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiKey {
    /// Scroll up one row.
    Up,
    /// Scroll down one row.
    Down,
    /// Scroll up one page.
    PageUp,
    /// Scroll down one page.
    PageDown,
    /// Scroll to the top of the log.
    Home,
    /// Scroll to the tail of the log.
    End,
    /// Cycle the activity filter.
    Filter,
    /// Toggle errors-only mode.
    ToggleErrors,
    /// Toggle follow (freeze) mode.
    ToggleFreeze,
    /// Toggle the help overlay.
    Help,
    /// Quit the TUI, or cancel a running run.
    Quit,
    /// Cancel the run, or quit once finished.
    Cancel,
    /// Dismiss the current overlay.
    Escape,
}

/// The result of folding a [`TuiKey`] into the application state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyOutcome {
    /// Whether the TUI should exit.
    pub exit: bool,
    /// Whether a cancellation was requested.
    pub cancel: bool,
}

/// The full TUI application state for one run.
pub struct TuiApp {
    /// Configuration the TUI was started with.
    pub config: TuiConfig,
    /// Current run phase.
    pub phase: RunPhase,
    /// Current high-level status.
    pub status: TuiStatus,
    /// Total source entries, once the scan reports them.
    pub total_entries: Option<usize>,
    /// Photo entries, once the scan reports them.
    pub photo_entries: Option<usize>,
    /// Items planned so far.
    pub planning_done: usize,
    /// Total items to plan.
    pub planning_total: usize,
    /// Aggregate item counters so far.
    pub counters: RunCounters,
    /// Payload bytes skipped as duplicates, bursts, or similars.
    pub skipped_bytes: u64,
    /// Destination index diagnostics so far.
    pub diagnostics: IndexDiagnostics,
    /// Scrolling activity log, oldest first.
    pub activity: VecDeque<ActivityEntry>,
    /// Bounded retained activity per filter lane (indexed by
    /// `ActivityFilter::lane`), oldest first; entries cannot be evicted from
    /// a lane by activity in other categories.
    retained: [VecDeque<ActivityEntry>; 6],
    /// Number of events dropped by a full channel.
    pub dropped_events: u64,
    /// Active activity-log filter.
    pub filter: ActivityFilter,
    /// Errors-only override (ignores `filter` while set).
    pub errors_only: bool,
    /// Whether the help overlay is shown.
    pub show_help: bool,
    /// Whether the viewport follows the log tail.
    pub follow: bool,
    /// First visible activity row index.
    pub scroll_top: usize,
    /// Number of activity rows visible in the viewport.
    pub viewport_rows: usize,
    /// Monotonic instant the run started.
    pub started_at: Instant,
    /// Wall-clock time the run started.
    pub started_wall: DateTime<Local>,
    /// Latest monotonic instant folded into the state.
    pub last_now: Instant,
    /// Monotonic instant the current phase began.
    pub phase_started: Instant,
    /// Final summary, once the run reports one.
    pub final_summary: Option<RunSummary>,
    /// Start of the throughput bucket currently being filled.
    pub bucket_start: Instant,
    /// Files seen in the current throughput bucket.
    pub current_files: u64,
    /// Payload bytes seen in the current throughput bucket.
    pub current_bytes: u64,
    /// Completed per-second throughput buckets, oldest first.
    pub buckets: VecDeque<(u64, u64)>,
}

impl TuiApp {
    /// Create a fresh application state for `config`.
    pub fn new(config: TuiConfig) -> Self {
        let now = Instant::now();
        Self {
            config,
            phase: RunPhase::Setup,
            status: TuiStatus::Running,
            total_entries: None,
            photo_entries: None,
            planning_done: 0,
            planning_total: 0,
            counters: RunCounters::default(),
            skipped_bytes: 0,
            diagnostics: IndexDiagnostics::default(),
            activity: VecDeque::new(),
            retained: std::array::from_fn(|_| VecDeque::new()),
            dropped_events: 0,
            filter: ActivityFilter::All,
            errors_only: false,
            show_help: false,
            follow: true,
            scroll_top: 0,
            viewport_rows: 10,
            started_at: now,
            started_wall: Local::now(),
            last_now: now,
            phase_started: now,
            final_summary: None,
            bucket_start: now,
            current_files: 0,
            current_bytes: 0,
            buckets: VecDeque::new(),
        }
    }

    /// Seconds elapsed between run start and the latest folded instant,
    /// clamped to at least 1e-6 so rates never divide by zero.
    pub fn elapsed_seconds(&self) -> f64 {
        self.last_now
            .duration_since(self.started_at)
            .as_secs_f64()
            .max(1e-6)
    }

    /// The short status label shown in the status bar.
    pub fn status_label(&self) -> &'static str {
        match self.status {
            TuiStatus::Running => "RUNNING",
            TuiStatus::Cancelling => "CANCELLING",
            TuiStatus::Completed => "COMPLETED",
            TuiStatus::PartialError => "PARTIAL ERROR",
            TuiStatus::Interrupted => "INTERRUPTED",
        }
    }

    /// Mark the run as cancelling, if it is still running.
    pub fn mark_cancelling(&mut self) {
        if self.status == TuiStatus::Running {
            self.status = TuiStatus::Cancelling;
        }
    }

    /// Whether the run has reached a terminal state.
    pub fn finished(&self) -> bool {
        matches!(
            self.status,
            TuiStatus::Completed | TuiStatus::PartialError | TuiStatus::Interrupted
        ) || self.final_summary.is_some()
    }

    /// Set the activity viewport height, at least one row.
    pub fn set_viewport_rows(&mut self, rows: usize) {
        self.viewport_rows = rows.max(1);
    }

    /// Fold `event` in at the current instant.
    pub fn apply_event(&mut self, event: TuiEvent) {
        self.apply_event_at(event, Instant::now());
    }

    /// Fold `event` in at monotonic instant `now`.
    pub fn apply_event_at(&mut self, event: TuiEvent, now: Instant) {
        self.advance_throughput(now);
        if now > self.last_now {
            self.last_now = now;
        }
        match event {
            TuiEvent::Phase(phase) => {
                self.phase = phase;
                self.phase_started = now;
            }
            TuiEvent::SourceScanned {
                total_entries,
                photo_entries,
            } => {
                self.total_entries = Some(total_entries);
                self.photo_entries = Some(photo_entries);
            }
            TuiEvent::PlanningProgress { done, total } => {
                self.planning_done = done;
                self.planning_total = total;
            }
            TuiEvent::Item(record) => {
                self.counters.record_item(&record.status, record.size_bytes);
                let (label, category, info) = match &record.status {
                    ItemStatus::Transferred { target, provenance } => (
                        "COPY",
                        ActivityCategory::Copied,
                        format!("-> {} [{}]", escape_path(target), provenance),
                    ),
                    ItemStatus::WouldTransfer { target, provenance } => (
                        "PLAN",
                        ActivityCategory::Copied,
                        format!("-> {} [{}]", escape_path(target), provenance),
                    ),
                    ItemStatus::Moved { target, provenance } => (
                        "MOVE",
                        ActivityCategory::Copied,
                        format!("-> {} [{}]", escape_path(target), provenance),
                    ),
                    ItemStatus::WouldMove { target, provenance } => (
                        "PLAN MOVE",
                        ActivityCategory::Copied,
                        format!("-> {} [{}]", escape_path(target), provenance),
                    ),
                    ItemStatus::Duplicate { existing } => (
                        "DUPLICATE",
                        ActivityCategory::Duplicate,
                        format!("-> {}", escape_path(existing)),
                    ),
                    ItemStatus::DuplicateRemoved { existing } => (
                        "REMOVE-DUP",
                        ActivityCategory::Duplicate,
                        format!("-> {}", escape_path(existing)),
                    ),
                    ItemStatus::WouldRemoveDuplicate { existing } => (
                        "PLAN REM-DUP",
                        ActivityCategory::Duplicate,
                        format!("-> {}", escape_path(existing)),
                    ),
                    ItemStatus::Burst { kept } => (
                        "BURST",
                        ActivityCategory::Burst,
                        format!("-> {} [burst]", escape_path(kept)),
                    ),
                    ItemStatus::Similar { kept } => (
                        "SIMILAR",
                        ActivityCategory::Similar,
                        format!("-> {} [similar]", escape_path(kept)),
                    ),
                    ItemStatus::Unsupported => (
                        "UNSUPPORTED",
                        ActivityCategory::Skipped,
                        "[unsupported]".to_string(),
                    ),
                    ItemStatus::MissingDate => (
                        "MISSING-DATE",
                        ActivityCategory::Skipped,
                        "[missing-date]".to_string(),
                    ),
                    ItemStatus::Special => (
                        "SPECIAL",
                        ActivityCategory::Skipped,
                        "[special]".to_string(),
                    ),
                    ItemStatus::Failed { code, message } => (
                        "ERROR",
                        ActivityCategory::Error,
                        format!("[{}] {}", escape_text(code), escape_text(message)),
                    ),
                };
                self.push_activity(ActivityEntry {
                    at: Local::now(),
                    label,
                    category,
                    path: escape_path(&record.source),
                    info,
                    size_bytes: Some(record.size_bytes),
                });
                self.current_files += 1;
                if matches!(
                    category,
                    ActivityCategory::Duplicate
                        | ActivityCategory::Burst
                        | ActivityCategory::Similar
                        | ActivityCategory::Skipped
                ) {
                    self.skipped_bytes += record.size_bytes;
                }
                if category == ActivityCategory::Copied {
                    self.current_bytes += record.size_bytes;
                }
            }
            TuiEvent::BestShot(record) => {
                let selected = record
                    .ranked
                    .iter()
                    .find(|frame| frame.source == record.selected_source);
                let (score, confidence) = match selected {
                    Some(frame) => (frame.score, frame.confidence),
                    None => (0.0, 0.0),
                };
                self.push_activity(ActivityEntry {
                    at: Local::now(),
                    label: "BEST-SHOT",
                    category: ActivityCategory::Copied,
                    path: escape_path(&record.selected_source),
                    info: format!(
                        "-> {} [{} {} score {:.1} confidence {:.2}]",
                        escape_path(&record.target),
                        record.mode,
                        record.profile,
                        score,
                        confidence
                    ),
                    size_bytes: None,
                });
            }
            TuiEvent::RunError(record) => {
                self.counters.record_run_error();
                self.push_activity(ActivityEntry {
                    at: Local::now(),
                    label: "RUN ERROR",
                    category: ActivityCategory::Error,
                    path: escape_text(&record.code),
                    info: escape_text(&record.message),
                    size_bytes: None,
                });
            }
            TuiEvent::Dropped(count) => {
                self.dropped_events += count;
            }
        }
        if self.follow {
            self.scroll_top = self.max_scroll_top();
        }
    }

    /// Append `entry` to the activity log and to every filter lane whose
    /// filter matches its category.
    ///
    /// While paused (`follow == false`), the currently displayed buffer is
    /// allowed to grow without trimming so the visible rows stay anchored
    /// while new events append below them. Resuming follow trims all buffers
    /// back to capacity (see [`Self::trim_buffers`]).
    fn push_activity(&mut self, entry: ActivityEntry) {
        let active_lane = if self.follow {
            None
        } else if self.errors_only {
            Some(ActivityFilter::Errors.lane())
        } else {
            match self.filter {
                ActivityFilter::All => None,
                other => Some(other.lane()),
            }
        };
        let preserve_activity =
            !self.follow && !self.errors_only && self.filter == ActivityFilter::All;
        for lane_filter in FILTER_LANES {
            if lane_filter.matches(entry.category) {
                let lane_index = lane_filter.lane();
                let lane = &mut self.retained[lane_index];
                lane.push_back(entry.clone());
                if lane.len() > FILTER_CAPACITY && active_lane != Some(lane_index) {
                    lane.pop_front();
                }
            }
        }
        self.activity.push_back(entry);
        if self.activity.len() > ACTIVITY_CAPACITY && !preserve_activity {
            self.activity.pop_front();
        }
    }

    /// Trim every activity buffer back to its capacity, keeping the newest
    /// entries. Called whenever follow mode is (re-)enabled.
    fn trim_buffers(&mut self) {
        for lane in &mut self.retained {
            while lane.len() > FILTER_CAPACITY {
                lane.pop_front();
            }
        }
        while self.activity.len() > ACTIVITY_CAPACITY {
            self.activity.pop_front();
        }
    }

    /// Record the final summary of a finished run.
    pub fn finish(&mut self, summary: &RunSummary) {
        self.final_summary = Some(summary.clone());
        self.counters = summary.counters.clone();
        self.diagnostics = summary.diagnostics.clone();
        self.status = match summary.status {
            RunStatus::Completed => TuiStatus::Completed,
            RunStatus::PartialError => TuiStatus::PartialError,
            RunStatus::Interrupted => TuiStatus::Interrupted,
        };
        self.phase = RunPhase::Finishing;
        let total = summary.timings.total;
        let last_now = if total.is_zero() {
            self.last_now
        } else {
            self.started_at + total
        };
        self.last_now = last_now;
    }

    /// Advance the throughput buckets, closing whole seconds up to `now`.
    fn advance_throughput(&mut self, now: Instant) {
        while now.duration_since(self.bucket_start) >= Duration::from_secs(1) {
            self.buckets
                .push_back((self.current_files, self.current_bytes));
            if self.buckets.len() > THROUGHPUT_BUCKETS {
                self.buckets.pop_front();
            }
            self.current_files = 0;
            self.current_bytes = 0;
            self.bucket_start += Duration::from_secs(1);
        }
    }

    /// The activity entries passing the current filter, oldest first.
    /// Each filter reads its own bounded lane, so retained entries survive
    /// activity-capacity eviction; the All view reads the scrolling log.
    pub fn visible_activity(&self) -> Vec<&ActivityEntry> {
        if self.errors_only {
            return self.retained[ActivityFilter::Errors.lane()]
                .iter()
                .collect();
        }
        match self.filter {
            ActivityFilter::All => self.activity.iter().collect(),
            other => self.retained[other.lane()].iter().collect(),
        }
    }

    /// Whether any activity exists at all: in the scrolling log or in any
    /// retained lane.
    pub fn has_any_activity(&self) -> bool {
        !self.activity.is_empty() || self.retained.iter().any(|lane| !lane.is_empty())
    }

    /// Number of activity entries passing the current filter.
    pub fn filtered_len(&self) -> usize {
        self.visible_activity().len()
    }

    /// The largest valid `scroll_top` for the current filter and viewport.
    pub fn max_scroll_top(&self) -> usize {
        self.filtered_len().saturating_sub(self.viewport_rows)
    }

    /// Advance time-dependent state to `now`: close throughput buckets,
    /// update `last_now`, and snap to the log tail while following.
    pub fn tick(&mut self, now: Instant) {
        self.advance_throughput(now);
        if now > self.last_now {
            self.last_now = now;
        }
        if self.follow {
            self.scroll_top = self.max_scroll_top();
        }
    }

    /// Files per second in the last completed throughput bucket.
    pub fn current_files_per_sec(&self) -> f64 {
        self.buckets.back().map_or(0.0, |&(files, _)| files as f64)
    }

    /// Payload bytes per second in the last completed throughput bucket.
    pub fn current_bytes_per_sec(&self) -> f64 {
        self.buckets.back().map_or(0.0, |&(_, bytes)| bytes as f64)
    }

    /// Average files per second since the run started.
    pub fn average_files_per_sec(&self) -> f64 {
        self.counters.scanned as f64 / self.elapsed_seconds()
    }

    /// Average payload bytes per second since the run started.
    pub fn average_bytes_per_sec(&self) -> f64 {
        (self.counters.bytes_transferred + self.counters.bytes_planned) as f64
            / self.elapsed_seconds()
    }

    /// Per-second file counts for the chart: 60 entries, left-padded with
    /// zeros, ending with the most recent bucket values.
    pub fn chart_values(&self) -> Vec<u64> {
        let mut values = vec![0u64; THROUGHPUT_BUCKETS.saturating_sub(self.buckets.len())];
        values.extend(self.buckets.iter().map(|&(files, _)| files));
        values
    }

    /// Per-column throughput values for a chart of `width` columns.
    /// The 60 one-second buckets are resampled to the terminal chart width:
    /// wider charts repeat/interpolate columns across the full timeline; narrower
    /// charts aggregate adjacent buckets by max so peaks are preserved.
    pub fn chart_values_for_width(&self, width: usize) -> Vec<u64> {
        if width == 0 {
            return Vec::new();
        }
        let base = self.chart_values();
        let buckets = base.len();
        if width <= buckets {
            (0..width)
                .map(|i| {
                    let start = i * buckets / width;
                    let end = (((i + 1) * buckets) / width).max(start + 1).min(buckets);
                    base[start..end].iter().max().copied().unwrap_or(0)
                })
                .collect()
        } else {
            (0..width)
                .map(|i| base[(i * buckets / width).min(buckets - 1)])
                .collect()
        }
    }

    /// Current phase progress as `(done, total)`, when meaningful.
    pub fn progress(&self) -> Option<(u64, u64)> {
        match self.phase {
            RunPhase::Planning if self.planning_total > 0 => {
                Some((self.planning_done as u64, self.planning_total as u64))
            }
            RunPhase::Processing => match self.total_entries {
                Some(total) if total > 0 => {
                    Some((self.counters.scanned.min(total as u64), total as u64))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Current phase progress as a percentage clamped to `0.0..=100.0`.
    pub fn progress_percent(&self) -> Option<f64> {
        self.progress().map(|(done, total)| {
            if total == 0 {
                0.0
            } else {
                ((done as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
            }
        })
    }

    /// Estimated seconds until the current phase completes, if determinable.
    pub fn eta_seconds(&self) -> Option<f64> {
        let (done, total) = self.progress()?;
        if done == 0 {
            return None;
        }
        let phase_elapsed = self
            .last_now
            .duration_since(self.phase_started)
            .as_secs_f64();
        if phase_elapsed <= 0.0 {
            return None;
        }
        if done >= total {
            Some(0.0)
        } else {
            Some((total - done) as f64 / (done as f64 / phase_elapsed))
        }
    }

    /// Item failures plus run-level errors.
    pub fn total_errors(&self) -> u64 {
        self.counters.failed + self.counters.run_errors
    }

    /// Items skipped for any reason: duplicates, bursts, similars,
    /// unsupported, missing dates, or special.
    pub fn total_skipped(&self) -> u64 {
        self.counters.duplicates
            + self.counters.bursts
            + self.counters.similars
            + self.counters.unsupported
            + self.counters.missing_date
            + self.counters.special
    }

    /// Number of activity entries passing the current filter.
    pub fn visible_len(&self) -> usize {
        self.visible_activity().len()
    }

    /// Scroll the viewport up by `lines`, unfreezing from the tail first.
    pub fn scroll_up(&mut self, lines: usize) {
        if self.follow {
            self.scroll_top = self.max_scroll_top();
            self.follow = false;
        }
        self.scroll_top = self.scroll_top.saturating_sub(lines);
    }

    /// Scroll the viewport down by `lines`, re-enabling follow at the tail.
    pub fn scroll_down(&mut self, lines: usize) {
        if self.follow {
            return;
        }
        self.scroll_top = (self.scroll_top + lines).min(self.max_scroll_top());
        if self.scroll_top == self.max_scroll_top() {
            self.follow = true;
            self.trim_buffers();
            self.scroll_top = self.max_scroll_top();
        }
    }

    /// Scroll to the top of the activity log and unfollow.
    pub fn scroll_home(&mut self) {
        self.follow = false;
        self.scroll_top = 0;
    }

    /// Scroll to the tail of the activity log and follow it.
    pub fn scroll_end(&mut self) {
        self.follow = true;
        self.trim_buffers();
        self.scroll_top = self.max_scroll_top();
    }

    /// Toggle follow mode, always snapping to the tail.
    pub fn toggle_freeze(&mut self) {
        if self.follow {
            self.follow = false;
            self.scroll_top = self.max_scroll_top();
        } else {
            self.follow = true;
            self.trim_buffers();
            self.scroll_top = self.max_scroll_top();
        }
    }

    /// Cycle to the next activity filter and snap to the tail.
    pub fn toggle_filter(&mut self) {
        self.filter = self.filter.next();
        self.follow = true;
        self.trim_buffers();
        self.scroll_top = self.max_scroll_top();
    }

    /// Toggle the errors-only override and snap to the tail.
    pub fn toggle_errors_only(&mut self) {
        self.errors_only = !self.errors_only;
        self.follow = true;
        self.trim_buffers();
        self.scroll_top = self.max_scroll_top();
    }

    /// Toggle the help overlay.
    pub fn toggle_help(&mut self) {
        self.show_help = !self.show_help;
    }

    /// Fold a key press into the state, returning the resulting outcome.
    pub fn handle_key(&mut self, key: TuiKey) -> KeyOutcome {
        if self.show_help && matches!(key, TuiKey::Help | TuiKey::Escape) {
            self.show_help = false;
            return KeyOutcome {
                exit: false,
                cancel: false,
            };
        }
        match key {
            TuiKey::Up => self.scroll_up(1),
            TuiKey::Down => self.scroll_down(1),
            TuiKey::PageUp => self.scroll_up(self.viewport_rows.max(1)),
            TuiKey::PageDown => self.scroll_down(self.viewport_rows.max(1)),
            TuiKey::Home => self.scroll_home(),
            TuiKey::End => self.scroll_end(),
            TuiKey::Filter => self.toggle_filter(),
            TuiKey::ToggleErrors => self.toggle_errors_only(),
            TuiKey::ToggleFreeze => self.toggle_freeze(),
            TuiKey::Help => self.toggle_help(),
            TuiKey::Escape => {}
            TuiKey::Quit | TuiKey::Cancel => {
                if self.finished() {
                    return KeyOutcome {
                        exit: true,
                        cancel: false,
                    };
                }
                self.mark_cancelling();
                return KeyOutcome {
                    exit: false,
                    cancel: true,
                };
            }
        }
        KeyOutcome {
            exit: false,
            cancel: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::item;
    use pixmov_core::metadata::DateProvenance;
    use pixmov_core::report::{BestShotFrameRecord, BestShotRecord, Timings};
    fn app() -> TuiApp {
        TuiApp::new(TuiConfig {
            version: "0.1.0".into(),
            source: PathBuf::from("/src"),
            destination: PathBuf::from("/dst"),
            dry_run: false,
            operation: OperationMode::Copy,
        })
    }
    fn best_shot() -> TuiEvent {
        TuiEvent::BestShot(BestShotRecord {
            mode: "basic".into(),
            profile: "auto".into(),
            model_version: "basic-technical-v1".into(),
            selected_source: PathBuf::from("card/b.jpg"),
            target: PathBuf::from("2012-09-09 07.36.11.jpg"),
            ranked: vec![
                BestShotFrameRecord {
                    source: PathBuf::from("card/b.jpg"),
                    score: 92.34,
                    confidence: 0.95,
                    reasons: vec!["good technical quality".into()],
                    face_details: vec![],
                },
                BestShotFrameRecord {
                    source: PathBuf::from("card/a.jpg"),
                    score: 81.2,
                    confidence: 0.8,
                    reasons: vec!["soft focus".into()],
                    face_details: vec![],
                },
            ],
        })
    }
    fn summary(status: RunStatus) -> RunSummary {
        RunSummary {
            status,
            dry_run: false,
            operation: OperationMode::Copy,
            counters: RunCounters::default(),
            diagnostics: IndexDiagnostics::default(),
            timings: Timings::default(),
            started_at: chrono::Utc::now(),
            finished_at: chrono::Utc::now(),
        }
    }
    #[test]
    fn events_metrics_progress_and_finish() {
        let mut app = app();
        let t0 = app.started_at;
        let t2 = t0 + Duration::from_secs(2);
        app.apply_event_at(TuiEvent::Phase(RunPhase::Planning), t0);
        app.apply_event_at(
            TuiEvent::SourceScanned {
                total_entries: 8,
                photo_entries: 8,
            },
            t0,
        );
        app.apply_event_at(TuiEvent::PlanningProgress { done: 0, total: 8 }, t0);
        assert_eq!(app.progress(), Some((0, 8)));
        app.apply_event_at(TuiEvent::PlanningProgress { done: 4, total: 8 }, t2);
        assert_eq!(app.progress(), Some((4, 8)));
        assert!((app.progress_percent().unwrap() - 50.0).abs() < 0.01);
        assert!((app.eta_seconds().unwrap() - 2.0).abs() < 0.01);
        app.apply_event_at(TuiEvent::Phase(RunPhase::Processing), t2);
        assert_eq!(app.progress(), Some((0, 8)));
        let exif = DateProvenance::ExifOriginal;
        let events: Vec<TuiEvent> = vec![
            item(
                "alpha.jpg",
                ItemStatus::Transferred {
                    target: PathBuf::from("kept.jpg"),
                    provenance: exif,
                },
                100,
            ),
            item(
                "b.jpg",
                ItemStatus::WouldTransfer {
                    target: PathBuf::from("plan.jpg"),
                    provenance: exif,
                },
                10,
            ),
            item(
                "c.jpg",
                ItemStatus::Duplicate {
                    existing: PathBuf::from("old.jpg"),
                },
                50,
            ),
            item(
                "d.jpg",
                ItemStatus::Burst {
                    kept: PathBuf::from("kept.jpg"),
                },
                40,
            ),
            item(
                "e.jpg",
                ItemStatus::Similar {
                    kept: PathBuf::from("kept.jpg"),
                },
                30,
            ),
            item("f.jpg", ItemStatus::Unsupported, 5),
            item("g.jpg", ItemStatus::MissingDate, 7),
            item("h.jpg", ItemStatus::Special, 11),
            item(
                "i.jpg",
                ItemStatus::Failed {
                    code: "E".into(),
                    message: "bad".into(),
                },
                0,
            ),
            TuiEvent::RunError(RunErrorRecord {
                code: "R".into(),
                message: "run".into(),
            }),
        ];
        for event in events {
            app.apply_event_at(event, t2);
        }
        let c = &app.counters;
        assert_eq!((c.scanned, c.transferred, c.would_transfer), (9, 1, 1));
        assert_eq!((c.duplicates, c.bursts, c.similars), (1, 1, 1));
        assert_eq!((c.unsupported, c.missing_date, c.special), (1, 1, 1));
        assert_eq!(
            (c.failed, c.run_errors, c.bytes_transferred, c.bytes_planned),
            (1, 1, 100, 10)
        );
        assert!(c.arithmetic_valid());
        assert_eq!(
            (app.skipped_bytes, app.total_errors(), app.total_skipped()),
            (143, 2, 6)
        );
        assert_eq!((app.activity.len(), app.visible_activity().len()), (10, 10));
        let first = app.activity.front().unwrap();
        assert_eq!(
            (first.label, first.category),
            ("COPY", ActivityCategory::Copied)
        );
        assert!(first.path.starts_with('a'));
        app.toggle_filter();
        app.toggle_filter();
        assert_eq!(
            (app.filter, app.visible_activity().len()),
            (ActivityFilter::Duplicates, 1)
        );
        for _ in 0..4 {
            app.toggle_filter();
            if app.filter == ActivityFilter::Skipped {
                // dup, burst, similar, unsupported, missing-date, special.
                assert_eq!(app.visible_activity().len(), 6);
            }
        }
        assert_eq!(
            (app.filter, app.visible_activity().len()),
            (ActivityFilter::Errors, 2)
        );
        app.toggle_errors_only();
        assert!(app.errors_only && app.visible_activity().len() == 2);
        app.toggle_help();
        assert!(app.show_help);
        let mut partial = summary(RunStatus::PartialError);
        partial.counters = RunCounters {
            scanned: 1,
            failed: 1,
            ..Default::default()
        };
        partial.timings.total = Duration::from_millis(500);
        app.finish(&partial);
        assert!(app.finished());
        assert_eq!(
            (app.status, app.phase, app.counters.failed),
            (TuiStatus::PartialError, RunPhase::Finishing, 1)
        );
    }
    #[test]
    fn move_events_labels_counters_and_filter() {
        let mut app = app();
        let t0 = app.started_at;
        let exif = DateProvenance::ExifOriginal;
        app.apply_event_at(
            item(
                "a.jpg",
                ItemStatus::Moved {
                    target: PathBuf::from("x.jpg"),
                    provenance: exif,
                },
                100,
            ),
            t0,
        );
        app.apply_event_at(
            item(
                "b.jpg",
                ItemStatus::WouldMove {
                    target: PathBuf::from("y.jpg"),
                    provenance: exif,
                },
                30,
            ),
            t0,
        );
        // Labels and categories match the copy equivalents.
        let entries: Vec<_> = app.activity.iter().map(|e| (e.label, e.category)).collect();
        assert_eq!(
            entries,
            vec![
                ("MOVE", ActivityCategory::Copied),
                ("PLAN MOVE", ActivityCategory::Copied),
            ]
        );
        assert_eq!(app.activity[0].info, "-> x.jpg [exif-original]");
        assert_eq!(app.activity[1].info, "-> y.jpg [exif-original]");
        // Counters and byte accounting follow the move counters.
        let c = &app.counters;
        assert_eq!((c.scanned, c.moved, c.would_move), (2, 1, 1));
        assert_eq!((app.current_files, app.current_bytes), (2, 130));
        // Both entries are visible under the Copied filter.
        app.toggle_filter();
        assert_eq!(app.filter, ActivityFilter::Copied);
        assert_eq!(app.visible_activity().len(), 2);
    }
    #[test]
    fn duplicate_removal_labels_counters_and_filter() {
        let mut app = app();
        let t0 = app.started_at;
        app.apply_event_at(
            item(
                "a.jpg",
                ItemStatus::DuplicateRemoved {
                    existing: PathBuf::from("x.jpg"),
                },
                20,
            ),
            t0,
        );
        app.apply_event_at(
            item(
                "b.jpg",
                ItemStatus::WouldRemoveDuplicate {
                    existing: PathBuf::from("y.jpg"),
                },
                30,
            ),
            t0,
        );
        // Labels distinguish removed from planned removals; both are
        // duplicate-class entries pointing at the kept destination file.
        let entries: Vec<_> = app.activity.iter().map(|e| (e.label, e.category)).collect();
        assert_eq!(
            entries,
            vec![
                ("REMOVE-DUP", ActivityCategory::Duplicate),
                ("PLAN REM-DUP", ActivityCategory::Duplicate),
            ]
        );
        assert_eq!(app.activity[0].info, "-> x.jpg");
        assert_eq!(app.activity[1].info, "-> y.jpg");
        // Counters: both are duplicates, with removal tracked separately.
        let c = &app.counters;
        assert_eq!(
            (
                c.scanned,
                c.duplicates,
                c.duplicates_removed,
                c.would_remove_duplicate
            ),
            (2, 2, 1, 1)
        );
        assert!(c.arithmetic_valid());
        // Removed duplicate sources count toward skipped payload bytes.
        assert_eq!(app.skipped_bytes, 50);
        // Visible under the Duplicates filter...
        app.toggle_filter();
        app.toggle_filter();
        assert_eq!(app.filter, ActivityFilter::Duplicates);
        assert_eq!(app.visible_activity().len(), 2);
        // ...and under the Skipped filter.
        let mut saw_skipped = false;
        for _ in 0..5 {
            app.toggle_filter();
            if app.filter == ActivityFilter::Skipped {
                saw_skipped = true;
                assert_eq!(app.visible_activity().len(), 2);
            }
        }
        assert!(saw_skipped);
    }
    #[test]
    fn throughput_rates_buckets_and_chart_values() {
        let mut thr = app();
        let t0 = thr.started_at;
        assert!(thr.progress().is_none());
        let ok = item(
            "f.jpg",
            ItemStatus::Transferred {
                target: PathBuf::from("t.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            100,
        );
        for _ in 0..4 {
            thr.apply_event_at(ok.clone(), t0);
        }
        thr.tick(t0 + Duration::from_secs(1));
        assert_eq!(
            (thr.buckets.len(), thr.buckets.back()),
            (1, Some(&(4u64, 400u64)))
        );
        assert!((thr.current_files_per_sec() - 4.0).abs() < f64::EPSILON);
        assert!((thr.current_bytes_per_sec() - 400.0).abs() < f64::EPSILON);
        for _ in 0..2 {
            thr.apply_event_at(ok.clone(), t0 + Duration::from_secs(1));
        }
        thr.tick(t0 + Duration::from_secs(2));
        assert_eq!(
            (thr.buckets.len(), thr.buckets.back()),
            (2, Some(&(2u64, 200u64)))
        );
        let chart = thr.chart_values();
        assert_eq!(chart.len(), THROUGHPUT_BUCKETS);
        assert_eq!(
            (chart[THROUGHPUT_BUCKETS - 2], chart[THROUGHPUT_BUCKETS - 1]),
            (4, 2)
        );
        assert!(thr.average_files_per_sec() > 0.0);
    }
    #[test]
    fn scrolling_follow_and_freeze_behavior() {
        let mut app = app();
        app.set_viewport_rows(3);
        let t0 = app.started_at;
        let skip = item("f.jpg", ItemStatus::Unsupported, 0);
        for _ in 0..5 {
            app.apply_event_at(skip.clone(), t0);
        }
        assert!(app.follow && app.scroll_top == 2 && app.max_scroll_top() == 2);
        app.scroll_up(1);
        assert!(!app.follow && app.scroll_top == 1);
        app.scroll_home();
        assert_eq!(app.scroll_top, 0);
        app.scroll_down(1);
        assert_eq!(app.scroll_top, 1);
        app.scroll_end();
        assert!(app.follow && app.scroll_top == 2);
        app.toggle_freeze();
        assert!(!app.follow && app.scroll_top == 2);
        app.apply_event_at(skip.clone(), t0);
        assert!(!app.follow && app.scroll_top == 2);
        app.scroll_down(10);
        assert!(app.follow && app.scroll_top == 3 && app.max_scroll_top() == 3);
    }
    #[test]
    fn keys_cancel_quit_help_and_navigation() {
        let mut app = app();
        app.set_viewport_rows(3);
        let t0 = app.started_at;
        let skip = item("f.jpg", ItemStatus::Unsupported, 0);
        for _ in 0..6 {
            app.apply_event_at(skip.clone(), t0);
        }
        app.scroll_end();
        assert!(app.follow && app.scroll_top == 3 && app.max_scroll_top() == 3);
        let out = app.handle_key(TuiKey::Quit);
        assert!(out.cancel && !out.exit);
        assert_eq!(app.status, TuiStatus::Cancelling);
        app.finish(&summary(RunStatus::Completed));
        let out = app.handle_key(TuiKey::Quit);
        assert!(out.exit && !out.cancel);
        app.handle_key(TuiKey::Help);
        assert!(app.show_help);
        app.handle_key(TuiKey::Escape);
        assert!(!app.show_help);
        for (key, top, follow) in [
            (TuiKey::Home, 0, false),
            (TuiKey::Down, 1, false),
            (TuiKey::Up, 0, false),
            (TuiKey::PageDown, 3, true),
            (TuiKey::PageUp, 0, false),
            (TuiKey::End, 3, true),
        ] {
            app.handle_key(key);
            assert_eq!(app.scroll_top, top);
            assert_eq!(app.follow, follow);
        }
        app.handle_key(TuiKey::ToggleErrors);
        assert!(app.errors_only);
        app.handle_key(TuiKey::ToggleErrors);
        assert!(!app.errors_only);
        app.handle_key(TuiKey::Filter);
        assert_eq!(app.filter, ActivityFilter::Copied);
    }
    #[test]
    fn activity_capacity_evicts_oldest_entries() {
        let mut app = app();
        let t0 = app.started_at;
        let skip = item("f.jpg", ItemStatus::Unsupported, 0);
        for _ in 0..ACTIVITY_CAPACITY + 5 {
            app.apply_event_at(skip.clone(), t0);
        }
        assert_eq!(app.activity.len(), ACTIVITY_CAPACITY);
    }
    #[test]
    fn chart_values_for_width_resamples_to_terminal_width() {
        // Sparse runs stay zero-padded on the left and still reach the last
        // bucket value in the final columns. (Built first: `app` below shadows
        // the `app()` helper.)
        let mut sparse = app();
        for files in [5u64, 6, 7] {
            sparse.buckets.push_back((files, 0));
        }
        let sparse_wide = sparse.chart_values_for_width(120);
        assert_eq!(sparse_wide.len(), 120);
        assert_eq!(sparse_wide[0], 0);
        assert_eq!(sparse_wide[119], 7);
        let mut app = app();
        // Sixty distinct buckets, oldest first: files 1..=60.
        for files in 1..=60u64 {
            app.buckets.push_back((files, files * 10));
        }
        // Full-width charts match the raw per-second values exactly.
        assert_eq!(
            app.chart_values_for_width(THROUGHPUT_BUCKETS),
            app.chart_values()
        );
        // Wider charts stretch the timeline: first column oldest, last newest,
        // and values never decrease across the chart.
        let wide = app.chart_values_for_width(120);
        assert_eq!(wide.len(), 120);
        assert_eq!((wide[0], wide[119]), (1, 60));
        assert!(
            wide.windows(2).all(|pair| pair[0] <= pair[1]),
            "wide chart should be non-decreasing: {wide:?}"
        );
        // Narrower charts aggregate by max, preserving the newest peak.
        let narrow = app.chart_values_for_width(30);
        assert_eq!(narrow.len(), 30);
        assert_eq!(narrow[29], 60);
        // Degenerate width is empty.
        assert!(app.chart_values_for_width(0).is_empty());
    }
    #[test]
    fn best_shot_event_folds_activity_without_counting_items() {
        let mut app = app();
        let t0 = app.started_at;
        let event = best_shot();
        app.apply_event_at(event.clone(), t0);
        assert_eq!(app.activity.len(), 1);
        let entry = app.activity.back().unwrap();
        assert_eq!(entry.label, "BEST-SHOT");
        assert_eq!(entry.category, ActivityCategory::Copied);
        assert_eq!(entry.path, "card/b.jpg");
        assert_eq!(
            entry.info,
            "-> 2012-09-09 07.36.11.jpg [basic auto score 92.3 confidence 0.95]"
        );
        assert_eq!(entry.size_bytes, None);
        // Best shots are not item copies: counters and byte totals stay put.
        assert_eq!(app.counters, RunCounters::default());
        assert_eq!(
            (app.current_files, app.current_bytes, app.skipped_bytes),
            (0, 0, 0)
        );
        // Visible under the All filter and under Copied after one toggle.
        assert_eq!(app.visible_activity().len(), 1);
        app.toggle_filter();
        assert_eq!(app.filter, ActivityFilter::Copied);
        assert_eq!(app.visible_activity().len(), 1);
        // A selection with no ranked match falls back to zeroed values.
        let mut unmatched = match &event {
            TuiEvent::BestShot(record) => record.clone(),
            _ => unreachable!(),
        };
        unmatched.selected_source = PathBuf::from("card/missing.jpg");
        app.apply_event_at(TuiEvent::BestShot(unmatched), t0);
        let entry = app.activity.back().unwrap();
        assert_eq!(entry.path, "card/missing.jpg");
        assert_eq!(
            entry.info,
            "-> 2012-09-09 07.36.11.jpg [basic auto score 0.0 confidence 0.00]"
        );
        // Capacity trimming keeps the log bounded.
        for _ in 0..ACTIVITY_CAPACITY + 5 {
            app.apply_event_at(event.clone(), t0);
        }
        assert_eq!(app.activity.len(), ACTIVITY_CAPACITY);
    }
    #[test]
    fn errors_survive_activity_capacity_eviction() {
        let mut app = app();
        let t0 = app.started_at;
        // An early error is logged before the activity log fills up.
        app.apply_event_at(
            TuiEvent::RunError(RunErrorRecord {
                code: "E1".into(),
                message: "early error".into(),
            }),
            t0,
        );
        // Normal activity evicts the early error from the activity log.
        let skip = item("f.jpg", ItemStatus::Unsupported, 0);
        for _ in 0..ACTIVITY_CAPACITY + 5 {
            app.apply_event_at(skip.clone(), t0);
        }
        assert!(!app.activity.iter().any(|e| e.path == "E1"));
        // A later error is logged after the eviction.
        app.apply_event_at(
            TuiEvent::RunError(RunErrorRecord {
                code: "E2".into(),
                message: "late error".into(),
            }),
            t0,
        );
        // Both errors are retained in the dedicated lane, oldest first.
        let lane = &app.retained[ActivityFilter::Errors.lane()];
        assert_eq!(lane.len(), 2);
        assert!(lane.iter().all(|e| e.category == ActivityCategory::Error));
        let retained: Vec<&str> = lane.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(retained, vec!["E1", "E2"]);
        // The ERRORS filter returns both retained errors without the
        // errors-only toggle, while the recent error is still in activity.
        app.filter = ActivityFilter::Errors;
        assert!(!app.errors_only);
        let visible: Vec<&str> = app
            .visible_activity()
            .iter()
            .map(|e| e.path.as_str())
            .collect();
        assert_eq!(visible, vec!["E1", "E2"]);
        assert!(app.activity.iter().any(|e| e.path == "E2"));
        // The errors-only view returns both retained errors too.
        app.errors_only = true;
        let visible: Vec<&str> = app
            .visible_activity()
            .iter()
            .map(|e| e.path.as_str())
            .collect();
        assert_eq!(visible, vec!["E1", "E2"]);
        // Under the All filter only the recent error remains from activity.
        app.errors_only = false;
        app.filter = ActivityFilter::All;
        let in_activity: Vec<&str> = app
            .activity
            .iter()
            .filter(|e| e.category == ActivityCategory::Error)
            .map(|e| e.path.as_str())
            .collect();
        assert_eq!(in_activity, vec!["E2"]);
        let visible: Vec<&str> = app
            .visible_activity()
            .iter()
            .filter(|e| e.category == ActivityCategory::Error)
            .map(|e| e.path.as_str())
            .collect();
        assert_eq!(visible, vec!["E2"]);
    }
    #[test]
    fn error_retention_is_bounded() {
        let mut app = app();
        let t0 = app.started_at;
        for i in 0..FILTER_CAPACITY + 5 {
            app.apply_event_at(
                TuiEvent::RunError(RunErrorRecord {
                    code: format!("C{i}"),
                    message: format!("error {i}"),
                }),
                t0,
            );
        }
        let lane = &app.retained[ActivityFilter::Errors.lane()];
        assert_eq!(lane.len(), FILTER_CAPACITY);
        // The five oldest errors were evicted; the retained window slid.
        assert_eq!(lane.front().unwrap().path, "C5");
        assert_eq!(
            lane.back().unwrap().path,
            format!("C{}", FILTER_CAPACITY + 4)
        );
    }
    /// An event whose category matches `lane`'s filter class, with a unique
    /// path `f{i}`.
    fn lane_event(lane: ActivityFilter, i: usize) -> TuiEvent {
        match lane {
            ActivityFilter::Copied => item(
                &format!("f{i}"),
                ItemStatus::Transferred {
                    target: PathBuf::from("kept.jpg"),
                    provenance: DateProvenance::ExifOriginal,
                },
                0,
            ),
            ActivityFilter::Duplicates => item(
                &format!("f{i}"),
                ItemStatus::Duplicate {
                    existing: PathBuf::from("old.jpg"),
                },
                0,
            ),
            ActivityFilter::Bursts => item(
                &format!("f{i}"),
                ItemStatus::Burst {
                    kept: PathBuf::from("kept.jpg"),
                },
                0,
            ),
            ActivityFilter::Similars => item(
                &format!("f{i}"),
                ItemStatus::Similar {
                    kept: PathBuf::from("kept.jpg"),
                },
                0,
            ),
            ActivityFilter::Skipped => item(&format!("f{i}"), ItemStatus::Unsupported, 0),
            ActivityFilter::Errors => TuiEvent::RunError(RunErrorRecord {
                code: format!("f{i}"),
                message: format!("error {i}"),
            }),
            ActivityFilter::All => unreachable!("All has no lane"),
        }
    }
    #[test]
    fn all_filters_retain_history_after_eviction() {
        let mut retained_app = app();
        let t0 = retained_app.started_at;
        let exif = DateProvenance::ExifOriginal;
        // A diverse batch: one entry per category class.
        retained_app.apply_event_at(
            item(
                "a.jpg",
                ItemStatus::Transferred {
                    target: PathBuf::from("kept.jpg"),
                    provenance: exif,
                },
                10,
            ),
            t0,
        );
        retained_app.apply_event_at(
            item(
                "dup.jpg",
                ItemStatus::Duplicate {
                    existing: PathBuf::from("old.jpg"),
                },
                5,
            ),
            t0,
        );
        retained_app.apply_event_at(
            item(
                "burst.jpg",
                ItemStatus::Burst {
                    kept: PathBuf::from("kept.jpg"),
                },
                6,
            ),
            t0,
        );
        retained_app.apply_event_at(
            item(
                "sim.jpg",
                ItemStatus::Similar {
                    kept: PathBuf::from("kept.jpg"),
                },
                7,
            ),
            t0,
        );
        retained_app.apply_event_at(item("uns.jpg", ItemStatus::Unsupported, 8), t0);
        retained_app.apply_event_at(
            item(
                "fail.jpg",
                ItemStatus::Failed {
                    code: "E".into(),
                    message: "bad".into(),
                },
                0,
            ),
            t0,
        );
        retained_app.apply_event_at(
            TuiEvent::RunError(RunErrorRecord {
                code: "R".into(),
                message: "run".into(),
            }),
            t0,
        );
        // Flood with copies so every diverse entry is evicted from the
        // scrolling activity log. The flood category must not match the
        // Skipped or Errors lanes' categories: a flood of those classes
        // would exceed the lane's own capacity and evict the diverse
        // entries the assertions below require. A Copied flood only
        // touches the Copied lane, which demonstrates bounded retention.
        for i in 0..ACTIVITY_CAPACITY + 5 {
            retained_app.apply_event_at(
                item(
                    &format!("flood{i}.jpg"),
                    ItemStatus::Transferred {
                        target: PathBuf::from("kept.jpg"),
                        provenance: exif,
                    },
                    0,
                ),
                t0,
            );
        }
        assert_eq!(retained_app.activity.len(), ACTIVITY_CAPACITY);
        for gone in [
            "a.jpg",
            "dup.jpg",
            "burst.jpg",
            "sim.jpg",
            "uns.jpg",
            "fail.jpg",
            "R",
        ] {
            assert!(
                !retained_app.activity.iter().any(|e| e.path == gone),
                "{gone} should be evicted from activity"
            );
        }
        // Every lane keeps its own history, oldest first.
        let paths = |app: &TuiApp| -> Vec<String> {
            app.visible_activity()
                .iter()
                .map(|e| e.path.clone())
                .collect()
        };
        retained_app.filter = ActivityFilter::Copied;
        let visible = paths(&retained_app);
        // The Copied lane is bounded: the early copy was evicted by the
        // flood and the retained window holds the newest copies.
        assert_eq!(visible.len(), FILTER_CAPACITY);
        assert_eq!(visible.first().unwrap(), "flood5.jpg");
        assert_eq!(
            visible.last().unwrap(),
            &format!("flood{}.jpg", ACTIVITY_CAPACITY + 4)
        );
        retained_app.filter = ActivityFilter::Duplicates;
        assert_eq!(paths(&retained_app), vec!["dup.jpg"]);
        retained_app.filter = ActivityFilter::Bursts;
        assert_eq!(paths(&retained_app), vec!["burst.jpg"]);
        retained_app.filter = ActivityFilter::Similars;
        assert_eq!(paths(&retained_app), vec!["sim.jpg"]);
        retained_app.filter = ActivityFilter::Skipped;
        assert_eq!(
            paths(&retained_app),
            vec!["dup.jpg", "burst.jpg", "sim.jpg", "uns.jpg"]
        );
        retained_app.filter = ActivityFilter::Errors;
        assert_eq!(paths(&retained_app), vec!["fail.jpg", "R"]);
        // Reverse direction: a Skipped flood leaves the early Copied lane
        // intact while the All view shows only the recent activity window.
        let mut app2 = app();
        let t0 = app2.started_at;
        app2.apply_event_at(
            item(
                "early0.jpg",
                ItemStatus::Transferred {
                    target: PathBuf::from("kept.jpg"),
                    provenance: exif,
                },
                10,
            ),
            t0,
        );
        app2.apply_event_at(
            item(
                "early1.jpg",
                ItemStatus::Transferred {
                    target: PathBuf::from("kept.jpg"),
                    provenance: exif,
                },
                10,
            ),
            t0,
        );
        let skip = item("f.jpg", ItemStatus::Unsupported, 0);
        for _ in 0..ACTIVITY_CAPACITY + 5 {
            app2.apply_event_at(skip.clone(), t0);
        }
        app2.filter = ActivityFilter::Copied;
        assert_eq!(paths(&app2), vec!["early0.jpg", "early1.jpg"]);
        app2.filter = ActivityFilter::All;
        assert_eq!(app2.visible_activity().len(), ACTIVITY_CAPACITY);
        assert!(app2
            .visible_activity()
            .iter()
            .all(|e| e.category == ActivityCategory::Skipped));
    }
    #[test]
    fn filter_lanes_are_bounded() {
        for lane_filter in FILTER_LANES {
            let mut app = app();
            let t0 = app.started_at;
            for i in 0..FILTER_CAPACITY + 5 {
                app.apply_event_at(lane_event(lane_filter, i), t0);
            }
            app.filter = lane_filter;
            let visible = app.visible_activity();
            assert_eq!(
                visible.len(),
                FILTER_CAPACITY,
                "lane for {lane_filter:?} should be bounded"
            );
            // The five oldest entries were evicted; the newest are retained.
            assert_eq!(
                visible.first().unwrap().path,
                "f5",
                "lane for {lane_filter:?} should evict its oldest entries"
            );
            assert_eq!(
                visible.last().unwrap().path,
                format!("f{}", FILTER_CAPACITY + 4),
                "lane for {lane_filter:?} should retain its newest entries"
            );
        }
    }

    #[test]
    fn paused_filtered_view_stays_anchored_while_events_arrive() {
        let mut app = app();
        let t0 = app.started_at;
        app.set_viewport_rows(3);
        let copy = item(
            "f.jpg",
            ItemStatus::Transferred {
                target: PathBuf::from("t.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            1,
        );
        let skip = item("skip.txt", ItemStatus::Unsupported, 0);
        for i in 0..FILTER_CAPACITY + 5 {
            let mut ev = copy.clone();
            if let TuiEvent::Item(ref mut rec) = ev {
                rec.source = PathBuf::from(format!("f{i}.jpg"));
            }
            app.apply_event_at(ev, t0);
        }
        app.toggle_filter();
        assert_eq!(app.filter, ActivityFilter::Copied);
        // Pause and scroll to the oldest row (the boundary that used to shift).
        app.scroll_home();
        assert!(!app.follow && app.scroll_top == 0);
        let top_before = app.visible_activity()[0].path.clone();
        let len_before = app.visible_activity().len();
        // New matching events append without evicting the visible oldest rows.
        for i in 0..10 {
            let mut ev = copy.clone();
            if let TuiEvent::Item(ref mut rec) = ev {
                rec.source = PathBuf::from(format!("new{i}.jpg"));
            }
            app.apply_event_at(ev, t0);
        }
        assert_eq!(app.scroll_top, 0);
        assert_eq!(app.visible_activity()[0].path, top_before);
        assert_eq!(app.visible_activity().len(), len_before + 10);
        // Non-matching events must not move the paused filtered view either.
        app.scroll_down(5);
        let top_mid = app.visible_activity()[app.scroll_top].path.clone();
        for _ in 0..10 {
            app.apply_event_at(skip.clone(), t0);
        }
        assert_eq!(app.visible_activity()[app.scroll_top].path, top_mid);
        // Resuming follow trims the buffers back to capacity at the newest row.
        app.scroll_end();
        assert!(app.follow);
        assert_eq!(app.visible_activity().len(), FILTER_CAPACITY);
        assert_eq!(app.scroll_top, app.max_scroll_top());
        assert_eq!(app.visible_activity().last().unwrap().path, "new9.jpg");
    }

    #[test]
    fn paused_all_view_stays_anchored_and_trims_on_resume() {
        let mut app = app();
        let t0 = app.started_at;
        app.set_viewport_rows(3);
        let skip = item("skip.txt", ItemStatus::Unsupported, 0);
        for i in 0..ACTIVITY_CAPACITY + 5 {
            let mut ev = skip.clone();
            if let TuiEvent::Item(ref mut rec) = ev {
                rec.source = PathBuf::from(format!("s{i}.txt"));
            }
            app.apply_event_at(ev, t0);
        }
        app.scroll_up(5);
        assert!(!app.follow);
        let top = app.visible_activity()[app.scroll_top].path.clone();
        for _ in 0..10 {
            app.apply_event_at(skip.clone(), t0);
        }
        assert_eq!(app.visible_activity()[app.scroll_top].path, top);
        assert_eq!(app.activity.len(), ACTIVITY_CAPACITY + 10);
        app.scroll_end();
        assert!(app.follow);
        assert_eq!(app.activity.len(), ACTIVITY_CAPACITY);
        assert_eq!(app.activity.back().unwrap().path, "skip.txt");
    }
}
