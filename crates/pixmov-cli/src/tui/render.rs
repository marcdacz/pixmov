//! Terminal rendering for the pixmov TUI.
//!
//! Draws [`TuiApp`] state into a ratatui [`Frame`]: a header with the source,
//! destination and phase, the overall progress gauge, the statistics grid,
//! the throughput sparkline, the scrolling activity log, and footer key
//! hints. Small terminals fall back to progressively simpler layouts, and the
//! help overlay is drawn last so it covers everything.

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Gauge, Paragraph, Sparkline, Wrap},
    Frame,
};

use pixmov_core::report::escape_path;

use super::model::{ActivityCategory, ActivityEntry, TuiApp, TuiStatus};

/// Minimum terminal width for the full layout.
const FULL_MIN_WIDTH: u16 = 80;
/// Minimum terminal height for the full layout.
const FULL_MIN_HEIGHT: u16 = 26;
/// Minimum terminal width for the compact layout.
const COMPACT_MIN_WIDTH: u16 = 40;
/// Minimum terminal height for the compact layout.
const COMPACT_MIN_HEIGHT: u16 = 12;

/// Draw the full TUI for `app` into `frame`, choosing a layout that fits the
/// terminal size and overlaying the help pane when it is open.
pub fn draw(frame: &mut Frame, app: &mut TuiApp) {
    let area = frame.area();
    if area.width < COMPACT_MIN_WIDTH || area.height < COMPACT_MIN_HEIGHT {
        draw_tiny(frame, area, app);
    } else if area.width < FULL_MIN_WIDTH || area.height < FULL_MIN_HEIGHT {
        draw_compact(frame, area, app);
    } else {
        draw_full(frame, app);
    }
    if app.show_help {
        draw_help_overlay(frame);
    }
}

// ---------------------------------------------------------------------------
// Formatting and color helpers.
// ---------------------------------------------------------------------------

/// Foreground color for the high-level status label.
fn status_color(status: TuiStatus) -> Color {
    match status {
        TuiStatus::Running | TuiStatus::Cancelling => Color::Yellow,
        TuiStatus::Completed => Color::Green,
        TuiStatus::PartialError | TuiStatus::Interrupted => Color::Red,
    }
}

/// Foreground color for an activity category label.
fn category_color(category: ActivityCategory) -> Color {
    match category {
        ActivityCategory::Copied => Color::Green,
        ActivityCategory::Duplicate => Color::Yellow,
        ActivityCategory::Burst => Color::Magenta,
        ActivityCategory::Similar => Color::Cyan,
        ActivityCategory::Skipped => Color::DarkGray,
        ActivityCategory::Error => Color::Red,
    }
}

/// Format a byte count with binary units and one decimal place (`B`..`TB`).
fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Format a duration compactly: `158.0` renders as `02m 38s`, `12.4` as `12s`.
fn format_duration_secs(secs: f64) -> String {
    let total = secs.max(0.0) as u64;
    if total < 60 {
        format!("{total}s")
    } else {
        let hours = total / 3600;
        let minutes = (total % 3600) / 60;
        let seconds = total % 60;
        if hours > 0 {
            format!("{hours}h {minutes:02}m {seconds:02}s")
        } else {
            format!("{minutes:02}m {seconds:02}s")
        }
    }
}

/// Format a byte rate as `X.X MB/s`.
fn format_rate_mb(bytes_per_sec: f64) -> String {
    format!("{:.1} MB/s", bytes_per_sec.max(0.0) / (1024.0 * 1024.0))
}

/// One statistics line: gray `label` followed by a bold colored `value`.
fn stat_line(label: &str, value: String, color: Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label} "), Style::default().fg(Color::DarkGray)),
        Span::styled(
            value,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ])
}

/// A gray label followed by plain content, e.g. `Source: /path`.
fn labeled_line(label: &str, value: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(label.to_string(), Style::default().fg(Color::DarkGray)),
        Span::raw(value.to_string()),
    ])
}

// ---------------------------------------------------------------------------
// State derivations used by the renderer.
// ---------------------------------------------------------------------------

