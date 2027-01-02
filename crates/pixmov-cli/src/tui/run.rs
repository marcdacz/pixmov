//! Interactive runtime for the pixmov TUI.
//!
//! Wires one [`pixmov_core::engine::execute`] run to the terminal: a worker
//! thread executes the prepared run and forwards [`TuiEvent`]s over channels
//! (a bounded channel for per-item events, counting drops when full, and an
//! unbounded channel for low-rate phase and error events), while this thread
//! polls input, folds events into the [`TuiApp`], and redraws at most every
//! [`DRAW_INTERVAL`]. Terminal setup and teardown are owned by
//! [`TerminalSession`], which also installs a panic hook that restores the
//! terminal.

use std::{
    fs::File,
    io::{self, Stdout},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Sender, SyncSender, TrySendError},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use crossterm::{
    cursor::{Hide, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};

use pixmov_core::{
    config::LogLevel,
    engine::{execute, EventSink, PreparedRun, RunResult},
    metadata::MetadataProvider,
    report::{BestShotRecord, ItemRecord, RunErrorRecord, RunPhase, RunSummary},
};

use super::{
    model::{TuiApp, TuiConfig, TuiEvent, TuiKey},
    render::draw,
};

/// Capacity of the bounded channel carrying per-item events to the TUI.
const UI_CHANNEL_CAPACITY: usize = 4096;

/// Minimum gap between two consecutive TUI redraws.
const DRAW_INTERVAL: Duration = Duration::from_millis(100);

/// Timeout of a single input poll, keeping the event loop responsive.
const POLL_TIMEOUT: Duration = Duration::from_millis(50);

/// Event sink used by the worker thread: forwards events to the TUI over
/// channels and mirrors allowed report lines to the optional log file.
pub(crate) struct WorkerSink {
    tx: SyncSender<TuiEvent>,
    priority_tx: Sender<TuiEvent>,
    dropped: Arc<AtomicUsize>,
    log_file: Option<File>,
    log_level: LogLevel,
}

impl WorkerSink {
    /// Append one report line to the log file, flushing after each write.
    fn write_report_line(&mut self, line: &str, allowed: bool) -> io::Result<()> {
        crate::report_writer::write_report_line(&mut self.log_file, line, allowed)
    }

    /// Append the run summary footer to the log file, flushing after the write.
    fn write_footer(&mut self, summary: &RunSummary) -> io::Result<()> {
        crate::report_writer::write_footer(&mut self.log_file, summary)
    }
}

impl EventSink for WorkerSink {
    fn on_item(&mut self, record: &ItemRecord) -> io::Result<()> {
        match self.tx.try_send(TuiEvent::Item(record.clone())) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
        if record.allowed_by(self.log_level) {
            self.write_report_line(&record.format_line(), true)?;
        }
        Ok(())
    }

    fn on_run_error(&mut self, record: &RunErrorRecord) -> io::Result<()> {
        let _ = self.priority_tx.send(TuiEvent::RunError(record.clone()));
        if record.allowed_by(self.log_level) {
            self.write_report_line(&record.format_line(), true)?;
        }
        Ok(())
    }

    fn on_phase(&mut self, phase: RunPhase) -> io::Result<()> {
        let _ = self.priority_tx.send(TuiEvent::Phase(phase));
        Ok(())
    }

    fn on_source_scanned(&mut self, total_entries: usize, photo_entries: usize) -> io::Result<()> {
        let _ = self.priority_tx.send(TuiEvent::SourceScanned {
            total_entries,
            photo_entries,
        });
        Ok(())
    }

    fn on_planning_progress(&mut self, done: usize, total: usize) -> io::Result<()> {
        let _ = self
            .priority_tx
            .send(TuiEvent::PlanningProgress { done, total });
        Ok(())
    }

    fn on_best_shot(&mut self, record: &BestShotRecord) -> io::Result<()> {
        match self.tx.try_send(TuiEvent::BestShot(record.clone())) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
        if self.log_level.allows_transfer() {
            self.write_report_line(&record.format_line(), true)?;
        }
        Ok(())
    }
}

/// Map a crossterm key event to a [`TuiKey`], or `None` for unmapped keys.
pub fn map_key(code: KeyCode, modifiers: KeyModifiers) -> Option<TuiKey> {
    match code {
        KeyCode::Esc => Some(TuiKey::Escape),
        KeyCode::Up => Some(TuiKey::Up),
        KeyCode::Down => Some(TuiKey::Down),
        KeyCode::PageUp => Some(TuiKey::PageUp),
        KeyCode::PageDown => Some(TuiKey::PageDown),
        KeyCode::Home => Some(TuiKey::Home),
        KeyCode::End => Some(TuiKey::End),
        KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => Some(TuiKey::Cancel),
        KeyCode::Char('q') | KeyCode::Char('Q') => Some(TuiKey::Quit),
        KeyCode::Char('f') | KeyCode::Char('F') => Some(TuiKey::Filter),
        KeyCode::Char('e') | KeyCode::Char('E') => Some(TuiKey::ToggleErrors),
        KeyCode::Char(' ') => Some(TuiKey::ToggleFreeze),
        KeyCode::Char('?') | KeyCode::Char('h') | KeyCode::Char('H') => Some(TuiKey::Help),
        _ => None,
    }
}

/// Shared slot holding the panic hook that was installed before the TUI.
type PanicHookSlot = Arc<Mutex<Option<Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync>>>>;

/// Reinstall the previous panic hook captured into `slot`, if any. The slot
/// guard is dropped before `std::panic::set_hook` runs, so the slot mutex is
/// never held across the hook table's write lock: a panicking thread firing
/// an installed hook that locks the same slot under the hook table's read
/// lock cannot invert the two lock orders and deadlock.
fn restore_previous_hook(slot: &PanicHookSlot) {
    let previous = slot.lock().unwrap_or_else(|err| err.into_inner()).take();
    if let Some(previous) = previous {
        std::panic::set_hook(previous);
    }
}

/// Injectable seam for the terminal operations a TUI session performs, so
/// startup failure paths can be exercised without a real terminal.
trait TerminalOps {
    fn enable_raw(&self) -> io::Result<()>;
    fn disable_raw(&self) -> io::Result<()>;
    fn enter_alt_hide(&self) -> io::Result<()>;
    fn leave_alt_show(&self) -> io::Result<()>;
}

/// Real terminal operations driving the process terminal through crossterm.
struct RealTerminalOps;

impl TerminalOps for RealTerminalOps {
    fn enable_raw(&self) -> io::Result<()> {
        enable_raw_mode()
    }

    fn disable_raw(&self) -> io::Result<()> {
        disable_raw_mode()
    }

    fn enter_alt_hide(&self) -> io::Result<()> {
        execute!(io::stdout(), EnterAlternateScreen, Hide)
    }

    fn leave_alt_show(&self) -> io::Result<()> {
        execute!(io::stdout(), LeaveAlternateScreen, Show)
    }
}

/// Restore the terminal through `ops`, ignoring all errors.
fn restore_terminal_with(ops: &dyn TerminalOps) {
    let _ = ops.disable_raw();
    let _ = ops.leave_alt_show();
}

/// Restore the terminal to its pre-TUI state, ignoring all errors.
fn restore_terminal_best_effort() {
    restore_terminal_with(&RealTerminalOps);
}

/// Terminal state owned for the lifetime of one TUI session: enters raw mode
/// and the alternate screen on creation, and restores the terminal and the
/// previous panic hook on drop.
struct TerminalSession {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    previous_hook: PanicHookSlot,
}

impl TerminalSession {
    /// Install the panic hook, enable raw mode and the alternate screen, and
    /// create the ratatui terminal. On failure the terminal is restored
    /// best-effort and the previous panic hook reinstalled.
    fn enter() -> Result<Self, String> {
        Self::enter_with(&RealTerminalOps)
    }

    /// Same as [`Self::enter`], but every terminal operation goes through
    /// `ops`, letting tests inject failures into the startup sequence.
    fn enter_with(ops: &dyn TerminalOps) -> Result<Self, String> {
        let previous_hook: PanicHookSlot = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&previous_hook);
        previous_hook
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .replace(std::panic::take_hook());
        std::panic::set_hook(Box::new(move |info: &std::panic::PanicHookInfo<'_>| {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
            if let Some(previous) = slot.lock().unwrap_or_else(|err| err.into_inner()).as_ref() {
                previous(info);
            }
        }));
        let entered = (|| -> Result<Terminal<CrosstermBackend<Stdout>>, String> {
            ops.enable_raw().map_err(|err| err.to_string())?;
            ops.enter_alt_hide().map_err(|err| err.to_string())?;
            Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|err| err.to_string())
        })();
        match entered {
            Ok(terminal) => Ok(Self {
                terminal,
                previous_hook,
            }),
            Err(err) => {
                restore_terminal_with(ops);
                restore_previous_hook(&previous_hook);
                Err(err)
            }
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        restore_terminal_best_effort();
        restore_previous_hook(&self.previous_hook);
    }
}

