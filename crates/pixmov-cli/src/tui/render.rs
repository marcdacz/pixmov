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

use pixmov_core::config::OperationMode;
use pixmov_core::report::{escape_path, RunStatus, RunSummary};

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

/// Uppercase operation-mode label shown beside the version: `COPY` or `MOVE`.
fn operation_label(mode: OperationMode) -> &'static str {
    match mode {
        OperationMode::Copy => "COPY",
        OperationMode::Move => "MOVE",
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
            Constraint::Length(5), // statistics
            Constraint::Length(6), // throughput
            Constraint::Min(5),    // activity
            Constraint::Length(1), // footer
        ])
        .split(frame.area());
    draw_header(frame, chunks[0], app);
    draw_progress(frame, chunks[1], app);
    draw_stats(frame, chunks[2], app);
    draw_throughput(frame, chunks[3], app);
    draw_activity(frame, chunks[4], app);
    draw_footer(frame, chunks[5], app);
}

/// Pixel-art PIXMOV logo rows, 23 columns wide, drawn in the full header.
const LOGO_LINES: [&str; 3] = [
    "█▀█ ███ █ █ █▄█ █▀█ █ █",
    "█▀▀  █   █  █ █ █ █ █ █",
    "█   ███ █ █ █ █ █▄█  █ ",
];

/// Per-row logo colors, a cyan gradient brightest on top.
const LOGO_COLORS: [Color; 3] = [Color::LightCyan, Color::Cyan, Color::Blue];

/// Left header column reserved for the logo, including a trailing gap.
const LOGO_WIDTH: u16 = 25;

/// The logo as styled lines, one row per gradient color.
fn logo_lines() -> Vec<Line<'static>> {
    LOGO_LINES
        .iter()
        .zip(LOGO_COLORS)
        .map(|(row, color)| {
            Line::from(Span::styled(
                (*row).to_string(),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ))
        })
        .collect()
}

