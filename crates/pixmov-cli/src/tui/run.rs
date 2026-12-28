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

#![allow(dead_code)]

use std::{
    fs::File,
    io::{self, Stdout, Write},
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
    report::{
        format_report_footer, BestShotRecord, ItemRecord, RunErrorRecord, RunPhase, RunSummary,
    },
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
        if !allowed {
            return Ok(());
        }
        if let Some(file) = &mut self.log_file {
            file.write_all(line.as_bytes())?;
            file.write_all(b"\n")?;
            file.flush()?;
        }
        Ok(())
    }

    /// Append the run summary footer to the log file, flushing after the write.
    fn write_footer(&mut self, summary: &RunSummary) -> io::Result<()> {
        if let Some(file) = &mut self.log_file {
            let footer = format_report_footer(summary);
            file.write_all(footer.as_bytes())?;
            file.write_all(b"\n")?;
            file.flush()?;
        }
        Ok(())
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
                if let Some(previous) = previous_hook
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .take()
                {
                    std::panic::set_hook(previous);
                }
                Err(err)
            }
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        restore_terminal_best_effort();
        if let Some(previous) = self
            .previous_hook
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take()
        {
            std::panic::set_hook(previous);
        }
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
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use pixmov_core::config::OperationMode;
    use pixmov_core::metadata::DateProvenance;
    use pixmov_core::report::{
        BestShotFrameRecord, BestShotRecord, IndexDiagnostics, ItemStatus, RunCounters, RunStatus,
        Timings,
    };
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::Receiver;

    type Bundle = (
        WorkerSink,
        Receiver<TuiEvent>,
        Receiver<TuiEvent>,
        Arc<AtomicUsize>,
    );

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
            version: "0.1.0".to_string(),
            source: PathBuf::from("/src"),
            destination: PathBuf::from("/dst"),
            dry_run: false,
            operation: OperationMode::Copy,
        })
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
}