/// Injectable seam for drawing one UI frame, so the event loop can be
/// exercised without a real terminal.
trait UiSession {
    /// Draw the current application state into one frame.
    fn draw(&mut self, app: &mut TuiApp) -> Result<(), String>;
}

impl UiSession for TerminalSession {
    fn draw(&mut self, app: &mut TuiApp) -> Result<(), String> {
        self.terminal
            .draw(|frame| draw(frame, app))
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}

/// Injectable seam for reading user input, so the event loop can be exercised
/// without a real terminal.
trait UiInput {
    /// Wait up to `timeout` for an event; `Ok(true)` means one is pending.
    fn poll(&mut self, timeout: Duration) -> io::Result<bool>;

    /// Read one pending input event.
    fn read(&mut self) -> io::Result<Event>;
}

/// Real input source forwarding to crossterm events.
struct CrosstermInput;

impl UiInput for CrosstermInput {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        event::poll(timeout)
    }

    fn read(&mut self) -> io::Result<Event> {
        event::read()
    }
}

/// Fold all currently pending worker events into `app` and refresh the
/// dropped-event counter from the shared drop count.
fn drain_events(
    app: &mut TuiApp,
    prx: &mpsc::Receiver<TuiEvent>,
    rx: &mpsc::Receiver<TuiEvent>,
    dropped: &AtomicUsize,
) {
    while let Ok(event) = prx.try_recv() {
        app.apply_event(event);
    }
    while let Ok(event) = rx.try_recv() {
        app.apply_event(event);
    }
    app.dropped_events = dropped.load(Ordering::Relaxed) as u64;
}

/// Run the TUI event loop to completion: `worker` executes the prepared run
/// on a scoped thread and pushes events over the channels created here, while
/// this thread polls input through `input`, folds events into `app`, and
/// redraws through `session`. `session` is taken by value so it drops, and
/// restores the terminal, on both the Ok and Err paths. Input, draw, and read
/// failures cancel the run and abort. Returns the run result plus any report
/// footer write error.
fn run_ui_loop<S, W>(
    mut session: S,
    input: &mut dyn UiInput,
    cancel: &AtomicBool,
    mut app: TuiApp,
    worker: W,
) -> Result<(RunResult, Option<String>), String>
where
    S: UiSession,
    W: FnOnce(
            SyncSender<TuiEvent>,
            Sender<TuiEvent>,
            Arc<AtomicUsize>,
        ) -> (RunResult, Option<String>)
        + Send,
{
    let (tx, rx) = mpsc::sync_channel(UI_CHANNEL_CAPACITY);
    let (priority_tx, prx) = mpsc::channel();
    let dropped = Arc::new(AtomicUsize::new(0));
    std::thread::scope(|scope| -> Result<(RunResult, Option<String>), String> {
        let dropped_worker = Arc::clone(&dropped);
        let handle = scope.spawn(move || worker(tx, priority_tx, dropped_worker));
        let mut dirty = true;
        let mut last_draw = Instant::now();
        let mut exit_requested = false;
        loop {
            drain_events(&mut app, &prx, &rx, &dropped);
            app.tick(Instant::now());
            if dirty || last_draw.elapsed() >= DRAW_INTERVAL {
                if let Err(err) = session.draw(&mut app) {
                    cancel.store(true, Ordering::SeqCst);
                    return Err(err);
                }
                dirty = false;
                last_draw = Instant::now();
            }
            if handle.is_finished() {
                break;
            }
            if input.poll(POLL_TIMEOUT).map_err(|err| {
                cancel.store(true, Ordering::SeqCst);
                err.to_string()
            })? {
                match input.read().map_err(|err| {
                    cancel.store(true, Ordering::SeqCst);
                    err.to_string()
                })? {
                    Event::Key(KeyEvent {
                        code,
                        modifiers,
                        kind: KeyEventKind::Press,
                        ..
                    }) => {
                        if let Some(key) = map_key(code, modifiers) {
                            let key_outcome = app.handle_key(key);
                            dirty = true;
                            if key_outcome.cancel {
                                cancel.store(true, Ordering::SeqCst);
                            }
                            if key_outcome.exit {
                                exit_requested = true;
                            }
                        }
                    }
                    Event::Resize(_, _) => dirty = true,
                    _ => {}
                }
            }
            if exit_requested {
                break;
            }
        }
        drain_events(&mut app, &prx, &rx, &dropped);
        let (result, footer_error) = handle
            .join()
            .map_err(|_| "TUI worker panicked".to_string())?;
        app.finish(&result.summary);
        app.tick(Instant::now());
        session.draw(&mut app)?;
        Ok((result, footer_error))
    })
}

/// Worker body shared by [`run_tui`] and its tests: build the [`WorkerSink`],
/// execute the prepared run, and write the report footer when reporting
/// succeeded. Returns the run result plus any footer write error.
fn run_tui_worker(
    prepared: &PreparedRun,
    provider: &(dyn MetadataProvider + Send + Sync),
    cancel: &AtomicBool,
    log_file: Option<File>,
    tx: SyncSender<TuiEvent>,
    priority_tx: Sender<TuiEvent>,
    dropped: Arc<AtomicUsize>,
) -> (RunResult, Option<String>) {
    let mut sink = WorkerSink {
        tx,
        priority_tx,
        dropped,
        log_file,
        log_level: prepared.log_level,
    };
    let result = execute(prepared, provider, &mut sink, cancel);
    let mut footer_error = None;
    if result.report_write_error.is_none() {
        if let Err(err) = sink.write_footer(&result.summary) {
            footer_error = Some(err.to_string());
        }
    }
    (result, footer_error)
}