/// Estimated time remaining as a duration, or `estimating` until a rate exists.
fn eta_text(app: &TuiApp) -> String {
    match app.eta_seconds() {
        Some(remaining) => format_duration_secs(remaining),
        None => "estimating".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Full layout (width >= 80, height >= 26).
// ---------------------------------------------------------------------------

/// Full layout: header, progress, statistics, throughput, activity, footer.
fn draw_full(frame: &mut Frame, app: &mut TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4), // header
            Constraint::Length(4), // progress
            Constraint::Length(8), // statistics
            Constraint::Length(9), // throughput
            Constraint::Min(5),    // activity
            Constraint::Length(2), // footer
        ])
        .split(frame.area());
    draw_header(frame, chunks[0], app);
    draw_progress(frame, chunks[1], app);
    draw_stats(frame, chunks[2], app);
    draw_throughput(frame, chunks[3], app);
    draw_activity(frame, chunks[4], app);
    draw_footer(frame, chunks[5], app);
}

/// Header block: version title, DRY RUN badge, status, and run roots.
fn draw_header(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let mut title = vec![Span::styled(
        format!(" PIXMOV v{} ", app.config.version),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )];
    if app.config.dry_run {
        title.push(Span::styled(
            " DRY RUN ",
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let block = Block::default()
        .borders(Borders::TOP)
        .title(Line::from(title))
        .title(
            Line::from(Span::styled(
                format!(" {} ", app.status_label()),
                Style::default()
                    .fg(status_color(app.status))
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let lines = vec![
        labeled_line("Source: ", &escape_path(&app.config.source)),
        labeled_line("Dest:   ", &escape_path(&app.config.destination)),
        labeled_line("Phase: ", app.phase.as_str()),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Overall progress gauge with ETA, or an indeterminate phase message.
fn draw_progress(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Overall progress ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    match app.progress() {
        Some((done, total)) => {
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(1)])
                .split(inner);
            let percent = app.progress_percent().unwrap_or(0.0);
            let gauge = Gauge::default()
                .ratio(percent / 100.0)
                .label(format!("{percent:.1}%  {done} / {total}"))
                .gauge_style(Style::default().fg(Color::Green));
            frame.render_widget(gauge, rows[0]);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("ETA ~", Style::default().fg(Color::DarkGray)),
                    Span::raw(format!("{}   ", eta_text(app))),
                    Span::styled("Elapsed ", Style::default().fg(Color::DarkGray)),
                    Span::raw(format_duration_secs(app.elapsed_seconds())),
                ])),
                rows[1],
            );
        }
        None => {
            let mut spans = vec![Span::styled(
                format!("Phase: {} (indeterminate)", app.phase.as_str()),
                Style::default().fg(Color::Yellow),
            )];
            spans.push(Span::styled(
                format!("   Elapsed {}", format_duration_secs(app.elapsed_seconds())),
                Style::default().fg(Color::DarkGray),
            ));
            if let Some(entries) = app.total_entries {
                spans.push(Span::styled(
                    format!("   Entries {entries}"),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            if app.planning_total > 0 {
                spans.push(Span::styled(
                    format!(
                        "   Planning {}/{}",
                        app.planning_done.min(app.planning_total),
                        app.planning_total
                    ),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), inner);
        }
    }
}

/// The 3x3 statistics grid as `[row][column]` of `(label, value, color)`.
fn stat_rows(app: &TuiApp) -> [[(&'static str, String, Color); 3]; 3] {
    let dry = app.config.dry_run;
    [
        [
            (
                if dry { "Would copy" } else { "Copied" },
                if dry {
                    app.counters.would_transfer.to_string()
                } else {
                    app.counters.transferred.to_string()
                },
                Color::Green,
            ),
            (
                "Duplicates",
                app.counters.duplicates.to_string(),
                Color::Yellow,
            ),
            ("Bursts", app.counters.bursts.to_string(), Color::Magenta),
        ],
        [
            ("Similars", app.counters.similars.to_string(), Color::Cyan),
            (
                "Unsupported",
                app.counters.unsupported.to_string(),
                Color::Gray,
            ),
            (
                "Missing date",
                app.counters.missing_date.to_string(),
                Color::Gray,
            ),
        ],
        [
            ("Errors", app.total_errors().to_string(), Color::Red),
            (
                if dry { "Bytes planned" } else { "Bytes copied" },
                if dry {
                    format_bytes(app.counters.bytes_planned)
                } else {
                    format_bytes(app.counters.bytes_transferred)
                },
                Color::Cyan,
            ),
            ("Skipped", format_bytes(app.skipped_bytes), Color::DarkGray),
        ],
    ]
}

/// Statistics grid: three columns of `label value` lines, one row per group.
fn draw_stats(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let block = Block::default().borders(Borders::ALL).title(" Statistics ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let grid = stat_rows(app);
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Ratio(1, 3); 3])
        .split(inner);
    for (index, column) in columns.iter().enumerate() {
        let mut lines: Vec<Line<'static>> = Vec::new();
        for row in &grid {
            let (label, value, color) = &row[index];
            if !lines.is_empty() {
                lines.push(Line::from(""));
            }
            lines.push(stat_line(label, value.clone(), *color));
        }
        frame.render_widget(Paragraph::new(lines), *column);
    }
}

/// Throughput panel: rate summary line, sparkline, and the time axis.
fn draw_throughput(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let files_per_sec = app.current_files_per_sec();
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Processing throughput ")
        .title(Line::from(format!("{files_per_sec:.1} files/s")).right_aligned());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // rate summary
            Constraint::Min(1),    // sparkline
            Constraint::Length(1), // axis labels
        ])
        .split(inner);
    let mb_per_sec = format_rate_mb(app.current_bytes_per_sec());
    let avg_files_per_sec = app.average_files_per_sec();
    frame.render_widget(
        Paragraph::new(Line::from(format!(
            "files/s {files_per_sec:.1}   {mb_per_sec}   avg {avg_files_per_sec:.1} files/s   elapsed {}   ETA {}",
            format_duration_secs(app.elapsed_seconds()),
            eta_text(app),
        ))),
        rows[0],
    );
    let sparkline = Sparkline::default()
        .data(app.chart_values())
        .style(Style::default().fg(Color::Cyan));
    frame.render_widget(sparkline, rows[1]);
    let pad = (rows[2].width as usize).saturating_sub(10);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("60s ago", Style::default().fg(Color::DarkGray)),
            Span::raw(" ".repeat(pad)),
            Span::styled("Now", Style::default().fg(Color::DarkGray)),
        ])),
        rows[2],
    );
}

/// Scrolling activity log with the active filter applied.
fn draw_activity(frame: &mut Frame, area: Rect, app: &mut TuiApp) {
    let title = format!(
        " Live activity [{}]{}  {} ",
        app.filter.label(),
        if app.errors_only {
            " + ERRORS ONLY"
        } else {
            ""
        },
        if app.follow { "FOLLOWING" } else { "PAUSED" },
    );
    let block = Block::default().borders(Borders::ALL).title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let rows = inner.height.max(1) as usize;
    app.set_viewport_rows(rows);
    if !app.follow {
        app.scroll_top = app.scroll_top.min(app.max_scroll_top());
    }
    let lines = activity_lines(app, rows, app.scroll_top);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Up to `rows` activity lines starting at `start`, or a placeholder.
fn activity_lines(app: &TuiApp, rows: usize, start: usize) -> Vec<Line<'static>> {
    let visible = app.visible_activity();
    if visible.is_empty() {
        return vec![Line::from(Span::styled(
            "No activity yet",
            Style::default().fg(Color::DarkGray),
        ))];
    }
    let start = start.min(visible.len());
    let end = start.saturating_add(rows).min(visible.len());
    visible[start..end]
        .iter()
        .map(|entry| activity_line(entry, app.show_details))
        .collect()
}

/// One activity line: timestamp, colored label, path, and optional details.
fn activity_line(entry: &ActivityEntry, show_details: bool) -> Line<'static> {
    let mut spans = vec![
        Span::styled(
            entry.at.format("%H:%M:%S").to_string(),
            Style::default().fg(Color::DarkGray),
        ),
        Span::raw(" "),
        Span::styled(
            format!("{:<12}", entry.label),
            Style::default()
                .fg(category_color(entry.category))
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(entry.path.clone()),
    ];
    if show_details {
        spans.push(Span::styled(
            format!("  {}  [{}]", entry.info, format_bytes(entry.size_bytes)),
            Style::default().fg(Color::DarkGray),
        ));
    }
    Line::from(spans)
}

/// Footer key hints, or nothing while the help overlay is open.
fn draw_footer(frame: &mut Frame, area: Rect, app: &TuiApp) {
    if app.show_help {
        return;
    }
    let mut spans = vec![Span::styled(
        "↑↓/PgUp/PgDn/Home/End Scroll · F Filter · E Errors · Space Freeze · D Details · ? Help · Q Cancel/Quit · Ctrl+C Cancel",
        Style::default().fg(Color::DarkGray),
    )];
    if app.dropped_events > 0 {
        spans.push(Span::styled(
            format!(" · dropped {}", app.dropped_events),
            Style::default().fg(Color::Yellow),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

// ---------------------------------------------------------------------------
// Compact and tiny fallbacks.
// ---------------------------------------------------------------------------

/// Simplified layout for small terminals of at least 40x12.
fn draw_compact(frame: &mut Frame, area: Rect, app: &mut TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // header
            Constraint::Length(1), // progress
            Constraint::Length(1), // statistics
            Constraint::Min(1),    // activity
            Constraint::Length(1), // footer
        ])
        .split(area);
    let mut title = vec![
        Span::styled(
            format!("PIXMOV v{} ", app.config.version),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            app.status_label(),
            Style::default()
                .fg(status_color(app.status))
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if app.config.dry_run {
        title.push(Span::styled(
            " DRY RUN",
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let mut header = vec![Line::from(title)];
    header.push(labeled_line("Src: ", &escape_path(&app.config.source)));
    header.push(labeled_line("Dst: ", &escape_path(&app.config.destination)));
    frame.render_widget(Paragraph::new(header), chunks[0]);
    frame.render_widget(Paragraph::new(progress_compact_line(app)), chunks[1]);
    frame.render_widget(Paragraph::new(stats_compact_line(app)), chunks[2]);
    let rows = chunks[3].height.max(1) as usize;
    app.set_viewport_rows(rows);
    let start = if app.follow {
        let tail = app.filtered_len().saturating_sub(rows);
        app.scroll_top = tail;
        tail
    } else {
        app.scroll_top = app.scroll_top.min(app.max_scroll_top());
        app.scroll_top
    };
    frame.render_widget(Paragraph::new(activity_lines(app, rows, start)), chunks[3]);
    draw_footer(frame, chunks[4], app);
}

/// One-line progress summary for compact layouts.
fn progress_compact_line(app: &TuiApp) -> Line<'static> {
    let mut spans = vec![Span::styled(
        format!("{}  ", app.phase.as_str()),
        Style::default().fg(Color::Yellow),
    )];
    match app.progress() {
        Some((done, total)) => {
            let percent = app.progress_percent().unwrap_or(0.0);
            spans.push(Span::styled(
                format!("{percent:.1}% {done}/{total}  "),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        None => spans.push(Span::styled(
            "(indeterminate)  ",
            Style::default().fg(Color::DarkGray),
        )),
    }
    spans.push(Span::styled(
        format!(
            "ETA {}  Elapsed {}",
            eta_text(app),
            format_duration_secs(app.elapsed_seconds())
        ),
        Style::default().fg(Color::DarkGray),
    ));
    Line::from(spans)
}

/// One-line counter summary for compact layouts.
fn stats_compact_line(app: &TuiApp) -> Line<'static> {
    let dry = app.config.dry_run;
    let copied = if dry {
        app.counters.would_transfer
    } else {
        app.counters.transferred
    };
    Line::from(vec![
        Span::styled(
            format!("{} {copied}  ", if dry { "Plan" } else { "Copied" }),
            Style::default().fg(Color::Green),
        ),
        Span::styled(
            format!("Dup {}  ", app.counters.duplicates),
            Style::default().fg(Color::Yellow),
        ),
        Span::styled(
            format!("Err {}  ", app.total_errors()),
            Style::default().fg(Color::Red),
        ),
        Span::styled(
            format!("Skip {}", format_bytes(app.skipped_bytes)),
            Style::default().fg(Color::DarkGray),
        ),
    ])
}

/// Minimal fallback for very small terminals: status and headline counts.
fn draw_tiny(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let dry = app.config.dry_run;
    let copied = if dry {
        app.counters.would_transfer
    } else {
        app.counters.transferred
    };
    let lines = vec![
        Line::from(vec![
            Span::styled(
                format!("PIXMOV v{} ", app.config.version),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                app.status_label(),
                Style::default()
                    .fg(status_color(app.status))
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(format!("Phase: {}", app.phase.as_str())),
        Line::from(format!(
            "{} {copied}  Dup {}  Err {}",
            if dry { "Plan" } else { "Copied" },
            app.counters.duplicates,
            app.total_errors(),
        )),
    ];
    frame.render_widget(Paragraph::new(lines), area);
}

// ---------------------------------------------------------------------------
// Help overlay.
// ---------------------------------------------------------------------------

/// Centered help overlay covering the whole terminal.
fn draw_help_overlay(frame: &mut Frame) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    let width = overlay_size(area.width);
    let height = overlay_size(area.height);
    let help_area = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Keyboard shortcuts ");
    let inner = block.inner(help_area);
    frame.render_widget(block, help_area);
    let lines = vec![
        key_line("↑ ↓ / PgUp / PgDn", "Scroll the activity log"),
        key_line("Home / End", "Jump to the top or bottom"),
        key_line("F", "Filter the activity log"),
        key_line("E", "Toggle the errors-only view"),
        key_line("Space", "Freeze or resume following"),
        key_line("D", "Show per-item details"),
        key_line("?", "Toggle this help"),
        key_line("Q", "Cancel the run, then quit"),
        key_line("Ctrl+C", "Cancel the run"),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

/// 60% of `total`, at least one cell, never larger than the screen.
fn overlay_size(total: u16) -> u16 {
    if total == 0 {
        return 0;
    }
    let scaled = (u32::from(total) * 60 / 100).max(1);
    scaled.min(u32::from(total)) as u16
}

/// One help entry: bold cyan binding plus its explanation.
fn key_line(key: &str, description: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("  {key:<22}"),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(description.to_string()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::model::{TuiConfig, TuiEvent};
    use pixmov_core::metadata::DateProvenance;
    use pixmov_core::report::{ItemRecord, ItemStatus, RunErrorRecord, RunPhase};
    use ratatui::{backend::TestBackend, Terminal};
    use std::path::PathBuf;

    fn new_app(dry_run: bool) -> TuiApp {
        TuiApp::new(TuiConfig {
            version: "0.1.0".into(),
            source: PathBuf::from("/src"),
            destination: PathBuf::from("/dst"),
            dry_run,
        })
    }

    /// Draw `app` into a `w`x`h` test terminal and return the cell grid as rows.
    fn render_text(app: &mut TuiApp, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
        term.draw(|f| draw(f, app)).expect("draw");
        let buf = term.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            text.extend((0..buf.area.width).map(|x| buf[(x, y)].symbol()));
            text.push('\n');
        }
        text
    }

    fn item(src: &str, status: ItemStatus, size: u64) -> TuiEvent {
        TuiEvent::Item(ItemRecord {
            source: PathBuf::from(src),
            status,
            size_bytes: size,
        })
    }

    fn assert_contains(text: &str, expected: &[&str]) {
        for e in expected {
            assert!(text.contains(e), "missing {e:?} in:\n{text}");
        }
    }

    #[test]
    fn full_dashboard_shows_sections_and_activity() {
        let mut app = TuiApp::new(TuiConfig {
            version: "0.1.0".into(),
            source: PathBuf::from("/Volumes/Src"),
            destination: PathBuf::from("/Volumes/Dst"),
            dry_run: false,
        });
        app.apply_event(TuiEvent::Phase(RunPhase::Planning));
        app.apply_event(TuiEvent::SourceScanned {
            total_entries: 4,
            photo_entries: 4,
        });
        app.apply_event(TuiEvent::PlanningProgress { done: 2, total: 4 });
        app.apply_event(TuiEvent::Phase(RunPhase::Processing));
        let kept = PathBuf::from("kept.jpg");
        app.apply_event(item(
            "a.jpg",
            ItemStatus::Transferred {
                target: kept.clone(),
                provenance: DateProvenance::ExifOriginal,
            },
            1000,
        ));
        app.apply_event(item(
            "b.jpg",
            ItemStatus::Duplicate {
                existing: PathBuf::from("old.jpg"),
            },
            0,
        ));
        app.apply_event(item("c.jpg", ItemStatus::Burst { kept: kept.clone() }, 500));
        app.apply_event(item("d.jpg", ItemStatus::Similar { kept }, 0));
        app.apply_event(item(
            "e.jpg",
            ItemStatus::Failed {
                code: "E".into(),
                message: "bad".into(),
            },
            0,
        ));
        let text = render_text(&mut app, 100, 35);
        assert_contains(
            &text,
            &[
                "PIXMOV",
                "0.1.0",
                "RUNNING",
                "/Volumes/Src",
                "/Volumes/Dst",
                "Overall progress",
                "Processing",
                "Statistics",
                "Copied",
                "Duplicates",
                "Bursts",
                "Similars",
                "Errors",
                "Processing throughput",
                "files/s",
                "60s ago",
                "Now",
                "Live activity",
                "FOLLOWING",
                "COPY",
                "DUPLICATE",
                "BURST",
                "SIMILAR",
                "ERROR",
            ],
        );
    }

    #[test]
    fn dry_run_details_help_frozen() {
        let mut app = new_app(true);
        app.apply_event(item(
            "p.jpg",
            ItemStatus::WouldTransfer {
                target: PathBuf::from("planned.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            42,
        ));
        app.toggle_details();
        let text = render_text(&mut app, 100, 35);
        assert_contains(
            &text,
            &["DRY RUN", "Would copy", "planned.jpg", "[exif-original]"],
        );
        app.toggle_help();
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["Keyboard shortcuts", "Freeze", "Filter", "Cancel"]);
        app.toggle_help();
        app.toggle_freeze();
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["PAUSED"]);
    }

    #[test]
    fn responsive_small_terminals_do_not_panic() {
        let mut app = new_app(false);
        app.apply_event(TuiEvent::Phase(RunPhase::Processing));
        app.apply_event(item(
            "a.jpg",
            ItemStatus::Transferred {
                target: PathBuf::from("a.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            10,
        ));
        for (w, h) in [(80, 26), (60, 18), (40, 12), (20, 6), (1, 1)] {
            let text = render_text(&mut app, w, h);
            if (w, h) == (80, 26) || (w, h) == (40, 12) {
                assert!(
                    text.contains("PIXMOV") || text.contains("RUNNING"),
                    "{w}x{h}:\n{text}"
                );
            }
        }
        let mut empty = new_app(false);
        for (w, h) in [(100, 35), (80, 26), (40, 12), (20, 6), (1, 1)] {
            let text = render_text(&mut empty, w, h);
            if (w, h) == (100, 35) {
                assert_contains(&text, &["No activity yet", "indeterminate"]);
            }
        }
    }

    #[test]
    fn filter_and_errors_only_titles() {
        let mut app = new_app(false);
        app.apply_event(item(
            "a.jpg",
            ItemStatus::Transferred {
                target: PathBuf::from("kept.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            10,
        ));
        app.apply_event(item(
            "e.jpg",
            ItemStatus::Failed {
                code: "E".into(),
                message: "bad".into(),
            },
            0,
        ));
        app.apply_event(TuiEvent::RunError(RunErrorRecord {
            code: "R".into(),
            message: "run".into(),
        }));
        for _ in 0..6 {
            app.toggle_filter();
        }
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["[ERRORS]"]);
        app.toggle_errors_only();
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["+ ERRORS ONLY"]);
        assert!(
            !text.contains("a.jpg"),
            "copy should be filtered out:\n{text}"
        );
        app.toggle_help();
        let _ = render_text(&mut app, 20, 6);
        let _ = render_text(&mut app, 1, 1);
    }
}