/// Header block: pixel-art logo, run info lines, and right-aligned status.
fn draw_header(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let title = Line::from(Span::styled(
        " pixmov ",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ));
    let block = Block::default().borders(Borders::TOP).title(title).title(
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
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(LOGO_WIDTH), Constraint::Min(0)])
        .split(inner);
    frame.render_widget(Paragraph::new(logo_lines()), columns[0]);
    let run_kind = if app.config.dry_run {
        Span::styled(
            "DRY RUN",
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled("REAL", Style::default().fg(Color::DarkGray))
    };
    let lines = vec![
        Line::from(vec![
            Span::styled(
                format!("v{}  ", app.config.version),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}  ", operation_label(app.config.operation)),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            run_kind,
            Span::styled(
                format!("  Phase: {}", app.phase.as_str()),
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        labeled_line("Source: ", &escape_path(&app.config.source)),
        labeled_line("Dest:   ", &escape_path(&app.config.destination)),
    ];
    frame.render_widget(Paragraph::new(lines), columns[1]);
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
    // The first cell tracks the operation: copies stay in place, moves remove
    // the sources, so each mode reports its own counters and labels.
    let (first_label, first_count) = match app.config.operation {
        OperationMode::Copy => (
            if dry { "Would copy" } else { "Copied" },
            if dry {
                app.counters.would_transfer
            } else {
                app.counters.transferred
            },
        ),
        OperationMode::Move => (
            if dry { "Would move" } else { "Moved" },
            if dry {
                app.counters.would_move
            } else {
                app.counters.moved
            },
        ),
    };
    let bytes_label = if dry {
        "Bytes planned"
    } else {
        match app.config.operation {
            OperationMode::Copy => "Bytes copied",
            OperationMode::Move => "Bytes moved",
        }
    };
    [
        [
            (first_label, first_count.to_string(), Color::Green),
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
                bytes_label,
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
/// The rows stack without blank separators, so the grid fits a three-line
/// inner area (five lines including the block borders).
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
        let lines: Vec<Line<'static>> = grid
            .iter()
            .map(|row| {
                let (label, value, color) = &row[index];
                stat_line(label, value.clone(), *color)
            })
            .collect();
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
        .data(app.chart_values_for_width(rows[1].width as usize))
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
    let errors_suffix = if app.errors_only {
        " · Errors only"
    } else {
        ""
    };
    let follow_label = if app.follow {
        "ON"
    } else {
        "PAUSED (Space to resume)"
    };
    let title = format!(
        " Live activity  Filter: {}{}  Follow: {} ",
        app.filter.label(),
        errors_suffix,
        follow_label,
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
        let placeholder = if app.has_any_activity() {
            "No activity matches this filter"
        } else {
            "No activity yet"
        };
        return vec![Line::from(Span::styled(
            placeholder,
            Style::default().fg(Color::DarkGray),
        ))];
    }
    let start = start.min(visible.len());
    let end = start.saturating_add(rows).min(visible.len());
    visible[start..end]
        .iter()
        .map(|entry| activity_line(entry))
        .collect()
}

/// One activity line: timestamp, action label, size column, source path,
/// and destination info.
fn activity_line(entry: &ActivityEntry) -> Line<'static> {
    let size = entry.size_bytes.map(format_bytes).unwrap_or_default();
    Line::from(vec![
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
        Span::styled(format!("{:>9}", size), Style::default().fg(Color::DarkGray)),
        Span::raw("  "),
        Span::raw(entry.path.clone()),
        Span::styled(
            format!("  {}", entry.info),
            Style::default().fg(Color::DarkGray),
        ),
    ])
}

/// Footer key hints, or nothing while the help overlay is open.
fn draw_footer(frame: &mut Frame, area: Rect, app: &TuiApp) {
    if app.show_help {
        return;
    }
    let mut spans = vec![Span::styled(
        "↑↓/PgUp/PgDn/Home/End Scroll · F Filter · E Errors · Space Freeze · ? Help · Q Cancel/Quit · Ctrl+C Cancel",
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
            format!("{} ", operation_label(app.config.operation)),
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
                format!("{} ", operation_label(app.config.operation)),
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

// ---------------------------------------------------------------------------
// Completion summary for the terminal scrollback.
// ---------------------------------------------------------------------------

/// Total visible width of the completion box, including the side borders.
const COMPLETION_WIDTH: usize = 74;
/// Uniform visible width of one results-grid cell in the completion box.
const COMPLETION_CELL_WIDTH: usize = 22;
/// SGR code for the dim cyan box borders.
const DIM_CYAN: &str = "2;36";

/// Wrap `text` in an ANSI SGR `code`, resetting after the text.
fn paint(code: &str, text: &str) -> String {
    format!("\u{1b}[{code}m{text}\u{1b}[0m")
}

/// Visible length of `text` in characters, ignoring ANSI escape sequences.
fn visible_len(text: &str) -> usize {
    let mut chars = text.chars();
    let mut count = 0;
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Skip the sequence: an optional CSI introducer, then parameter
            // and intermediate bytes, then the final byte.
            if chars.next() == Some('[') {
                for next in chars.by_ref() {
                    if matches!(next, '\u{40}'..='\u{7e}') {
                        break;
                    }
                }
            }
        } else {
            count += 1;
        }
    }
    count
}

/// Longest prefix of `text` with at most `n` visible characters. Escape
/// sequences count as zero width and are kept whole at the end of the prefix.
fn take_visible(text: &str, n: usize) -> &str {
    let mut visible = 0;
    let mut end = text.len();
    let mut chars = text.char_indices();
    while let Some((idx, c)) = chars.next() {
        if c == '\u{1b}' {
            if let Some((_, next)) = chars.next() {
                if next == '[' {
                    for seq in chars.by_ref() {
                        if matches!(seq.1, '\u{40}'..='\u{7e}') {
                            break;
                        }
                    }
                }
            }
            continue;
        }
        if visible == n {
            end = idx;
            break;
        }
        visible += 1;
    }
    &text[..end]
}

/// Wrap `text` into lines of at most `width` visible characters, breaking at
/// spaces where possible. Escape sequences count as zero width and stay
/// attached to the word they decorate; a word longer than `width` is
/// hard-split by visible character.
fn wrap_visible(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut line_width = 0usize;
    for word in text.split(' ') {
        let mut word = word;
        loop {
            let room = width.saturating_sub(line_width + usize::from(!line.is_empty()));
            let word_width = visible_len(word);
            if word_width <= room {
                if !line.is_empty() {
                    line.push(' ');
                    line_width += 1;
                }
                line.push_str(word);
                line_width += word_width;
                break;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                line_width = 0;
                continue;
            }
            // The word cannot fit even on an empty line: hard-split it.
            let head = take_visible(word, width);
            line.push_str(head);
            lines.push(std::mem::take(&mut line));
            word = &word[head.len()..];
        }
    }
    lines.push(line);
    lines
}

/// One content line between the side borders, wrapped and padded to `inner`
/// visible characters, with dim cyan side bars.
fn completion_rows(content: &str, inner: usize) -> Vec<String> {
    wrap_visible(content, inner)
        .into_iter()
        .map(|line| {
            let pad = inner.saturating_sub(visible_len(&line));
            format!(
                "{}{}{}{}",
                paint(DIM_CYAN, "│ "),
                line,
                " ".repeat(pad),
                paint(DIM_CYAN, " │"),
            )
        })
        .collect()
}

/// The plain SGR code for a run status: green, yellow, or red.
fn status_code(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Completed => "32",
        RunStatus::PartialError => "33",
        RunStatus::Interrupted => "31",
    }
}

/// One results-grid cell in the completion box: a dim label, a space, then a
/// bold colored value, padded to [`COMPLETION_CELL_WIDTH`] visible characters
/// so the grid columns line up.
fn completion_cell(label: &str, value: u64, value_code: &str) -> String {
    let value = value.to_string();
    let text = format!("{} {}", paint("2", label), paint(value_code, &value));
    let pad = COMPLETION_CELL_WIDTH.saturating_sub(visible_len(label) + 1 + value.len());
    format!("{text}{}", " ".repeat(pad))
}

/// Format the final completion summary for `summary` as an ANSI-styled box
/// for the terminal scrollback, with no trailing newline.
pub fn format_completion(summary: &RunSummary) -> String {
    let inner = COMPLETION_WIDTH - 4;
    let border = "─".repeat(COMPLETION_WIDTH - 2);
    let mut rows = vec![paint(DIM_CYAN, &format!("╭{border}╮"))];

    // Headline: symbol and message colored by the run status, with a dim
    // dry-run suffix when the run was a forecast.
    let (symbol, message) = match summary.status {
        RunStatus::Completed => ("✔", "Pixmov completed successfully"),
        RunStatus::PartialError => ("⚠", "Pixmov completed with errors"),
        RunStatus::Interrupted => ("■", "Pixmov interrupted"),
    };
    let mut headline = paint(
        &format!("1;{}", status_code(summary.status)),
        &format!("{symbol}  {message}"),
    );
    if summary.dry_run {
        headline = format!("{headline} {}", paint("2", "· dry run forecast"));
    }
    rows.extend(completion_rows(&headline, inner));

    // Results grid: three padded cells per row, dim labels with bold colored
    // values. Failure counters turn red only when something actually failed.
    rows.extend(completion_rows("", inner));
    let counters = &summary.counters;
    let error_code = |n: u64| if n > 0 { "1;31" } else { "2" };
    // Move runs report moved/planned-move counts; copy runs keep the
    // transferred/would-transfer pair.
    let (outcome_cell, planned_cell) = match summary.operation {
        OperationMode::Copy => (
            completion_cell("Transferred", counters.transferred, "1;32"),
            completion_cell("Would transfer", counters.would_transfer, "1;32"),
        ),
        OperationMode::Move => (
            completion_cell("Moved", counters.moved, "1;32"),
            completion_cell("Would move", counters.would_move, "1;32"),
        ),
    };
    rows.extend(completion_rows(
        &format!(
            "{}{}{}",
            completion_cell("Scanned", counters.scanned, "1;36"),
            outcome_cell,
            planned_cell,
        ),
        inner,
    ));
    rows.extend(completion_rows(
        &format!(
            "{}{}{}",
            completion_cell("Duplicates", counters.duplicates, "1;33"),
            completion_cell("Bursts", counters.bursts, "1;35"),
            completion_cell("Similars", counters.similars, "1;36"),
        ),
        inner,
    ));
    rows.extend(completion_rows(
        &format!(
            "{}{}{}",
            completion_cell("Unsupported", counters.unsupported, "1;37"),
            completion_cell("Missing date", counters.missing_date, "1;37"),
            completion_cell("Special", counters.special, "1;37"),
        ),
        inner,
    ));
    rows.extend(completion_rows(
        &format!(
            "{}{}",
            completion_cell("Failed", counters.failed, error_code(counters.failed)),
            completion_cell(
                "Run errors",
                counters.run_errors,
                error_code(counters.run_errors)
            ),
        ),
        inner,
    ));

    // Bytes moved and total elapsed time, then overall run throughput.
    rows.extend(completion_rows("", inner));
    let bytes = if summary.dry_run {
        counters.bytes_planned
    } else {
        counters.bytes_transferred
    };
    let byte_word = match (summary.dry_run, summary.operation) {
        (true, _) => "planned",
        (false, OperationMode::Move) => "moved",
        (false, OperationMode::Copy) => "copied",
    };
    rows.extend(completion_rows(
        &format!(
            "{} {} · {} {}",
            paint("2", "Bytes:"),
            paint("36", &format!("{} {byte_word}", format_bytes(bytes))),
            paint("2", "Elapsed:"),
            paint(
                "32",
                &format!("{:.1}s", summary.timings.total.as_secs_f64())
            ),
        ),
        inner,
    ));
    let total = summary.timings.total.as_secs_f64().max(1e-6);
    let files_per_sec = counters.scanned as f64 / total;
    let mb_per_sec = bytes as f64 / total / (1024.0 * 1024.0);
    rows.extend(completion_rows(
        &format!(
            "{} {} files/s · {} MB/s",
            paint("2", "Throughput:"),
            paint("36", &format!("{files_per_sec:.1}")),
            paint("36", &format!("{mb_per_sec:.2}")),
        ),
        inner,
    ));

    // The full index diagnostics are printed separately below the box.
    rows.extend(completion_rows(
        &paint("2", "Index diagnostics printed below"),
        inner,
    ));

    rows.push(paint(DIM_CYAN, &format!("╰{border}╯")));
    rows.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::model::{ActivityFilter, TuiConfig, TuiEvent, ACTIVITY_CAPACITY};
    use pixmov_core::metadata::DateProvenance;
    use pixmov_core::report::{
        IndexDiagnostics, ItemRecord, ItemStatus, RunCounters, RunErrorRecord, RunPhase, Timings,
    };
    use ratatui::{backend::TestBackend, Terminal};
    use std::path::PathBuf;

    fn new_app(dry_run: bool) -> TuiApp {
        TuiApp::new(TuiConfig {
            version: "0.1.0".into(),
            source: PathBuf::from("/src"),
            destination: PathBuf::from("/dst"),
            dry_run,
            operation: pixmov_core::config::OperationMode::Copy,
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
            operation: pixmov_core::config::OperationMode::Copy,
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
                "█",
                "pixmov",
                "0.1.0",
                "REAL",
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
                "Filter: ALL",
                "Follow: ON",
                "COPY",
                "DUPLICATE",
                "BURST",
                "SIMILAR",
                "ERROR",
                // Destination info is always shown.
                "-> kept.jpg",
            ],
        );
        // The size column sits between the action label and the source path.
        let row = text
            .lines()
            .find(|line| line.contains("COPY") && line.contains("a.jpg"))
            .expect("activity row with COPY");
        let copy_pos = row.find("COPY").unwrap();
        let size_pos = row.find("1000 B").unwrap();
        let src_pos = row.find("a.jpg").unwrap();
        assert!(
            copy_pos < size_pos && size_pos < src_pos,
            "size should follow the label and precede the path:\n{row}"
        );
    }

    #[test]
    fn dry_run_help_frozen() {
        let mut app = new_app(true);
        app.apply_event(item(
            "p.jpg",
            ItemStatus::WouldTransfer {
                target: PathBuf::from("planned.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            42,
        ));
        // The size shows by default between the action label and the path.
        let text = render_text(&mut app, 100, 35);
        assert_contains(
            &text,
            &[
                "DRY RUN",
                "Would copy",
                "planned.jpg",
                "[exif-original]",
                "42 B",
            ],
        );
        let row = text
            .lines()
            .find(|line| line.contains("p.jpg"))
            .expect("activity row with p.jpg");
        let size_pos = row.find("42 B").unwrap();
        let src_pos = row.find("p.jpg").unwrap();
        assert!(
            size_pos < src_pos,
            "size should precede the source path:\n{row}"
        );
        app.toggle_help();
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["Keyboard shortcuts", "Freeze", "Filter", "Cancel"]);
        app.toggle_help();
        app.toggle_freeze();
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["Follow: PAUSED (Space to resume)"]);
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
            match (w, h) {
                (80, 26) => {
                    // Full layout: logo plus right-aligned status in the header.
                    assert_contains(&text, &["█", "RUNNING"]);
                }
                (40, 12) => {
                    // Compact fallback keeps the plain PIXMOV wordmark.
                    assert!(text.contains("PIXMOV"), "{w}x{h}:\n{text}");
                }
                _ => {}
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
        assert_contains(&text, &["Filter: ERRORS"]);
        assert!(
            !text.contains("Errors only"),
            "no errors suffix while errors-only is off:\n{text}"
        );
        app.toggle_errors_only();
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["Filter: ERRORS · Errors only"]);
        assert!(
            !text.contains("a.jpg"),
            "copy should be filtered out:\n{text}"
        );
        app.toggle_help();
        let _ = render_text(&mut app, 20, 6);
        let _ = render_text(&mut app, 1, 1);
    }

    #[test]
    fn empty_activity_placeholders() {
        // An empty run logs "No activity yet".
        let mut app = new_app(false);
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["No activity yet"]);
        // A copied entry hidden by the SKIPPED filter logs the filter placeholder.
        app.apply_event(item(
            "a.jpg",
            ItemStatus::Transferred {
                target: PathBuf::from("kept.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            10,
        ));
        for _ in 0..5 {
            app.toggle_filter();
        }
        assert_eq!(
            app.filter,
            crate::tui::model::ActivityFilter::Skipped,
            "five toggles from ALL land on SKIPPED"
        );
        let text = render_text(&mut app, 100, 35);
        assert_contains(
            &text,
            &["Filter: SKIPPED", "No activity matches this filter"],
        );
        assert!(
            !text.contains("No activity yet"),
            "placeholder should reflect the active filter:\n{text}"
        );
    }

    #[test]
    fn errors_filter_renders_retained_errors_after_eviction() {
        let mut app = new_app(false);
        // Log one error first, then enough normal activity to evict it from
        // the bounded activity log while the dedicated error buffer keeps it.
        app.apply_event(TuiEvent::RunError(RunErrorRecord {
            code: "RENDER".into(),
            message: "retained render error".into(),
        }));
        let skip = item("f.jpg", ItemStatus::Unsupported, 0);
        for _ in 0..ACTIVITY_CAPACITY + 5 {
            app.apply_event(skip.clone());
        }
        // The error is gone from the activity log but retained in its lane.
        assert!(app
            .activity
            .iter()
            .all(|e| e.category != ActivityCategory::Error));
        assert!(app.has_any_activity());
        // Cycle the filter to ERRORS the way the user does (each toggle also
        // snaps the viewport to the tail), then render.
        for _ in 0..6 {
            app.toggle_filter();
        }
        assert_eq!(app.filter, ActivityFilter::Errors);
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["retained render error"]);
        assert!(
            !text.contains("No activity matches this filter"),
            "retained error should render:\n{text}"
        );
        // The errors-only view renders it too.
        app.toggle_errors_only();
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["retained render error"]);
        assert!(
            !text.contains("No activity matches this filter"),
            "retained error should render (errors-only):\n{text}"
        );
    }

    #[test]
    fn duplicate_filter_renders_retained_entry_after_eviction() {
        let mut app = new_app(false);
        // Log one duplicate first, then enough copies to evict it from the
        // bounded activity log while the Duplicates lane keeps it.
        app.apply_event(item(
            "dup.jpg",
            ItemStatus::Duplicate {
                existing: PathBuf::from("old.jpg"),
            },
            0,
        ));
        let copy = item(
            "c.jpg",
            ItemStatus::Transferred {
                target: PathBuf::from("kept.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            0,
        );
        for _ in 0..ACTIVITY_CAPACITY + 5 {
            app.apply_event(copy.clone());
        }
        // The duplicate is gone from the activity log but still retained.
        assert!(app
            .activity
            .iter()
            .all(|e| e.category != ActivityCategory::Duplicate));
        assert!(app.has_any_activity());
        // Cycle the filter to DUPLICATES the way the user does (two toggles
        // from ALL; each toggle snaps the viewport to the tail), then render.
        for _ in 0..2 {
            app.toggle_filter();
        }
        assert_eq!(app.filter, ActivityFilter::Duplicates);
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["dup.jpg", "DUPLICATE"]);
        assert!(
            !text.contains("No activity matches this filter"),
            "retained duplicate should render:\n{text}"
        );
        // The SKIPPED filter shows it too (three more toggles from
        // DUPLICATES land on SKIPPED).
        for _ in 0..3 {
            app.toggle_filter();
        }
        assert_eq!(app.filter, ActivityFilter::Skipped);
        let text = render_text(&mut app, 100, 35);
        assert_contains(&text, &["dup.jpg"]);
        assert!(
            !text.contains("No activity matches this filter"),
            "retained duplicate should render (Skipped):\n{text}"
        );
    }

    #[test]
    fn activity_gets_reclaimed_full_layout_space() {
        let mut app = new_app(false);
        for i in 0..20 {
            app.apply_event(item(
                &format!("f{i:02}.jpg"),
                ItemStatus::Transferred {
                    target: PathBuf::from(format!("t{i:02}.jpg")),
                    provenance: DateProvenance::ExifOriginal,
                },
                10,
            ));
        }
        let text = render_text(&mut app, 100, 35);
        let copies = text.lines().filter(|line| line.contains("COPY")).count();
        assert!(
            copies >= 10,
            "expected at least 10 COPY lines in the reclaimed activity area, got {copies}:\n{text}"
        );
    }

    #[test]
    fn move_mode_header_stats_and_activity() {
        let mut app = TuiApp::new(TuiConfig {
            version: "0.1.0".into(),
            source: PathBuf::from("/src"),
            destination: PathBuf::from("/dst"),
            dry_run: false,
            operation: pixmov_core::config::OperationMode::Move,
        });
        app.apply_event(item(
            "m.jpg",
            ItemStatus::Moved {
                target: PathBuf::from("moved.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            10,
        ));
        let text = render_text(&mut app, 100, 35);
        // Header shows MOVE, stats use move labels, activity labels MOVE.
        assert_contains(&text, &["MOVE", "Moved", "-> moved.jpg"]);
        assert!(
            !text.contains("Copied"),
            "no copy stats labels in move mode:\n{text}"
        );
        // Compact and tiny fallbacks include the mode in the title line.
        let compact = render_text(&mut app, 60, 18);
        assert!(
            compact.contains("PIXMOV v0.1.0 MOVE"),
            "compact title should include MOVE:\n{compact}"
        );
        let tiny = render_text(&mut app, 20, 6);
        assert!(
            tiny.contains("MOVE"),
            "tiny title should include MOVE:\n{tiny}"
        );

        // The dry-run forecast shows DRY RUN with the move plan labels.
        let mut dry = TuiApp::new(TuiConfig {
            version: "0.1.0".into(),
            source: PathBuf::from("/src"),
            destination: PathBuf::from("/dst"),
            dry_run: true,
            operation: pixmov_core::config::OperationMode::Move,
        });
        dry.apply_event(item(
            "p.jpg",
            ItemStatus::WouldMove {
                target: PathBuf::from("planned.jpg"),
                provenance: DateProvenance::ExifOriginal,
            },
            10,
        ));
        let dry_text = render_text(&mut dry, 100, 35);
        assert_contains(&dry_text, &["DRY RUN", "Would move", "PLAN MOVE"]);
        assert!(
            !dry_text.contains("Would copy"),
            "no copy plan label in move mode:\n{dry_text}"
        );
    }

    #[test]
    fn throughput_sparkline_spans_full_chart_width() {
        let mut app = new_app(false);
        // Sixty nonzero buckets; the smallest still scales to a visible bar
        // (value 4 of max 63 in a two-row area is one eighth high).
        for files in 0..60u64 {
            app.buckets.push_back((files + 4, 0));
        }
        let text = render_text(&mut app, 100, 35);
        let lines: Vec<&str> = text.lines().collect();
        // The axis row sits directly below the sparkline; find it by label.
        let axis = lines
            .iter()
            .position(|line| line.contains("60s ago"))
            .expect("throughput axis row");
        let spark = lines[axis - 1];
        // Strip the block side borders; both chart ends must hold bar glyphs,
        // proving the chart spans the full inner width instead of stopping
        // after 60 columns.
        let inner = spark.trim_matches('│');
        let bars = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        let left = inner.chars().next().expect("sparkline row content");
        let right = inner.chars().next_back().expect("sparkline row content");
        assert!(
            bars.contains(&left),
            "leftmost chart column should hold a bar, got {left:?}:\n{text}"
        );
        assert!(
            bars.contains(&right),
            "rightmost chart column should hold a bar, got {right:?}:\n{text}"
        );
    }

    // -- completion summary box ---------------------------------------------

    /// Remove simple ANSI `ESC[...m` sequences for content and width checks.
    fn strip_ansi(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' && chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn completion_summary(status: RunStatus, dry_run: bool) -> RunSummary {
        RunSummary {
            status,
            dry_run,
            operation: pixmov_core::config::OperationMode::Copy,
            counters: RunCounters {
                scanned: 7,
                transferred: 3,
                duplicates: 2,
                bytes_transferred: 17000,
                ..RunCounters::default()
            },
            diagnostics: IndexDiagnostics {
                destination_paths_inspected: 12,
                cached_digests_reused: 5,
                destination_digests_computed: 3,
                copy_verify_bytes_read: 17000,
                ..IndexDiagnostics::default()
            },
            timings: Timings {
                total: std::time::Duration::from_secs(2),
                ..Timings::default()
            },
            started_at: chrono::Utc::now(),
            finished_at: chrono::Utc::now(),
        }
    }

    /// Assert every line of the ANSI-stripped box has the same visible width.
    fn assert_uniform_box_width(text: &str) {
        let plain = strip_ansi(text);
        let widths: Vec<usize> = plain.lines().map(|line| line.chars().count()).collect();
        assert!(
            widths.windows(2).all(|w| w[0] == w[1]),
            "ragged box lines {widths:?}:\n{plain}"
        );
        assert!(
            (72..=76).contains(&widths[0]),
            "box width {} outside 72..=76:\n{plain}",
            widths[0]
        );
    }

    #[test]
    fn completion_box_completed() {
        let text = format_completion(&completion_summary(RunStatus::Completed, false));
        let plain = strip_ansi(&text);
        assert_contains(
            &plain,
            &[
                "╭",
                "╮",
                "│",
                "╰",
                "╯",
                "✔  Pixmov completed successfully",
                "Scanned 7",
                "Transferred 3",
                "Would transfer 0",
                "Duplicates 2",
                "Failed 0",
                // 17000 bytes format as 16.6 KB with binary units.
                "Bytes:",
                "16.6 KB",
                "Elapsed: 2.0s",
                "Throughput:",
                "Index diagnostics printed below",
            ],
        );
        assert!(
            !plain.contains("Status: completed"),
            "no duplicated status line:\n{plain}"
        );
        assert!(!plain.contains("100%"), "no progress percentage:\n{plain}");
        assert!(!plain.contains("██"), "no progress bar:\n{plain}");
        assert!(!text.ends_with('\n'), "no trailing newline");
        assert_uniform_box_width(&text);
    }

    #[test]
    fn completion_box_partial_error_and_interrupted() {
        let partial = format_completion(&completion_summary(RunStatus::PartialError, false));
        assert_contains(
            &strip_ansi(&partial),
            &["⚠  Pixmov completed with errors", "Failed", "Run errors"],
        );
        assert_uniform_box_width(&partial);
        let interrupted = format_completion(&completion_summary(RunStatus::Interrupted, false));
        assert_contains(&strip_ansi(&interrupted), &["■  Pixmov interrupted"]);
        assert_uniform_box_width(&interrupted);
    }

    #[test]
    fn completion_box_dry_run_forecast() {
        let text = format_completion(&completion_summary(RunStatus::Completed, true));
        let plain = strip_ansi(&text);
        assert_contains(&plain, &["· dry run forecast", "Would transfer", "planned"]);
        assert_uniform_box_width(&text);
    }

    #[test]
    fn completion_box_move_mode() {
        let mut summary = completion_summary(RunStatus::Completed, false);
        summary.operation = pixmov_core::config::OperationMode::Move;
        summary.counters.transferred = 0;
        summary.counters.moved = 3;
        summary.counters.would_move = 1;
        // bytes_transferred stays 17000 from the shared fixture.
        let text = format_completion(&summary);
        let plain = strip_ansi(&text);
        assert_contains(
            &plain,
            &["Scanned 7", "Moved 3", "Would move 1", "16.6 KB moved"],
        );
        assert!(
            !plain.contains("Transferred 3"),
            "no copy outcome label in move mode:\n{plain}"
        );
        assert!(
            !plain.contains("copied"),
            "no copied byte word in move mode:\n{plain}"
        );
        assert_uniform_box_width(&text);
    }

    #[test]
    fn completion_helpers_measure_and_wrap() {
        assert_eq!(visible_len("\u{1b}[1;32mok\u{1b}[0m"), 2);
        assert_eq!(visible_len("plain"), 5);
        assert_eq!(take_visible("\u{1b}[36mabc", 1), "\u{1b}[36ma");
        let wrapped = wrap_visible("aaaa bbbb", 4);
        assert_eq!(wrapped, vec!["aaaa".to_string(), "bbbb".to_string()]);
        assert_eq!(wrap_visible("", 10), vec![String::new()]);
    }
}