/// Run `prepared` interactively: a worker thread executes the run and pushes
/// events to the TUI, while this thread polls input, folds events into the
/// application state, and redraws. Returns the run result plus any report
/// footer write error. The terminal is restored before returning, on every
/// path; input, draw, and read failures cancel the run and abort.
pub fn run_tui(
    prepared: &PreparedRun,
    provider: &(dyn MetadataProvider + Send + Sync),
    cancel: &AtomicBool,
    log_file: Option<File>,
) -> Result<(RunResult, Option<String>), String> {
    let app = TuiApp::new(TuiConfig {
        version: pixmov_core::version().to_string(),
        source: prepared.source_root.clone(),
        destination: prepared.destination_root.clone(),
        dry_run: prepared.dry_run,
        operation: prepared.mode,
    });
    let session = TerminalSession::enter()?;
    let mut input = CrosstermInput;
    run_ui_loop(
        session,
        &mut input,
        cancel,
        app,
        move |tx, priority_tx, dropped| {
            run_tui_worker(
                prepared,
                provider,
                cancel,
                log_file,
                tx,
                priority_tx,
                dropped,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::model::{ActivityFilter, TuiStatus};
    use chrono::Utc;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use pixmov_core::bestshot::{BestShotMode, BestShotProfile};
    use pixmov_core::config::{MissingDatePolicy, OperationMode};
    use pixmov_core::engine::{validate_setup, RunOptions};
    use pixmov_core::metadata::{DateProvenance, MetadataError, RawMetadata};
    use pixmov_core::report::{
        BestShotFrameRecord, BestShotRecord, IndexDiagnostics, ItemStatus, RunCounters, RunStatus,
        Timings,
    };
    use pixmov_core::template::NameTemplate;
    use ratatui::{backend::TestBackend, Terminal};
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::Receiver;
    use std::sync::Condvar;

    type Bundle = (
        WorkerSink,
        Receiver<TuiEvent>,
        Receiver<TuiEvent>,
        Arc<AtomicUsize>,
    );

    /// Serializes the tests that mutate the process-global panic hook state
    /// or that panic deliberately, so each test observes the global hook
    /// state it sets up and leaves the process hook table untouched for the
    /// next test. This is test isolation only, not a fix for a production
    /// lock-order problem: the production restore path (`restore_previous_hook`)
    /// releases the hook slot before calling `std::panic::set_hook`, so it
    /// cannot invert the hook table and slot-mutex lock orders.
    static HOOK_SENSITIVE_TESTS: Mutex<()> = Mutex::new(());

    fn lock_hook_sensitive_tests() -> std::sync::MutexGuard<'static, ()> {
        HOOK_SENSITIVE_TESTS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    fn transferred() -> ItemRecord {
        ItemRecord {
            source: Path::new("/src/a.jpg").to_path_buf(),
            status: ItemStatus::Transferred {
                target: Path::new("/dst/a.jpg").to_path_buf(),
                provenance: DateProvenance::MtimeLocal,
            },
            size_bytes: 10,
        }
    }

    fn best_shot_record() -> BestShotRecord {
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
                    face_details: vec!["face 1: score=90.0 smiling".into()],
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

    fn make_sink(capacity: usize, log_level: LogLevel, log_file: Option<File>) -> Bundle {
        let (tx, rx) = mpsc::sync_channel(capacity);
        let (priority_tx, prx) = mpsc::channel();
        let dropped = Arc::new(AtomicUsize::new(0));
        let sink = WorkerSink {
            tx,
            priority_tx,
            dropped: Arc::clone(&dropped),
            log_file,
            log_level,
        };
        (sink, rx, prx, dropped)
    }

    fn read_file(path: &Path) -> String {
        let mut out = String::new();
        File::open(path).unwrap().read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn map_key_maps_documented_bindings() {
        let none = KeyModifiers::NONE;
        let ctrl = KeyModifiers::CONTROL;
        for (code, modifiers, expected) in [
            (KeyCode::Esc, none, Some(TuiKey::Escape)),
            (KeyCode::Up, none, Some(TuiKey::Up)),
            (KeyCode::Down, none, Some(TuiKey::Down)),
            (KeyCode::PageUp, none, Some(TuiKey::PageUp)),
            (KeyCode::PageDown, none, Some(TuiKey::PageDown)),
            (KeyCode::Home, none, Some(TuiKey::Home)),
            (KeyCode::End, none, Some(TuiKey::End)),
            (KeyCode::Char('c'), ctrl, Some(TuiKey::Cancel)),
            (KeyCode::Char('c'), none, None),
            (KeyCode::Char('q'), none, Some(TuiKey::Quit)),
            (KeyCode::Char('Q'), none, Some(TuiKey::Quit)),
            (KeyCode::Char('f'), none, Some(TuiKey::Filter)),
            (KeyCode::Char('e'), none, Some(TuiKey::ToggleErrors)),
            (KeyCode::Char(' '), none, Some(TuiKey::ToggleFreeze)),
            (KeyCode::Char('d'), none, None),
            (KeyCode::Char('D'), none, None),
            (KeyCode::Char('?'), none, Some(TuiKey::Help)),
            (KeyCode::Char('z'), none, None),
        ] {
            assert_eq!(map_key(code, modifiers), expected);
        }
    }

    #[test]
    fn worker_sink_forwards_events_and_report_lines() {
        let named = tempfile::NamedTempFile::new().unwrap();
        let (mut sink, rx, prx, _) =
            make_sink(8, LogLevel::Info, Some(File::create(named.path()).unwrap()));
        sink.on_item(&transferred()).unwrap();
        assert!(matches!(rx.try_recv(), Ok(TuiEvent::Item(_))));
        assert!(read_file(named.path()).contains("COPY /src/a.jpg"));
        sink.on_run_error(&RunErrorRecord {
            code: "E1".into(),
            message: "boom".into(),
        })
        .unwrap();
        assert!(matches!(prx.try_recv(), Ok(TuiEvent::RunError(_))));
        sink.on_phase(RunPhase::Processing).unwrap();
        sink.on_source_scanned(3, 2).unwrap();
        sink.on_planning_progress(1, 4).unwrap();
        assert!(matches!(prx.try_recv(), Ok(TuiEvent::Phase(_))));
        assert!(matches!(prx.try_recv(), Ok(TuiEvent::SourceScanned { .. })));
        assert!(matches!(
            prx.try_recv(),
            Ok(TuiEvent::PlanningProgress { .. })
        ));
        // A full bounded channel counts drops instead of blocking.
        let (mut tight, _tight_rx, _tight_prx, dropped) = make_sink(1, LogLevel::Info, None);
        for _ in 0..3 {
            tight.on_item(&transferred()).unwrap();
        }
        assert!(dropped.load(Ordering::Relaxed) >= 2);
        // Transfers hidden at the Error log level still forward, but write no line.
        let hidden = tempfile::NamedTempFile::new().unwrap();
        let (mut sink2, rx2, _, _) = make_sink(
            8,
            LogLevel::Error,
            Some(File::create(hidden.path()).unwrap()),
        );
        sink2.on_item(&transferred()).unwrap();
        assert!(matches!(rx2.try_recv(), Ok(TuiEvent::Item(_))));
        assert!(read_file(hidden.path()).is_empty());
    }

    #[test]
    fn drain_events_publishes_dropped_count_to_app() {
        // A capacity-1 bounded channel delivers the first item and counts
        // the two later full-channel sends as drops. drain_events must fold
        // the delivered item into the app and publish the drop count so the
        // displayed dropped counter reflects the shared atomic.
        let (mut sink, rx, prx, dropped) = make_sink(1, LogLevel::Info, None);
        for _ in 0..3 {
            sink.on_item(&transferred()).unwrap();
        }
        assert_eq!(dropped.load(Ordering::Relaxed), 2);
        let mut app = test_app();
        drain_events(&mut app, &prx, &rx, &dropped);
        assert_eq!(app.dropped_events, 2);
        assert_eq!(app.activity.len(), 1);
        assert_eq!(app.counters.scanned, 1);
    }

    #[test]
    fn worker_sink_forwards_best_shot_and_writes_report_line() {
        // Info level: the event reaches the channel and the BEST-SHOT line
        // lands in the log file.
        let named = tempfile::NamedTempFile::new().unwrap();
        let (mut sink, rx, _prx, _dropped) =
            make_sink(8, LogLevel::Info, Some(File::create(named.path()).unwrap()));
        sink.on_best_shot(&best_shot_record()).unwrap();
        assert!(matches!(rx.try_recv(), Ok(TuiEvent::BestShot(_))));
        let content = read_file(named.path());
        assert!(content.contains("BEST-SHOT mode=basic profile=auto"));
        assert!(content.contains("selected=card/b.jpg"));
        assert!(content.contains("target=2012-09-09 07.36.11.jpg"));
        assert!(content.contains("score=92.3 confidence=0.95"));
        // Skipped level suppresses the line but still forwards the event.
        let hidden = tempfile::NamedTempFile::new().unwrap();
        let (mut sink2, rx2, _prx2, _dropped2) = make_sink(
            8,
            LogLevel::Skipped,
            Some(File::create(hidden.path()).unwrap()),
        );
        sink2.on_best_shot(&best_shot_record()).unwrap();
        assert!(matches!(rx2.try_recv(), Ok(TuiEvent::BestShot(_))));
        assert!(read_file(hidden.path()).is_empty());
        // A full bounded channel counts drops; a disconnected one is ignored.
        let (mut tight, _tight_rx, _tight_prx, dropped) = make_sink(1, LogLevel::Info, None);
        tight.on_best_shot(&best_shot_record()).unwrap();
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
        tight.on_best_shot(&best_shot_record()).unwrap();
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        let (mut disconnected, dropped_rx, _prx3, _dropped3) = make_sink(4, LogLevel::Info, None);
        drop(dropped_rx);
        disconnected.on_best_shot(&best_shot_record()).unwrap();
    }

    #[test]
    fn sink_priority_events_and_report_errors() {
        // A read-only log file makes every report write fail.
        let named = tempfile::NamedTempFile::new().unwrap();
        let read_only = File::open(named.path()).unwrap();
        let (mut sink, rx, prx, _dropped) = make_sink(4, LogLevel::Info, Some(read_only));

        // Phase events reach the priority channel in emission order.
        sink.on_phase(RunPhase::Planning).unwrap();
        sink.on_source_scanned(3, 1).unwrap();
        sink.on_planning_progress(1, 3).unwrap();
        assert!(matches!(
            prx.try_recv(),
            Ok(TuiEvent::Phase(RunPhase::Planning))
        ));
        assert!(matches!(
            prx.try_recv(),
            Ok(TuiEvent::SourceScanned {
                total_entries: 3,
                photo_entries: 1
            })
        ));
        assert!(matches!(
            prx.try_recv(),
            Ok(TuiEvent::PlanningProgress { done: 1, total: 3 })
        ));

        // Allowed records are forwarded first, then fail on the read-only file.
        assert!(sink
            .on_run_error(&RunErrorRecord {
                code: "E1".into(),
                message: "boom".into(),
            })
            .is_err());
        assert!(matches!(prx.try_recv(), Ok(TuiEvent::RunError(_))));
        assert!(sink.on_item(&transferred()).is_err());
        assert!(matches!(rx.try_recv(), Ok(TuiEvent::Item(_))));

        // The footer write fails the same way.
        let summary = RunSummary {
            status: RunStatus::Completed,
            dry_run: false,
            operation: OperationMode::Copy,
            counters: RunCounters::default(),
            diagnostics: IndexDiagnostics::default(),
            timings: Timings::default(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
        };
        assert!(sink.write_footer(&summary).is_err());

        // A disconnected item channel is ignored and the item still succeeds.
        let (mut disconnected, dropped_rx, _prx, _dropped2) = make_sink(4, LogLevel::Info, None);
        drop(dropped_rx);
        disconnected.on_item(&transferred()).unwrap();

        // Without a log file the item succeeds and reaches the receiver.
        let (mut plain, rx2, _prx2, _dropped3) = make_sink(4, LogLevel::Info, None);
        plain.on_item(&transferred()).unwrap();
        assert!(matches!(rx2.try_recv(), Ok(TuiEvent::Item(_))));
    }

    #[test]
    fn worker_sink_writes_footer() {
        let named = tempfile::NamedTempFile::new().unwrap();
        let (mut sink, _rx, _prx, _dropped) =
            make_sink(8, LogLevel::Info, Some(File::create(named.path()).unwrap()));
        let summary = RunSummary {
            status: RunStatus::Completed,
            dry_run: false,
            operation: OperationMode::Copy,
            counters: RunCounters::default(),
            diagnostics: IndexDiagnostics::default(),
            timings: Timings::default(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
        };
        sink.write_footer(&summary).unwrap();
        let content = read_file(named.path());
        assert!(content.starts_with("End: "));
        assert!(content.contains("Status: completed"));
        assert!(content.ends_with('\n'));
    }

    #[test]
    fn worker_sink_report_line_and_footer_without_log_or_when_disallowed() {
        // A disallowed line is skipped even when a log file is present.
        let named = tempfile::NamedTempFile::new().unwrap();
        let (mut sink, _rx, _prx, _dropped) =
            make_sink(4, LogLevel::Info, Some(File::create(named.path()).unwrap()));
        sink.write_report_line("suppressed", false).unwrap();
        assert!(read_file(named.path()).is_empty());

        // An allowed line and the footer both succeed without a log file.
        let (mut plain, _rx2, _prx2, _dropped2) = make_sink(4, LogLevel::Info, None);
        plain.write_report_line("x", true).unwrap();
        plain.write_footer(&summary(RunStatus::Completed)).unwrap();
    }

    #[test]
    fn worker_sink_on_run_error_writes_report_line_to_log_file() {
        // Errors are allowed at the Info level: the record reaches the
        // priority channel and its report line lands in the log file.
        let named = tempfile::NamedTempFile::new().unwrap();
        let (mut sink, _rx, prx, _dropped) =
            make_sink(4, LogLevel::Info, Some(File::create(named.path()).unwrap()));
        sink.on_run_error(&RunErrorRecord {
            code: "E2".into(),
            message: "disk full".into(),
        })
        .unwrap();
        assert!(matches!(prx.try_recv(), Ok(TuiEvent::RunError(_))));
        assert_eq!(read_file(named.path()), "RUN ERROR [E2] disk full\n");
    }

    /// Fake terminal operations recording each call name in a shared log;
    /// `fail_enter_alt_hide` makes the alternate-screen entry fail.
    struct FakeTerminalOps {
        calls: Arc<Mutex<Vec<&'static str>>>,
        fail_enter_alt_hide: bool,
    }

    impl FakeTerminalOps {
        fn new(fail_enter_alt_hide: bool) -> Self {
            Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                fail_enter_alt_hide,
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl TerminalOps for FakeTerminalOps {
        fn enable_raw(&self) -> io::Result<()> {
            self.calls.lock().unwrap().push("enable_raw");
            Ok(())
        }

        fn disable_raw(&self) -> io::Result<()> {
            self.calls.lock().unwrap().push("disable_raw");
            Ok(())
        }

        fn enter_alt_hide(&self) -> io::Result<()> {
            self.calls.lock().unwrap().push("enter_alt_hide");
            if self.fail_enter_alt_hide {
                Err(io::Error::other("simulated alternate-screen failure"))
            } else {
                Ok(())
            }
        }

        fn leave_alt_show(&self) -> io::Result<()> {
            self.calls.lock().unwrap().push("leave_alt_show");
            Ok(())
        }
    }

    #[test]
    fn terminal_session_startup_failure_after_raw_mode_restores_terminal_and_panic_hook() {
        // Serialized with the deliberate worker-panic test and the
        // restore-previous-hook regression test; see HOOK_SENSITIVE_TESTS for
        // the test-isolation rationale.
        let _hook_guard = lock_hook_sensitive_tests();
        let old_hook = std::panic::take_hook();
        let sentinel_fired = Arc::new(AtomicBool::new(false));
        let probe_flag = Arc::clone(&sentinel_fired);
        std::panic::set_hook(Box::new(move |_: &std::panic::PanicHookInfo<'_>| {
            probe_flag.store(true, Ordering::SeqCst);
        }));

        let fake = FakeTerminalOps::new(true);
        let outcome = TerminalSession::enter_with(&fake);
        let probe = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            panic!("panic hook probe");
        }));

        // Reinstate the original hook before asserting, so this test leaves
        // global panic-hook state untouched even when an assertion fails.
        std::panic::set_hook(old_hook);

        let err = match outcome {
            Ok(_) => panic!("startup should fail after raw mode is enabled"),
            Err(err) => err,
        };
        assert!(
            err.contains("simulated alternate-screen failure"),
            "unexpected error: {err}"
        );
        assert_eq!(
            fake.calls(),
            vec![
                "enable_raw",
                "enter_alt_hide",
                "disable_raw",
                "leave_alt_show"
            ]
        );
        assert!(probe.is_err(), "panic probe should have panicked");
        assert!(
            sentinel_fired.load(Ordering::SeqCst),
            "the previous panic hook should have been reinstated"
        );
    }

    #[test]
    fn restore_previous_hook_releases_slot_while_set_hook_waits() {
        // Serialized with the other hook-sensitive tests; see
        // HOOK_SENSITIVE_TESTS. This test swaps the process-global panic hook
        // and drives a deliberate panic through a blocking hook, so it must
        // not overlap with the other hook-mutating tests.
        let _hook_guard = lock_hook_sensitive_tests();

        // Save the ambient hook, capture a harmless sentinel as the
        // "previous" hook in the slot, and install a blocking hook that
        // signals entry and then waits for release. While the blocking hook
        // runs, the panic runtime holds the hook table's read lock, so a
        // concurrent `std::panic::set_hook` (write lock) blocks until the
        // hook returns.
        let old_hook = std::panic::take_hook();
        let slot: PanicHookSlot = Arc::new(Mutex::new(Some(Box::new(
            |_: &std::panic::PanicHookInfo<'_>| {},
        ))));
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(false));
        let release_cond = Arc::new(Condvar::new());
        let released_for_hook = Arc::clone(&released);
        let release_cond_for_hook = Arc::clone(&release_cond);
        std::panic::set_hook(Box::new(move |_: &std::panic::PanicHookInfo<'_>| {
            let _ = entered_tx.send(());
            let mut flag = released_for_hook
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            while !*flag {
                flag = release_cond_for_hook
                    .wait(flag)
                    .unwrap_or_else(|err| err.into_inner());
            }
        }));

        // A probe thread panics, running the blocking hook while holding the
        // hook table's read lock.
        let probe_handle =
            std::thread::spawn(|| std::panic::catch_unwind(|| panic!("regression probe")));

        // Wait (bounded) for the hook to signal entry before blocking.
        let entered = entered_rx.recv_timeout(Duration::from_secs(5));

        // With the probe thread holding the read lock, the restore thread
        // takes the previous hook out of the slot, then blocks inside
        // `set_hook` waiting for the hook table's write lock.
        let restore_completed = Arc::new(AtomicBool::new(false));
        let slot_for_restore = Arc::clone(&slot);
        let completed_for_restore = Arc::clone(&restore_completed);
        let restore_handle = std::thread::spawn(move || {
            restore_previous_hook(&slot_for_restore);
            completed_for_restore.store(true, Ordering::SeqCst);
        });

        // The fix releases the slot guard before `set_hook`, so the slot must
        // stay acquirable while the restore thread is blocked in `set_hook`.
        // With the old guard-across-`set_hook` pattern, the restore thread
        // holds the guard from the moment it takes the previous hook until
        // the hook table's write lock is granted.
        //
        // One successful poll is not conclusive: the slot starts unlocked, so
        // the first poll can race the restore thread's initial acquisition.
        // The fixed pattern, however, holds the guard only for the duration
        // of `take` (sub-microsecond), while a regressed pattern holds it for
        // the whole blocked `set_hook`. Five consecutive failed polls 10 ms
        // apart (a lock held for at least 50 ms) can therefore only mean the
        // guard is held across the blocked `set_hook`.
        let mut slot_acquirable_while_pending = false;
        let mut consecutive_lock_failures = 0;
        let mut slot_stays_locked = false;
        let poll_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < poll_deadline {
            match slot.try_lock() {
                Ok(_) => {
                    if !restore_completed.load(Ordering::SeqCst) {
                        slot_acquirable_while_pending = true;
                    }
                    consecutive_lock_failures = 0;
                }
                Err(_) => {
                    consecutive_lock_failures += 1;
                    if consecutive_lock_failures >= 5 {
                        slot_stays_locked = true;
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // Release the blocking hook before any assertion, so every path joins
        // both threads and restores the ambient global hook.
        {
            let mut flag = released.lock().unwrap_or_else(|err| err.into_inner());
            *flag = true;
        }
        release_cond.notify_all();

        let probe_outcome = probe_handle
            .join()
            .expect("the probe thread must join cleanly");
        restore_handle
            .join()
            .expect("the restore thread must join cleanly");

        // Reinstate the ambient hook before asserting, so this test leaves
        // global panic-hook state untouched even when an assertion fails.
        std::panic::set_hook(old_hook);

        assert!(
            entered.is_ok(),
            "the blocking hook must be entered within 5 seconds"
        );
        assert!(
            !slot_stays_locked,
            "restore_previous_hook must release the slot guard before \
             std::panic::set_hook blocks on the hook table's write lock"
        );
        assert!(
            slot_acquirable_while_pending,
            "the slot must be acquirable while the restore thread is \
             blocked in std::panic::set_hook"
        );
        assert!(
            probe_outcome.is_err(),
            "the probe panic must unwind through the blocking hook"
        );
    }

    /// Fake UI session counting draws; on drop it restores the terminal
    /// through the shared restore helper, so restoration is observable when
    /// `run_ui_loop` consumes and drops the session.
    struct FakeUiSession {
        ops: FakeTerminalOps,
        draws: Arc<AtomicUsize>,
    }

    impl UiSession for FakeUiSession {
        fn draw(&mut self, _app: &mut TuiApp) -> Result<(), String> {
            self.draws.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    impl Drop for FakeUiSession {
        fn drop(&mut self) {
            restore_terminal_with(&self.ops);
        }
    }

    /// Input fake whose poll always fails.
    struct PollErrorInput {
        polls: usize,
    }

    impl UiInput for PollErrorInput {
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            self.polls += 1;
            Err(io::Error::other("simulated poll failure"))
        }

        fn read(&mut self) -> io::Result<Event> {
            Err(io::Error::other("read after failed poll"))
        }
    }

    /// Input fake whose poll always reports a pending event and whose read
    /// always fails.
    struct ReadErrorInput {
        polls: usize,
        reads: usize,
    }

    impl UiInput for ReadErrorInput {
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            self.polls += 1;
            Ok(true)
        }

        fn read(&mut self) -> io::Result<Event> {
            self.reads += 1;
            Err(io::Error::other("simulated read failure"))
        }
    }

    /// One TUI state snapshot recorded per successful draw by
    /// [`SnapshotUiSession`].
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct DrawSnapshot {
        filter: ActivityFilter,
        show_help: bool,
        follow: bool,
        activity_len: usize,
        scanned: u64,
        status: TuiStatus,
    }

    /// UI session recording a [`DrawSnapshot`] for every successful draw and
    /// failing the draw numbered `fail_at` (1-based) to exercise draw-failure
    /// paths. On drop it restores the terminal through the shared restore
    /// helper, so restoration is observable when `run_ui_loop` consumes it.
    struct SnapshotUiSession {
        ops: FakeTerminalOps,
        draws: Arc<AtomicUsize>,
        snapshots: Arc<Mutex<Vec<DrawSnapshot>>>,
        fail_at: Option<usize>,
    }

    impl UiSession for SnapshotUiSession {
        fn draw(&mut self, app: &mut TuiApp) -> Result<(), String> {
            let number = self.draws.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_at == Some(number) {
                return Err("simulated draw failure".to_string());
            }
            self.snapshots.lock().unwrap().push(DrawSnapshot {
                filter: app.filter,
                show_help: app.show_help,
                follow: app.follow,
                activity_len: app.activity.len(),
                scanned: app.counters.scanned,
                status: app.status,
            });
            Ok(())
        }
    }

    impl Drop for SnapshotUiSession {
        fn drop(&mut self) {
            restore_terminal_with(&self.ops);
        }
    }

    /// Input fake replaying a scripted event list. Polling reports a pending
    /// event only while the script has unread events; reading the last event
    /// sets the shared `exhausted` flag, letting a gated worker know the loop
    /// consumed the whole script before the worker returns.
    struct ScriptedInput {
        events: Vec<Event>,
        index: usize,
        exhausted: Arc<AtomicBool>,
    }

    impl ScriptedInput {
        fn new(events: Vec<Event>) -> Self {
            Self {
                events,
                index: 0,
                exhausted: Arc::new(AtomicBool::new(false)),
            }
        }

        /// A shared handle to the exhausted flag, for gating workers.
        fn exhausted(&self) -> Arc<AtomicBool> {
            Arc::clone(&self.exhausted)
        }
    }

    impl UiInput for ScriptedInput {
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            Ok(self.index < self.events.len())
        }

        fn read(&mut self) -> io::Result<Event> {
            let event = self.events[self.index].clone();
            self.index += 1;
            if self.index >= self.events.len() {
                self.exhausted.store(true, Ordering::SeqCst);
            }
            Ok(event)
        }
    }

    /// Build a worker closure that records its start, waits (bounded by two
    /// seconds) for `cancel` to flip, records the cancel value it observed,
    /// and then returns a valid interrupted run result.
    fn controlled_worker(
        cancel: Arc<AtomicBool>,
        started: Arc<AtomicBool>,
        observed_cancel: Arc<AtomicBool>,
    ) -> impl FnOnce(
        SyncSender<TuiEvent>,
        Sender<TuiEvent>,
        Arc<AtomicUsize>,
    ) -> (RunResult, Option<String>)
           + Send {
        move |_tx, _priority_tx, _dropped| {
            started.store(true, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(2);
            while !cancel.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            observed_cancel.store(cancel.load(Ordering::SeqCst), Ordering::SeqCst);
            let now = Utc::now();
            let summary = RunSummary {
                status: RunStatus::Interrupted,
                dry_run: false,
                operation: OperationMode::Copy,
                counters: RunCounters::default(),
                diagnostics: IndexDiagnostics::default(),
                timings: Timings::default(),
                started_at: now,
                finished_at: now,
            };
            (
                RunResult {
                    summary,
                    report_write_error: None,
                },
                None,
            )
        }
    }

    fn test_app() -> TuiApp {
        TuiApp::new(TuiConfig {
            version: "0.2.0".to_string(),
            source: PathBuf::from("/src"),
            destination: PathBuf::from("/dst"),
            dry_run: false,
            operation: OperationMode::Copy,
        })
    }

    /// Build a run summary with `status` and otherwise default payloads.
    fn summary(status: RunStatus) -> RunSummary {
        RunSummary {
            status,
            dry_run: false,
            operation: OperationMode::Copy,
            counters: RunCounters::default(),
            diagnostics: IndexDiagnostics::default(),
            timings: Timings::default(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
        }
    }

    /// Build a worker return tuple: a run result with `status` and no
    /// report-write or footer error.
    fn summary_result(status: RunStatus) -> (RunResult, Option<String>) {
        (
            RunResult {
                summary: summary(status),
                report_write_error: None,
            },
            None,
        )
    }

    /// Build one key press event for the scripted input fake.
    fn key_event(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    /// Build a worker closure that waits (bounded by two seconds) until
    /// `gate` flips, then returns a valid summary with `status`. Keeps the
    /// worker alive while scripted input is processed, so the event loop
    /// reads the whole script before the worker finishes.
    fn gated_worker(
        gate: Arc<AtomicBool>,
        status: RunStatus,
    ) -> impl FnOnce(
        SyncSender<TuiEvent>,
        Sender<TuiEvent>,
        Arc<AtomicUsize>,
    ) -> (RunResult, Option<String>)
           + Send {
        move |_tx, _priority_tx, _dropped| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !gate.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            summary_result(status)
        }
    }

    #[test]
    fn run_tui_poll_error_cancels_active_worker_and_restores_terminal() {
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker = controlled_worker(
            Arc::clone(&cancel),
            Arc::clone(&started),
            Arc::clone(&observed_cancel),
        );

        let draws = Arc::new(AtomicUsize::new(0));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = FakeUiSession {
            ops,
            draws: Arc::clone(&draws),
        };
        let mut input = PollErrorInput { polls: 0 };

        let start = Instant::now();
        let outcome = run_ui_loop(session, &mut input, cancel.as_ref(), test_app(), worker);
        let elapsed = start.elapsed();

        match outcome {
            Ok(_) => panic!("a poll failure must abort the event loop"),
            Err(err) => assert!(
                err.contains("simulated poll failure"),
                "unexpected error: {err}"
            ),
        }
        assert!(input.polls >= 1, "the loop must attempt a poll");
        assert!(
            cancel.load(Ordering::SeqCst),
            "a poll failure must set cancel"
        );
        assert!(
            started.load(Ordering::SeqCst),
            "the worker thread must have started"
        );
        assert!(
            observed_cancel.load(Ordering::SeqCst),
            "the worker must observe the cancellation"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "the worker must terminate promptly after cancel, took {elapsed:?}"
        );
        assert!(
            draws.load(Ordering::SeqCst) >= 1,
            "at least one frame must be drawn before aborting"
        );
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    #[test]
    fn run_tui_read_error_cancels_active_worker_and_restores_terminal() {
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker = controlled_worker(
            Arc::clone(&cancel),
            Arc::clone(&started),
            Arc::clone(&observed_cancel),
        );

        let draws = Arc::new(AtomicUsize::new(0));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = FakeUiSession {
            ops,
            draws: Arc::clone(&draws),
        };
        let mut input = ReadErrorInput { polls: 0, reads: 0 };

        let start = Instant::now();
        let outcome = run_ui_loop(session, &mut input, cancel.as_ref(), test_app(), worker);
        let elapsed = start.elapsed();

        match outcome {
            Ok(_) => panic!("a read failure must abort the event loop"),
            Err(err) => assert!(
                err.contains("simulated read failure"),
                "unexpected error: {err}"
            ),
        }
        assert!(input.polls >= 1, "the loop must poll before reading");
        assert!(input.reads >= 1, "the loop must attempt a read");
        assert!(
            cancel.load(Ordering::SeqCst),
            "a read failure must set cancel"
        );
        assert!(
            started.load(Ordering::SeqCst),
            "the worker thread must have started"
        );
        assert!(
            observed_cancel.load(Ordering::SeqCst),
            "the worker must observe the cancellation"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "the worker must terminate promptly after cancel, took {elapsed:?}"
        );
        assert!(
            draws.load(Ordering::SeqCst) >= 1,
            "at least one frame must be drawn before aborting"
        );
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    #[test]
    fn run_ui_loop_quit_on_finished_run_exits_without_cancel() {
        // A quit on an already finished run exits cleanly: no cancellation,
        // no worker wait beyond the scripted input gate.
        let mut app = test_app();
        app.finish(&summary(RunStatus::Completed));
        let cancel = AtomicBool::new(false);
        let mut input = ScriptedInput::new(vec![key_event(KeyCode::Char('q'), KeyModifiers::NONE)]);
        let exhausted = input.exhausted();
        let worker = gated_worker(exhausted, RunStatus::Completed);

        let draws = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = SnapshotUiSession {
            ops,
            draws: Arc::clone(&draws),
            snapshots: Arc::clone(&snapshots),
            fail_at: None,
        };

        let (result, footer_error) =
            run_ui_loop(session, &mut input, &cancel, app, worker).unwrap();
        assert_eq!(result.exit_code(), 0);
        assert_eq!(result.summary.status, RunStatus::Completed);
        assert!(footer_error.is_none());
        assert!(
            !cancel.load(Ordering::SeqCst),
            "quitting a finished run must not cancel"
        );
        // Exactly the initial draw and the final draw: the exit key breaks
        // the loop before any further iteration.
        assert_eq!(draws.load(Ordering::SeqCst), 2);
        let snaps = snapshots.lock().unwrap();
        assert_eq!(snaps.len(), 2);
        assert_eq!(snaps[1].status, TuiStatus::Completed);
        assert_eq!(snaps[1].scanned, 0);
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    #[test]
    fn run_ui_loop_cancel_key_cancels_worker_and_returns_interrupted() {
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker = controlled_worker(
            Arc::clone(&cancel),
            Arc::clone(&started),
            Arc::clone(&observed_cancel),
        );

        let mut input =
            ScriptedInput::new(vec![key_event(KeyCode::Char('c'), KeyModifiers::CONTROL)]);
        let draws = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = SnapshotUiSession {
            ops,
            draws: Arc::clone(&draws),
            snapshots: Arc::clone(&snapshots),
            fail_at: None,
        };

        let (result, footer_error) =
            run_ui_loop(session, &mut input, cancel.as_ref(), test_app(), worker).unwrap();
        assert_eq!(result.exit_code(), 130);
        assert_eq!(result.summary.status, RunStatus::Interrupted);
        assert!(footer_error.is_none());
        assert!(
            cancel.load(Ordering::SeqCst),
            "Ctrl+C must set the shared cancel flag"
        );
        assert!(
            observed_cancel.load(Ordering::SeqCst),
            "the worker must observe the cancellation"
        );
        assert!(started.load(Ordering::SeqCst));
        let snaps = snapshots.lock().unwrap();
        assert!(!snaps.is_empty(), "at least one frame must be drawn");
        assert_eq!(
            snaps.last().unwrap().status,
            TuiStatus::Interrupted,
            "the final frame must show the interrupted status"
        );
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    #[test]
    fn run_ui_loop_first_draw_failure_cancels_and_restores_terminal() {
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker = controlled_worker(
            Arc::clone(&cancel),
            Arc::clone(&started),
            Arc::clone(&observed_cancel),
        );

        let mut input = ScriptedInput::new(vec![]);
        let draws = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = SnapshotUiSession {
            ops,
            draws: Arc::clone(&draws),
            snapshots: Arc::clone(&snapshots),
            fail_at: Some(1),
        };

        let outcome = run_ui_loop(session, &mut input, cancel.as_ref(), test_app(), worker);
        let err = match outcome {
            Ok(_) => panic!("a draw failure must abort the event loop"),
            Err(err) => err,
        };
        assert!(
            err.contains("simulated draw failure"),
            "unexpected error: {err}"
        );
        assert!(
            cancel.load(Ordering::SeqCst),
            "a draw failure must cancel the worker"
        );
        assert!(observed_cancel.load(Ordering::SeqCst));
        assert_eq!(draws.load(Ordering::SeqCst), 1, "only the failed draw");
        assert!(
            snapshots.lock().unwrap().is_empty(),
            "a failed draw must not record a snapshot"
        );
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    #[test]
    fn run_ui_loop_final_draw_failure_reports_error_without_cancel() {
        // The worker returns as soon as one frame was drawn, so the loop
        // breaks before any further in-loop draw; the second draw is the
        // post-join final draw, whose failure must not cancel the run.
        let cancel = AtomicBool::new(false);
        let draws = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = SnapshotUiSession {
            ops,
            draws: Arc::clone(&draws),
            snapshots: Arc::clone(&snapshots),
            fail_at: Some(2),
        };
        let worker_draws = Arc::clone(&draws);
        let worker = move |_tx, _priority_tx, _dropped| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while worker_draws.load(Ordering::SeqCst) < 1 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            summary_result(RunStatus::Completed)
        };

        let mut input = ScriptedInput::new(vec![]);
        let outcome = run_ui_loop(session, &mut input, &cancel, test_app(), worker);
        let err = match outcome {
            Ok(_) => panic!("a final draw failure must abort the event loop"),
            Err(err) => err,
        };
        assert!(
            err.contains("simulated draw failure"),
            "unexpected error: {err}"
        );
        assert!(
            !cancel.load(Ordering::SeqCst),
            "the final draw does not cancel a finished run"
        );
        assert_eq!(draws.load(Ordering::SeqCst), 2);
        assert_eq!(snapshots.lock().unwrap().len(), 1);
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    #[test]
    fn run_ui_loop_worker_panic_is_reported_and_restores_terminal() {
        // Serialized with the other hook-sensitive tests; see
        // HOOK_SENSITIVE_TESTS. This worker panic is deliberate: it fires the
        // process-global hook, so it must not run concurrently with tests
        // that swap the global hook. No sentinel hook is installed here; the
        // default hook keeps the panic message contained to captured test
        // output.
        let _hook_guard = lock_hook_sensitive_tests();
        let cancel = AtomicBool::new(false);
        let draws = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = SnapshotUiSession {
            ops,
            draws: Arc::clone(&draws),
            snapshots: Arc::clone(&snapshots),
            fail_at: None,
        };
        let worker = |_tx, _priority_tx, _dropped| -> (RunResult, Option<String>) {
            panic!("simulated worker panic");
        };

        let mut input = ScriptedInput::new(vec![]);
        let outcome = run_ui_loop(session, &mut input, &cancel, test_app(), worker);
        let err = match outcome {
            Ok(_) => panic!("a worker panic must abort the event loop"),
            Err(err) => err,
        };
        assert!(
            err.contains("TUI worker panicked"),
            "unexpected error: {err}"
        );
        assert!(
            !cancel.load(Ordering::SeqCst),
            "a worker panic must not cancel; the worker is already gone"
        );
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    #[test]
    fn run_ui_loop_scripts_keys_through_loop_branches() {
        // Exercises the resize branch, the unmapped-event branches (mouse and
        // an unmapped key), the filter key, and the help key.
        let cancel = AtomicBool::new(false);
        let mut input = ScriptedInput::new(vec![
            Event::Resize(80, 24),
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 1,
                row: 1,
                modifiers: KeyModifiers::NONE,
            }),
            key_event(KeyCode::Char('f'), KeyModifiers::NONE),
            key_event(KeyCode::Char('?'), KeyModifiers::NONE),
            key_event(KeyCode::Char('z'), KeyModifiers::NONE),
        ]);
        let exhausted = input.exhausted();
        let worker = gated_worker(exhausted, RunStatus::Completed);

        let draws = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = SnapshotUiSession {
            ops,
            draws: Arc::clone(&draws),
            snapshots: Arc::clone(&snapshots),
            fail_at: None,
        };

        let (result, footer_error) =
            run_ui_loop(session, &mut input, &cancel, test_app(), worker).unwrap();
        assert_eq!(result.exit_code(), 0);
        assert!(footer_error.is_none());
        assert!(!cancel.load(Ordering::SeqCst));
        let snaps = snapshots.lock().unwrap();
        assert!(
            snaps
                .iter()
                .any(|s| s.filter == ActivityFilter::Copied && s.show_help),
            "the filter and help keys must be visible in a later frame: {snaps:?}"
        );
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    #[test]
    fn run_ui_loop_worker_events_reach_final_state() {
        // The worker pushes one item event and one phase event after the
        // first frame; both must be folded into the final frame's state.
        let cancel = AtomicBool::new(false);
        let draws = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = SnapshotUiSession {
            ops,
            draws: Arc::clone(&draws),
            snapshots: Arc::clone(&snapshots),
            fail_at: None,
        };
        let worker_draws = Arc::clone(&draws);
        let worker = move |tx: SyncSender<TuiEvent>,
                           priority_tx: Sender<TuiEvent>,
                           _dropped: Arc<AtomicUsize>| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while worker_draws.load(Ordering::SeqCst) < 1 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            let _ = tx.try_send(TuiEvent::Item(transferred()));
            let _ = priority_tx.send(TuiEvent::Phase(RunPhase::Processing));
            let (mut result, footer_error) = summary_result(RunStatus::Completed);
            result.summary.counters = RunCounters {
                scanned: 1,
                transferred: 1,
                bytes_transferred: 10,
                ..RunCounters::default()
            };
            (result, footer_error)
        };

        let mut input = ScriptedInput::new(vec![]);
        let (result, footer_error) =
            run_ui_loop(session, &mut input, &cancel, test_app(), worker).unwrap();
        assert_eq!(result.exit_code(), 0);
        assert!(footer_error.is_none());
        let snaps = snapshots.lock().unwrap();
        let last = snaps.last().expect("the loop must draw a final frame");
        assert_eq!(last.activity_len, 1, "the item event must reach the log");
        assert_eq!(last.scanned, 1, "the final counters must be applied");
        assert_eq!(last.status, TuiStatus::Completed);
        assert!(snaps.len() >= 2, "initial frame plus final frame");
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
    }

    /// Metadata provider that reports availability and returns empty raw
    /// metadata; the worker test's empty source never triggers `read_raw`.
    struct AlwaysOkProvider;

    impl MetadataProvider for AlwaysOkProvider {
        fn check_available(&self) -> Result<(), MetadataError> {
            Ok(())
        }

        fn read_raw(&self, _path: &Path) -> Result<RawMetadata, MetadataError> {
            Ok(RawMetadata::default())
        }
    }

    #[test]
    fn run_tui_worker_executes_prepared_run_and_writes_footer() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&dst).unwrap();

        let options = RunOptions {
            source: src,
            destination: dst,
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
            template: NameTemplate::new(
                "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}",
                "{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}",
            )
            .unwrap(),
            burst_window_seconds: 2.0,
            burst_threshold: 12,
            best_shot_mode: BestShotMode::Basic,
            best_shot_profile: BestShotProfile::Auto,
        };
        let provider = AlwaysOkProvider;
        let prepared = validate_setup(&options, &provider).unwrap();

        // Without a log file the dry run completes with exit code 0 and no
        // footer error; phase events still reach the priority channel, and
        // the empty source yields no item events.
        let (tx, rx) = mpsc::sync_channel(UI_CHANNEL_CAPACITY);
        let (priority_tx, prx) = mpsc::channel();
        let dropped = Arc::new(AtomicUsize::new(0));
        let dropped_obs = Arc::clone(&dropped);
        let cancel = AtomicBool::new(false);
        let (result, footer_error) = run_tui_worker(
            &prepared,
            &provider,
            &cancel,
            None,
            tx,
            priority_tx,
            dropped,
        );
        assert_eq!(result.exit_code(), 0);
        assert_eq!(result.summary.status, RunStatus::Completed);
        assert!(footer_error.is_none());
        assert!(matches!(prx.try_recv(), Ok(TuiEvent::Phase(_))));
        // The worker sink (and its sender) is dropped when the worker
        // returns, so an empty bounded channel reads as Disconnected; either
        // way an empty source must deliver no item events.
        assert!(
            rx.try_recv().is_err(),
            "an empty source must yield no item events"
        );
        assert_eq!(dropped_obs.load(Ordering::Relaxed), 0);

        // A read-only log file fails the footer write, which the worker
        // reports without failing the run itself.
        let named = tempfile::NamedTempFile::new().unwrap();
        let read_only = File::open(named.path()).unwrap();
        let (tx2, rx2) = mpsc::sync_channel(UI_CHANNEL_CAPACITY);
        let (priority_tx2, _prx2) = mpsc::channel();
        let dropped2 = Arc::new(AtomicUsize::new(0));
        let (result2, footer_error2) = run_tui_worker(
            &prepared,
            &provider,
            &cancel,
            Some(read_only),
            tx2,
            priority_tx2,
            dropped2,
        );
        assert_eq!(result2.summary.status, RunStatus::Completed);
        let footer_err = footer_error2.expect("a read-only log file must fail the footer write");
        assert!(!footer_err.is_empty());
        assert!(
            rx2.try_recv().is_err(),
            "an empty source must yield no item events"
        );
    }

    /// UI session that draws every frame into an in-memory ratatui test
    /// backend and records the rendered text of each frame, so the render
    /// loop can be exercised cross-platform without a PTY. On drop it
    /// restores the terminal through the shared restore helper, so
    /// restoration is observable when `run_ui_loop` consumes the session.
    struct TestBackendSession {
        terminal: Terminal<TestBackend>,
        ops: FakeTerminalOps,
        draws: Arc<AtomicUsize>,
        frames: Arc<Mutex<Vec<String>>>,
    }

    impl UiSession for TestBackendSession {
        fn draw(&mut self, app: &mut TuiApp) -> Result<(), String> {
            // TestBackend's backend error type is Infallible, so a draw
            // cannot fail. `.expect` matches the render.rs test approach; a
            // `map_err(|err| err.to_string())` closure would be unreachable
            // code over Infallible and fail `clippy -D warnings`.
            self.terminal
                .draw(|frame| draw(frame, app))
                .expect("TestBackend draw is infallible");
            let buf = self.terminal.backend().buffer();
            let mut text = String::new();
            for y in 0..buf.area.height {
                text.extend((0..buf.area.width).map(|x| buf[(x, y)].symbol()));
                text.push('\n');
            }
            self.frames.lock().unwrap().push(text);
            self.draws.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    impl Drop for TestBackendSession {
        fn drop(&mut self) {
            restore_terminal_with(&self.ops);
        }
    }

    #[test]
    fn test_backend_render_loop_shows_dashboard_and_completion() {
        // The render loop drives a real ratatui TestBackend without a PTY:
        // the dashboard sections must appear across the captured frames and
        // the final frame must show the completed status. (The "Pixmov
        // completed successfully" headline belongs to the scrollback box
        // format_completion prints after the TUI exits, not to a frame.)
        let cancel = AtomicBool::new(false);
        let draws = Arc::new(AtomicUsize::new(0));
        let frames = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = TestBackendSession {
            terminal: Terminal::new(TestBackend::new(120, 40)).expect("terminal"),
            ops,
            draws: Arc::clone(&draws),
            frames: Arc::clone(&frames),
        };
        let worker_draws = Arc::clone(&draws);
        let worker = move |tx: SyncSender<TuiEvent>,
                           priority_tx: Sender<TuiEvent>,
                           _dropped: Arc<AtomicUsize>| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while worker_draws.load(Ordering::SeqCst) < 1 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            let _ = tx.try_send(TuiEvent::Item(ItemRecord {
                source: Path::new("card/a/IMG_0001.JPG").to_path_buf(),
                status: ItemStatus::Transferred {
                    target: PathBuf::from("2012/09_Sep/2012-09-09/a.jpg"),
                    provenance: DateProvenance::ExifOriginal,
                },
                size_bytes: 10,
            }));
            let _ = priority_tx.send(TuiEvent::Phase(RunPhase::Processing));
            let (mut result, footer_error) = summary_result(RunStatus::Completed);
            result.summary.counters = RunCounters {
                scanned: 1,
                transferred: 1,
                ..RunCounters::default()
            };
            (result, footer_error)
        };

        let mut input = ScriptedInput::new(vec![]);
        let (result, footer_error) =
            run_ui_loop(session, &mut input, &cancel, test_app(), worker).unwrap();
        assert_eq!(result.exit_code(), 0);
        assert!(footer_error.is_none());
        assert!(
            draws.load(Ordering::SeqCst) >= 2,
            "initial frame plus final frame"
        );
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
        let frames = frames.lock().unwrap();
        let combined = frames.join("");
        for expected in ["Overall progress", "Statistics"] {
            assert!(
                combined.contains(expected),
                "missing {expected:?} in frames:\n{combined}"
            );
        }
        let last = frames.last().expect("the loop must draw a final frame");
        assert!(
            last.contains("COMPLETED"),
            "missing the completed status in the final frame:\n{last}"
        );
    }

    #[test]
    fn test_backend_render_loop_shows_interruption_and_restores_terminal() {
        // Ctrl+C through the render loop cancels the worker, the final frame
        // shows the interrupted status, and dropping the session restores the
        // terminal through the injected ops. (The "Pixmov interrupted"
        // headline belongs to the scrollback box format_completion prints
        // after the TUI exits, not to a frame.)
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker = controlled_worker(
            Arc::clone(&cancel),
            Arc::clone(&started),
            Arc::clone(&observed_cancel),
        );

        let mut input =
            ScriptedInput::new(vec![key_event(KeyCode::Char('c'), KeyModifiers::CONTROL)]);
        let draws = Arc::new(AtomicUsize::new(0));
        let frames = Arc::new(Mutex::new(Vec::new()));
        let ops = FakeTerminalOps::new(false);
        let call_log = Arc::clone(&ops.calls);
        let session = TestBackendSession {
            terminal: Terminal::new(TestBackend::new(120, 40)).expect("terminal"),
            ops,
            draws: Arc::clone(&draws),
            frames: Arc::clone(&frames),
        };

        let (result, footer_error) =
            run_ui_loop(session, &mut input, cancel.as_ref(), test_app(), worker).unwrap();
        assert_eq!(result.exit_code(), 130);
        assert_eq!(result.summary.status, RunStatus::Interrupted);
        assert!(footer_error.is_none());
        assert!(
            cancel.load(Ordering::SeqCst),
            "Ctrl+C must set the shared cancel flag"
        );
        assert!(
            observed_cancel.load(Ordering::SeqCst),
            "the worker must observe the cancellation"
        );
        assert!(started.load(Ordering::SeqCst));
        assert!(
            draws.load(Ordering::SeqCst) >= 1,
            "at least one frame must be drawn"
        );
        assert_eq!(
            call_log.lock().unwrap().clone(),
            vec!["disable_raw", "leave_alt_show"],
            "dropping the session must restore the terminal"
        );
        let frames = frames.lock().unwrap();
        let last = frames.last().expect("the loop must draw a final frame");
        assert!(
            last.contains("INTERRUPTED"),
            "missing the interrupted status in the final frame:\n{last}"
        );
    }
}
