mod cost;
mod models;

use crate::app::HarnessView;
use crate::app::{
    AccentTheme, ActiveScreen, ApiStatGraph, ApiStatGrouping, AppState, BarFillMode,
    ChartOrientation, DayRange, LimitResetButtonState, MachineScope, UiClickAction, UiHitTarget,
};
use crate::harness::{Harness, HarnessPage};
use crate::locale::{DisplayFormatter, DisplayStyle};
use crate::usage::{
    format_compact_kmb, format_count, format_duration_compact, format_tokens_compact,
    format_tokens_overview, ChartRange, ProjectActivity, UsageDay, UsageMetric, UsageZone,
    ACTIVITY_TIMELINE_WEEKS,
};
use anyhow::Result;
use chrono::{
    Datelike, Duration as ChronoDuration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc, Weekday,
};
use crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    buffer::Buffer,
    layout::{Alignment, Constraint, Direction, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    symbols,
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap},
    Frame, Terminal,
};
use std::collections::BTreeMap;
use std::io::{self, Stdout};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const WEEKLY_PACE_ORANGE_BG: Color = Color::Rgb(160, 80, 0);

const ACTIVITY_PROJECT_HEIGHT: u16 = 9;
const ACTIVITY_PROJECT_STRIDE: u16 = 10;
const ACTIVITY_WEEKDAY_LABEL_WIDTH: u16 = 4;
const ACTIVITY_BASE_COLORS: [Color; 3] =
    [Color::Indexed(23), Color::Indexed(30), Color::Indexed(37)];
const ACTIVITY_COLOR_LEVELS: usize = ACTIVITY_BASE_COLORS.len() + 1;
const TEXTURED_BAR_GLYPH: char = '\u{2591}';
const SOLID_BAR_GLYPH: char = '\u{2588}';
const WEEKLY_GAUGE_DAYS: usize = 7;
const LIMIT_GAUGE_FILL: &str = "\u{2588}";
const LIMIT_GAUGE_DIVIDER: &str = "\u{2595}";
const LIMIT_GAUGE_FILLED_DIVIDER: &str = "\u{2589}";
const USAGE_HEADER_HEIGHT: u16 = 3;

#[derive(Clone)]
struct BarFill {
    glyph: char,
    cell_style: Style,
    value_style: Style,
}

fn alternating_bar_fill(
    index: usize,
    accent_color: Color,
    accent_bright_color: Color,
    mode: BarFillMode,
) -> BarFill {
    match (mode, index.is_multiple_of(2)) {
        (BarFillMode::Semigraphic, true) => BarFill {
            glyph: TEXTURED_BAR_GLYPH,
            cell_style: Style::default().fg(accent_bright_color),
            value_style: Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        },
        (BarFillMode::Semigraphic, false) => BarFill {
            glyph: SOLID_BAR_GLYPH,
            cell_style: Style::default().fg(accent_bright_color),
            value_style: Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        },
        (BarFillMode::DualColorBackground, true) => BarFill {
            glyph: ' ',
            cell_style: Style::default().bg(accent_color),
            value_style: Style::default()
                .fg(Color::Black)
                .bg(accent_color)
                .add_modifier(Modifier::BOLD),
        },
        (BarFillMode::DualColorBackground, false) => BarFill {
            glyph: ' ',
            cell_style: Style::default().bg(accent_bright_color),
            value_style: Style::default()
                .fg(Color::Black)
                .bg(accent_bright_color)
                .add_modifier(Modifier::BOLD),
        },
    }
}

pub fn init_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok(terminal)
}

pub fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;
    Ok(())
}

pub fn format_updated_label(updated_at: Instant) -> String {
    let secs = updated_at.elapsed().as_secs();
    if secs < 10 {
        "Updated just now".to_string()
    } else if secs < 60 {
        format!("Updated {secs}s ago")
    } else {
        let mins = secs / 60;
        if mins < 60 {
            format!("Updated {mins}m ago")
        } else {
            let hours = mins / 60;
            format!("Updated {hours}h ago")
        }
    }
}

fn cache_hit_rate_label(
    prompt_tokens: i64,
    cache_read_tokens: i64,
    formatter: DisplayFormatter<'_>,
) -> String {
    let rate = if prompt_tokens > 0 {
        ((cache_read_tokens as f64) / (prompt_tokens as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    format!("Hit Rate {}%", formatter.format_one_decimal(rate))
}

pub fn render(frame: &mut Frame<'_>, state: &mut AppState) {
    state.ui_hit_targets.clear();
    state.usage_scroll_area = None;
    state.cost_projects_area = None;
    state.activity_scroll_area = None;
    state.api_stat_scroll_area = None;
    let area = frame.area();
    let (navigation, navigation_targets) =
        navigation_title(area, state.active_screen, state.harness_page);
    state.ui_hit_targets.extend(navigation_targets);
    let (quit, quit_targets) =
        quit_title(area, state.quit_confirm_open, state.skip_quit_confirmation);
    state.ui_hit_targets.extend(quit_targets);

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .title(Span::styled(
            app_title(),
            Style::default().add_modifier(Modifier::BOLD),
        ))
        .title_top(navigation.right_aligned())
        .title_bottom(quit.right_aligned());
    frame.render_widget(outer, area);

    let inner = apply_margin(
        area,
        Margin {
            vertical: 1,
            horizontal: 2,
        },
    );

    match state.active_screen {
        ActiveScreen::Usage => {
            let footer_height = footer_height(inner.width, state);
            let chunks = usage_screen_layout(inner, footer_height);

            render_header(frame, chunks[0], state);
            render_usage(frame, chunks[1], state);
            render_footer(frame, chunks[2], state);

            if state.show_help {
                render_help_overlay(frame, area, state.active_screen, state.sync.is_some());
            }
            if state.no_sessions_confirm_open {
                render_no_sessions_overlay(frame, area, state);
            }
        }
        ActiveScreen::Models | ActiveScreen::Cost => {
            let footer_height = footer_height(inner.width, state);
            let chunks = usage_screen_layout(inner, footer_height);

            let screen = state.active_screen;
            let title = match screen {
                ActiveScreen::Models => "MODELS :: ",
                _ => "COST :: ",
            };
            render_harness_header(frame, chunks[0], state, title);
            match screen {
                ActiveScreen::Models => models::render(frame, chunks[1], state),
                _ => cost::render(frame, chunks[1], state),
            }
            render_footer(frame, chunks[2], state);

            if state.show_help {
                render_help_overlay(frame, area, screen, state.sync.is_some());
            }
        }
        ActiveScreen::Activity => {
            let footer_height = footer_height(inner.width, state);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(0),
                    Constraint::Length(footer_height),
                ])
                .split(inner);

            render_harness_header(frame, chunks[0], state, "PROJECT_ACTIVITY :: ");
            render_activity(frame, chunks[1], state);
            render_footer(frame, chunks[2], state);

            if state.show_help {
                render_help_overlay(frame, area, state.active_screen, state.sync.is_some());
            }
        }
        ActiveScreen::ApiStat => {
            let footer_height = footer_height(inner.width, state);
            let chunks = usage_screen_layout(inner, footer_height);

            render_api_stat_header(frame, chunks[0], state);
            render_api_stats(frame, chunks[1], state);
            render_footer(frame, chunks[2], state);

            if state.show_help {
                render_help_overlay(frame, area, state.active_screen, state.sync.is_some());
            }
        }
        ActiveScreen::LimitResets => {
            let footer_height = footer_height(inner.width, state);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(0),
                    Constraint::Length(footer_height),
                ])
                .split(inner);

            render_limit_resets_header(frame, chunks[0], state);
            render_limit_resets(frame, chunks[1], state);
            render_footer(frame, chunks[2], state);

            if state.show_help {
                render_help_overlay(frame, area, state.active_screen, state.sync.is_some());
            }
        }
        ActiveScreen::Read => {
            // The browser filters its catalog to the selected view.
            state
                .read_browser
                .set_harness_filter(usage_view_harness(state.harness_view));
            // Distributed mode: the other machines' sessions are listed when
            // the machine scope is all PCs.
            let pills_extra = match state.sync.as_ref() {
                Some(sync) => {
                    let (sessions, show, hide_local) = sync.history_view(state.machine_scope);
                    state.read_browser.set_remote_view(
                        &sessions,
                        show,
                        hide_local,
                        Some(&sync.settings.machine.name),
                    );
                    if sync.peers.is_empty() {
                        0
                    } else {
                        machine_pills_width(sync).min(MACHINE_PILLS_MAX_RESERVED)
                    }
                }
                None => {
                    state.read_browser.clear_remote_view();
                    0
                }
            };
            // The harness pills are wider than the room the header keeps for
            // them when a page has more of them (the ALL page has five).
            let pills_extra = pills_extra.saturating_add(
                harness_pills_width(state).saturating_sub(crate::read::tui::HISTORY_PILLS_WIDTH),
            );
            state.read_browser.set_pills_extra(pills_extra);
            // Project totals come from this machine's snapshots of the
            // harnesses shown.
            let usage_snapshots: Vec<Arc<crate::usage::LocalUsageSnapshot>> =
                view_harnesses(state.harness_view, state.harness_page)
                    .iter()
                    .filter_map(|harness| state.local_usage_snapshot(*harness))
                    .collect();
            let usages: Vec<&crate::usage::LocalUsageSnapshot> =
                usage_snapshots.iter().map(Arc::as_ref).collect();
            // A project's models are counted in the snapshots of the machine
            // scope, so they include the other machines' usage of it.
            let model_snapshots: Vec<Arc<crate::usage::LocalUsageSnapshot>> =
                view_harnesses(state.harness_view, state.harness_page)
                    .iter()
                    .filter_map(|harness| state.usage_snapshot(*harness))
                    .collect();
            let model_refs: Vec<&crate::usage::LocalUsageSnapshot> =
                model_snapshots.iter().map(Arc::as_ref).collect();
            let system_locale = state.system_locale.clone();
            let formatter = DisplayFormatter::new(state.display_style, &system_locale);
            let accent_text_color = state.accent_text_color();
            let harness_colors = crate::harness::ALL_HARNESSES
                .map(|harness| state.harness_themes.get(harness).text_color());
            state.read_browser.set_harness_colors(harness_colors);
            crate::read::tui::render(
                frame,
                inner,
                &mut state.read_browser,
                crate::read::tui::ProjectUsageSource {
                    local: &usages,
                    scoped: &model_refs,
                    zone: state.usage_zone,
                },
                state
                    .codex_usage_error
                    .as_deref()
                    .or(state.claude_usage_error.as_deref()),
                formatter,
                accent_text_color,
            );
            render_history_style_controls(frame, inner, state);
            let (x, y, right) = crate::read::tui::history_title_end(inner, pills_extra);
            let pills_end = render_harness_pills(frame, state, x, y, right);
            render_machine_pills(frame, state, pills_end, y, right);
        }
    }

    if state.history_catalog_scan_prompt {
        render_history_catalog_scan_confirmation(frame, area, state);
    } else if state.limit_reset_confirm_open {
        render_limit_reset_confirmation(frame, area, state);
    } else if state.quit_confirm_open {
        render_quit_confirmation(frame, area, state);
    } else if state.quit_preference_prompt.is_some() {
        render_quit_preference_confirmation(frame, area, state);
    }
}

fn app_title() -> String {
    format!(" llmon :: {} ", env!("CARGO_PKG_VERSION"))
}

fn usage_screen_layout(area: Rect, footer_height: u16) -> [Rect; 3] {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(USAGE_HEADER_HEIGHT),
            Constraint::Min(0),
            Constraint::Length(footer_height),
        ])
        .split(area);
    [chunks[0], chunks[1], chunks[2]]
}

fn navigation_title(
    area: Rect,
    active_screen: ActiveScreen,
    page: HarnessPage,
) -> (Line<'static>, Vec<UiHitTarget>) {
    let title_area = Rect::new(
        area.x.saturating_add(1),
        area.y,
        area.width.saturating_sub(2),
        1,
    );
    // APISTAT and LIMITS are Codex account screens: only on the first page.
    let account_screens = page.contains(Harness::Codex);
    let mut segments = vec![
        (" ", None),
        (
            " USAGE ",
            Some(UiClickAction::SetScreen(ActiveScreen::Usage)),
        ),
        (
            " MODELS ",
            Some(UiClickAction::SetScreen(ActiveScreen::Models)),
        ),
        (" COST ", Some(UiClickAction::SetScreen(ActiveScreen::Cost))),
        (
            " APISTAT ",
            Some(UiClickAction::SetScreen(ActiveScreen::ApiStat)),
        ),
        (
            " ACTIVITY ",
            Some(UiClickAction::SetScreen(ActiveScreen::Activity)),
        ),
        (
            " LIMITS ",
            Some(UiClickAction::SetScreen(ActiveScreen::LimitResets)),
        ),
        (
            " HISTORY ",
            Some(UiClickAction::SetScreen(ActiveScreen::Read)),
        ),
    ];
    if !account_screens {
        segments.retain(|(text, _)| *text != " APISTAT " && *text != " LIMITS ");
    }
    let app_title_width = UnicodeWidthStr::width(app_title().as_str());
    let navigation_width = segments
        .iter()
        .map(|(text, _)| UnicodeWidthStr::width(*text))
        .sum::<usize>();
    if app_title_width
        .saturating_add(1)
        .saturating_add(navigation_width)
        > title_area.width as usize
    {
        return (Line::default(), Vec::new());
    }

    let mut spans = vec![
        Span::raw(" "),
        pill("USAGE", active_screen == ActiveScreen::Usage),
        pill("MODELS", active_screen == ActiveScreen::Models),
        pill("COST", active_screen == ActiveScreen::Cost),
    ];
    if account_screens {
        spans.push(pill("APISTAT", active_screen == ActiveScreen::ApiStat));
    }
    spans.push(pill("ACTIVITY", active_screen == ActiveScreen::Activity));
    if account_screens {
        spans.push(pill("LIMITS", active_screen == ActiveScreen::LimitResets));
    }
    spans.push(pill("HISTORY", active_screen == ActiveScreen::Read));
    (
        Line::from(spans),
        right_aligned_targets(title_area, &segments),
    )
}

fn quit_title(
    area: Rect,
    active: bool,
    skip_confirmation: bool,
) -> (Line<'static>, Vec<UiHitTarget>) {
    let title_area = Rect::new(
        area.x.saturating_add(1),
        area.y.saturating_add(area.height.saturating_sub(1)),
        area.width.saturating_sub(2),
        1,
    );
    let checkbox = if skip_confirmation { " [x] " } else { " [ ] " };
    let segments = [
        (
            checkbox,
            Some(UiClickAction::PromptQuitConfirmationPreference),
        ),
        (" QUIT ", Some(UiClickAction::PromptQuit)),
        (" ", None),
    ];
    let line = Line::from(vec![
        checkbox_span(skip_confirmation, None),
        pill("QUIT", active),
        Span::raw(" "),
    ]);
    (line, right_aligned_targets(title_area, &segments))
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    render_harness_header(frame, area, state, "USAGE_SNAPSHOT :: ");
}

/// The clickable page pills (1 and 2) and the COMBINED / left / right harness
/// pills of the page from column `x` of row `y`; pills that would pass
/// `right` get no click target.
fn render_harness_pills(
    frame: &mut Frame<'_>,
    state: &mut AppState,
    x: u16,
    y: u16,
    right: u16,
) -> u16 {
    let pills = harness_pill_specs(state);
    let mut spans = Vec::with_capacity(pills.len());
    let mut next_x = x;
    for (label, active, action) in pills {
        let Some(action) = action else {
            // A gap between the page pills and the harness pills.
            spans.push(Span::raw("  "));
            next_x = next_x.saturating_add(2);
            continue;
        };
        let pill_span = pill(&label, active);
        let width =
            u16::try_from(UnicodeWidthStr::width(pill_span.content.as_ref())).unwrap_or(u16::MAX);
        if next_x.saturating_add(width) <= right {
            state.ui_hit_targets.push(UiHitTarget {
                area: Rect::new(next_x, y, width, 1),
                action,
            });
        }
        next_x = next_x.saturating_add(width);
        spans.push(pill_span);
    }
    let area = Rect::new(x, y, right.saturating_sub(x), 1);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    next_x
}

/// The pills of the harness header: the pages, a gap, then COMBINED and one
/// per harness of the page. The gap has no click action.
fn harness_pill_specs(state: &AppState) -> Vec<(String, bool, Option<UiClickAction>)> {
    let mut pills: Vec<(String, bool, Option<UiClickAction>)> = Vec::new();
    for page in [HarnessPage::All, HarnessPage::First, HarnessPage::Second] {
        pills.push((
            page.label().to_string(),
            state.harness_page == page,
            Some(UiClickAction::SetHarnessPage(page)),
        ));
    }
    pills.push((String::new(), false, None));
    pills.push((
        "COMBINED".to_string(),
        state.harness_view == HarnessView::Combined,
        Some(UiClickAction::SetHarnessView(HarnessView::Combined)),
    ));
    for harness in state.harness_page.slice() {
        let view = HarnessView::single(*harness);
        pills.push((
            harness_pill_label(*harness).to_string(),
            state.harness_view == view,
            Some(UiClickAction::SetHarnessView(view)),
        ));
    }
    pills
}

/// Columns the harness pills take.
fn harness_pills_width(state: &AppState) -> u16 {
    let width: usize = harness_pill_specs(state)
        .iter()
        .map(|(label, _, action)| match action {
            Some(_) => UnicodeWidthStr::width(label.as_str()) + 2,
            None => 2,
        })
        .sum();
    u16::try_from(width).unwrap_or(u16::MAX)
}

fn harness_pill_label(harness: Harness) -> &'static str {
    match harness {
        Harness::Codex => "CODEX",
        Harness::Claude => "CLAUDE",
        Harness::Antigravity => "ANTIGRAVITY",
        Harness::Grok => "GROK",
    }
}

const MACHINE_THIS_LABEL: &str = "THIS PC";
/// Longest machine name on a pill, in characters.
const MACHINE_PILL_NAME_CHARS: usize = 14;
/// Most columns HISTORY keeps free for the machine pills next to its title.
const MACHINE_PILLS_MAX_RESERVED: u16 = 60;

fn machine_all_label(machines: usize) -> String {
    format!("ALL PCS ({machines})")
}

/// The machine pills: ALL PCS, THIS PC, and each other machine by name.
fn machine_pill_labels(sync: &crate::app::SyncState) -> Vec<(String, MachineScope)> {
    let mut labels = vec![
        (machine_all_label(sync.peers.len() + 1), MachineScope::All),
        (MACHINE_THIS_LABEL.to_string(), MachineScope::ThisPc),
    ];
    for peer in sync.peers_by_name() {
        labels.push((
            truncate_middle(&peer.machine.name, MACHINE_PILL_NAME_CHARS),
            MachineScope::Peer(peer.machine.key()),
        ));
    }
    labels
}

/// Columns the machine pills take after the harness pills.
fn machine_pills_width(sync: &crate::app::SyncState) -> u16 {
    let width = 2 + machine_pill_labels(sync)
        .iter()
        .map(|(label, _)| UnicodeWidthStr::width(label.as_str()) + 2)
        .sum::<usize>();
    u16::try_from(width).unwrap_or(u16::MAX)
}

/// In distributed mode, with other machines in the sync folder: the ALL PCS /
/// THIS PC pills and one for each other machine, which choose whose usage the
/// screens show.
fn render_machine_pills(frame: &mut Frame<'_>, state: &mut AppState, x: u16, y: u16, right: u16) {
    let Some(sync) = state.sync.as_ref().filter(|sync| !sync.peers.is_empty()) else {
        return;
    };
    let pills = machine_pill_labels(sync);
    let mut spans = vec![Span::raw("  ")];
    let mut next_x = x.saturating_add(2);
    let mut targets = Vec::new();
    for (label, scope) in pills {
        let span = pill(&label, state.machine_scope == scope);
        let width =
            u16::try_from(UnicodeWidthStr::width(span.content.as_ref())).unwrap_or(u16::MAX);
        if next_x.saturating_add(width) <= right {
            targets.push(UiHitTarget {
                area: Rect::new(next_x, y, width, 1),
                action: UiClickAction::SetMachineScope(scope),
            });
        } else {
            break;
        }
        next_x = next_x.saturating_add(width);
        spans.push(span);
    }
    state.ui_hit_targets.extend(targets);
    let area = Rect::new(x, y, right.saturating_sub(x), 1);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Screen title, the COMBINED / CODEX / CLAUDE pills, and the scan status.
fn render_harness_header(frame: &mut Frame<'_>, area: Rect, state: &mut AppState, title: &str) {
    let line_area = header_line_area(area);
    let row = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(40)])
        .split(line_area);

    frame.render_widget(
        Paragraph::new(Span::styled(
            title.to_string(),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        row[0],
    );
    let title_end = row[0]
        .x
        .saturating_add(u16::try_from(UnicodeWidthStr::width(title)).unwrap_or(u16::MAX));
    let left_right = row[0].x.saturating_add(row[0].width);
    let pills_end = render_harness_pills(frame, state, title_end, row[0].y, left_right);
    render_machine_pills(frame, state, pills_end, row[0].y, left_right);

    let updated = match usage_view_harness(state.harness_view) {
        Some(harness) => usage_scan_status_label(state, harness),
        None => combined_scan_status_label(state),
    }
    .unwrap_or_else(|| "Updated --".to_string());

    let right = Paragraph::new(updated).alignment(Alignment::Right);
    frame.render_widget(right, row[1]);
}

fn header_line_area(area: Rect) -> Rect {
    inset_header_area(Rect {
        x: area.x,
        y: area.y.saturating_add(area.height.min(2).saturating_sub(1)),
        width: area.width,
        height: area.height.min(1),
    })
}

fn inset_header_area(area: Rect) -> Rect {
    Rect {
        x: area.x.saturating_add(u16::from(area.width > 0)),
        width: area.width.saturating_sub(2),
        ..area
    }
}

/// Header status of the combined view: the latest refresh, and indexing
/// progress over both harnesses.
fn combined_scan_status_label(state: &AppState) -> Option<String> {
    let updated_at = state
        .harness_page
        .slice()
        .iter()
        .filter_map(|harness| state.usage_updated_at(*harness))
        .max()?;
    let updated = format_updated_label(updated_at);
    let mut indexed = 0_usize;
    let mut total = 0_usize;
    let mut pending = 0_usize;
    for snapshot in state
        .harness_page
        .slice()
        .iter()
        .filter_map(|harness| state.local_usage_snapshot(*harness))
    {
        indexed = indexed.saturating_add(snapshot.scan_indexed_files);
        total = total.saturating_add(snapshot.scan_total_files);
        pending = pending.saturating_add(snapshot.scan_pending_files);
    }
    let status = if pending == 0 { "COMPLETE" } else { "PARTIAL" };
    Some(format!("{updated} | {status} {indexed}/{total}"))
}

fn usage_scan_status_label(state: &AppState, harness: Harness) -> Option<String> {
    let updated = state
        .usage_updated_label(harness)
        .or_else(|| match harness {
            Harness::Codex => state.limits_updated_label(),
            Harness::Claude => state.claude_limits_updated_label(),
            Harness::Antigravity | Harness::Grok => None,
        })?;
    let snapshot = state.local_usage_snapshot(harness);
    let Some(snapshot) = snapshot.as_deref() else {
        return Some(updated);
    };
    let status = if snapshot.scan_pending_files == 0 {
        "COMPLETE"
    } else {
        "PARTIAL"
    };
    Some(format!(
        "{updated} | {status} {}/{}",
        snapshot.scan_indexed_files, snapshot.scan_total_files
    ))
}

fn render_limit_resets_header(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let line_area = header_line_area(area);
    let row = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(18)])
        .split(line_area);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "LIMIT_RESETS",
            Style::default().add_modifier(Modifier::BOLD),
        ))),
        row[0],
    );

    let updated = state
        .limits_updated_label()
        .unwrap_or_else(|| "Updated --".to_string());
    let right = Paragraph::new(updated).alignment(Alignment::Right);
    frame.render_widget(right, row[1]);
}

fn render_api_stat_header(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let line_area = header_line_area(area);
    let row = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(40)])
        .split(line_area);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "APISTAT :: SERVER",
            Style::default().add_modifier(Modifier::BOLD),
        ))),
        row[0],
    );

    let updated = state
        .account_usage_updated_label()
        .unwrap_or_else(|| "Updated --".to_string());
    frame.render_widget(Paragraph::new(updated).alignment(Alignment::Right), row[1]);
}

fn render_api_stats(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let unavailable_message = if !state.account_usage_enabled {
        state
            .account_usage_error
            .as_deref()
            .or(state.account_usage_notice.as_deref())
    } else if state.account_usage.is_none() {
        state.account_usage_error.as_deref()
    } else {
        None
    };
    if let Some(message) = unavailable_message {
        render_api_stat_message(frame, area, message);
        return;
    }

    let Some(account_usage) = state.account_usage.clone() else {
        render_api_stat_message(frame, area, "Loading account statistics...");
        return;
    };

    let reset_summary = reset_summary_text(state);
    let cards_height = api_stat_cards_height(state, &account_usage, area.width);
    let controls_height = api_stat_controls_height(reset_summary.as_deref(), area.width);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(controls_height),
            Constraint::Length(cards_height),
            Constraint::Min(0),
        ])
        .split(area);

    render_api_stat_controls(frame, chunks[0], state, reset_summary.as_deref());
    let weekly_hover = render_api_stat_cards(frame, chunks[1], state, &account_usage);
    render_api_stat_chart(frame, chunks[2], &account_usage, state);
    if let Some(hover) = weekly_hover {
        render_weekly_pace_tooltip(frame, area, hover.mouse, &hover.text);
    }
}

/// As tall as the controls of USAGE, which has its color swatches at the right
/// of the reset summary: the two screens keep their cards at the same level.
fn api_stat_controls_height(summary: Option<&str>, width: u16) -> u16 {
    let row_width = width.saturating_sub(2);
    1_u16.saturating_add(
        reset_summary_height(
            summary,
            row_width.saturating_sub(theme_swatches_reserve(row_width)),
            None,
        )
        .max(CONTROLS_SECOND_ROW_HEIGHT),
    )
}

fn render_api_stat_controls(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    reset_summary: Option<&str>,
) {
    let row_width = area.width.saturating_sub(2);
    let reserve = theme_swatches_reserve(row_width);
    let reset_height = reset_summary_height(reset_summary, row_width.saturating_sub(reserve), None)
        .max(CONTROLS_SECOND_ROW_HEIGHT);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(reset_height)])
        .split(area);

    let bars = pill("BARS", state.api_stat_graph == ApiStatGraph::Bars);
    let heat = pill("HEAT", state.api_stat_graph == ApiStatGraph::Heat);
    let day = pill("DAY", state.api_stat_grouping == ApiStatGrouping::Day);
    let week = pill("WEEK", state.api_stat_grouping == ApiStatGrouping::Week);
    let month = pill("MONTH", state.api_stat_grouping == ApiStatGrouping::Month);
    let vert = pill(
        "VERT",
        state.api_stat_orientation == ChartOrientation::Vertical,
    );
    let horz = pill(
        "HORZ",
        state.api_stat_orientation == ChartOrientation::Horizontal,
    );
    let classic = pill("CLASS", state.display_style == DisplayStyle::Classic);
    let system_compact = pill("SCOMP", state.display_style == DisplayStyle::SystemCompact);
    let system_full = pill("SFULL", state.display_style == DisplayStyle::SystemFull);

    let mut segments = vec![
        (" VIEW ", None),
        (
            " BARS ",
            Some(UiClickAction::SetApiStatGraph(ApiStatGraph::Bars)),
        ),
        (
            " HEAT ",
            Some(UiClickAction::SetApiStatGraph(ApiStatGraph::Heat)),
        ),
        (" GRAPH ", None),
        (
            " DAY ",
            Some(UiClickAction::SetApiStatGrouping(ApiStatGrouping::Day)),
        ),
        (
            " WEEK ",
            Some(UiClickAction::SetApiStatGrouping(ApiStatGrouping::Week)),
        ),
        (
            " MONTH ",
            Some(UiClickAction::SetApiStatGrouping(ApiStatGrouping::Month)),
        ),
    ];
    let accent_color = state.accent_text_color();
    let mut spans = vec![control_group_label("VIEW", accent_color), bars, heat];
    spans.push(control_group_label("GRAPH", accent_color));
    spans.extend([day, week, month]);
    if state.api_stat_graph == ApiStatGraph::Bars {
        segments.extend([
            (" BARS ", None),
            (
                " VERT ",
                Some(UiClickAction::SetApiStatOrientation(
                    ChartOrientation::Vertical,
                )),
            ),
            (
                " HORZ ",
                Some(UiClickAction::SetApiStatOrientation(
                    ChartOrientation::Horizontal,
                )),
            ),
        ]);
        spans.push(control_group_label("BARS", accent_color));
        spans.extend([vert, horz]);
    }
    segments.extend([
        (" ZONE ", None),
        (" UTC ", None),
        (" STYLE ", None),
        (
            " CLASS ",
            Some(UiClickAction::SetDisplayStyle(DisplayStyle::Classic)),
        ),
        (
            " SCOMP ",
            Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemCompact)),
        ),
        (
            " SFULL ",
            Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemFull)),
        ),
    ]);
    spans.push(control_group_label("ZONE", accent_color));
    spans.push(pill("UTC", true));
    spans.push(control_group_label("STYLE", accent_color));
    spans.extend([classic, system_compact, system_full]);

    let header_row = inset_header_area(chunks[0]);
    register_right_aligned_targets(state, header_row, &segments);
    frame.render_widget(
        Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
        header_row,
    );

    if let Some(text) = reset_summary {
        let second = inset_header_area(chunks[1]);
        let summary_area = Rect {
            width: second.width.saturating_sub(reserve),
            ..second
        };
        let _ = render_reset_summary(frame, summary_area, text, None);
    }
}

fn render_api_stat_message(frame: &mut Frame<'_>, area: Rect, message: &str) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 2,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(" APISTAT ", Style::default().fg(Color::Gray)));
    let text = Text::from(vec![
        Line::from(message.to_string()),
        Line::from(""),
        Line::from(Span::styled(
            "Requires ChatGPT-backed Codex authentication; API-key-only auth is not supported.",
            Style::default().fg(Color::Gray),
        )),
    ]);
    frame.render_widget(
        Paragraph::new(text).block(block).wrap(Wrap { trim: true }),
        area,
    );
}

fn api_stat_card_specs(
    state: &AppState,
    usage: &crate::providers::codex::rpc::AccountUsage,
    card_width: u16,
) -> Vec<(&'static str, CardSpec)> {
    let formatter = state.formatter();
    let (limits_value, limits_captions) =
        limits_card_content(state, uses_compact_limit_lines(card_width));
    let summary = &usage.summary;

    vec![
        ("LIMITS", CardSpec::limits(limits_value, limits_captions)),
        (
            "LIFETIME",
            CardSpec::new(
                format_optional_account_tokens(summary.lifetime_tokens, formatter),
                vec!["tokens".to_string(), "account-wide / UTC".to_string()],
            ),
        ),
        (
            "PEAK_DAY",
            CardSpec::new(
                format_optional_account_tokens(summary.peak_daily_tokens, formatter),
                vec!["tokens".to_string(), "highest UTC day".to_string()],
            ),
        ),
        (
            "STREAK",
            CardSpec::new(
                format_optional_days(summary.current_streak_days, formatter),
                vec!["current".to_string(), "UTC days".to_string()],
            ),
        ),
        (
            "BEST_STREAK",
            CardSpec::new(
                format_optional_days(summary.longest_streak_days, formatter),
                vec!["longest".to_string(), "UTC days".to_string()],
            ),
        ),
        (
            "LONGEST_TURN",
            CardSpec::new(
                summary
                    .longest_running_turn_sec
                    .map(format_account_duration)
                    .unwrap_or_else(|| "--".to_string()),
                vec!["elapsed".to_string(), "server-recorded".to_string()],
            ),
        ),
    ]
}

fn api_stat_cards_height(
    state: &AppState,
    usage: &crate::providers::codex::rpc::AccountUsage,
    width: u16,
) -> u16 {
    let layout = usage_card_layout(width);
    let specs = api_stat_card_specs(state, usage, layout.min_card_width.max(1));
    specs
        .chunks(layout.columns)
        .map(|row| api_stat_card_row_height(row, layout.min_card_width.max(1)))
        .sum()
}

fn render_api_stat_cards(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    usage: &crate::providers::codex::rpc::AccountUsage,
) -> Option<WeeklyPaceHover> {
    let layout = usage_card_layout(area.width);
    let card_width = layout.min_card_width.max(1);
    let compact_limits = uses_compact_limit_lines(card_width);
    let specs = api_stat_card_specs(state, usage, card_width);
    let row_heights = specs
        .chunks(layout.columns)
        .map(|row| api_stat_card_row_height(row, card_width))
        .collect::<Vec<_>>();

    if layout.columns == 6 {
        render_api_stat_card_row(frame, area, &specs, state, compact_limits)
    } else {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(row_heights[0]),
                Constraint::Length(row_heights[1]),
            ])
            .split(area);
        let top = render_api_stat_card_row(frame, rows[0], &specs[..3], state, compact_limits);
        let bottom = render_api_stat_card_row(frame, rows[1], &specs[3..], state, compact_limits);
        top.or(bottom)
    }
}

fn api_stat_card_row_height(cards: &[(&'static str, CardSpec)], card_width: u16) -> u16 {
    cards
        .iter()
        .map(|(_, spec)| spec.required_height(card_width))
        .max()
        .unwrap_or(0)
}

fn render_api_stat_card_row(
    frame: &mut Frame<'_>,
    area: Rect,
    cards: &[(&'static str, CardSpec)],
    state: &AppState,
    compact_limits: bool,
) -> Option<WeeklyPaceHover> {
    if cards.is_empty() {
        return None;
    }
    let constraints = match cards.len() {
        6 => vec![
            Constraint::Percentage(17),
            Constraint::Percentage(17),
            Constraint::Percentage(17),
            Constraint::Percentage(17),
            Constraint::Percentage(16),
            Constraint::Percentage(16),
        ],
        3 => vec![
            Constraint::Percentage(34),
            Constraint::Percentage(33),
            Constraint::Percentage(33),
        ],
        count => vec![Constraint::Ratio(1, count as u32); count],
    };
    let areas = Layout::default()
        .direction(Direction::Horizontal)
        .constraints(constraints)
        .split(area);

    let mut hover = None;
    for (index, (title, spec)) in cards.iter().enumerate() {
        if *title == "LIMITS" {
            if let Some(next) = render_limits_card(
                frame,
                areas[index],
                state,
                &codex_limits_card_input(state),
                "LIMITS",
                compact_limits,
            ) {
                hover = Some(next);
            }
            continue;
        }
        let Some((value, captions)) = spec.lines.split_first() else {
            continue;
        };
        let captions = captions
            .iter()
            .map(|caption| Some(caption.as_str()))
            .collect::<Vec<_>>();
        frame.render_widget(card_with_captions(title, value, &captions), areas[index]);
    }
    hover
}

fn format_optional_account_tokens(value: Option<u64>, formatter: DisplayFormatter<'_>) -> String {
    let Some(value) = value else {
        return "--".to_string();
    };
    match formatter.style() {
        DisplayStyle::SystemCompact => format_compact_kmb(value, 16, formatter),
        DisplayStyle::Classic | DisplayStyle::SystemFull => formatter.format_u64(value),
    }
}

fn format_optional_days(value: Option<u64>, formatter: DisplayFormatter<'_>) -> String {
    value
        .map(|value| format!("{} days", formatter.format_u64(value)))
        .unwrap_or_else(|| "--".to_string())
}

fn format_account_duration(mut seconds: u64) -> String {
    let days = seconds / 86_400;
    seconds %= 86_400;
    let hours = seconds / 3_600;
    seconds %= 3_600;
    let minutes = seconds / 60;
    seconds %= 60;

    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ApiStatPoint {
    start: NaiveDate,
    end: NaiveDate,
    tokens: u64,
    active_days: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChartScrollbarOwner {
    Usage,
    ApiStat,
    Activity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChartScrollbarAxis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChartScrollbarViewport {
    total: usize,
    visible: usize,
    offset_from_newest: usize,
}

fn reserve_chart_scrollbar(
    area: Rect,
    axis: ChartScrollbarAxis,
    show: bool,
) -> (Rect, Option<Rect>) {
    if !show {
        return (area, None);
    }
    match axis {
        ChartScrollbarAxis::Vertical if area.width > 2 && area.height >= 3 => (
            Rect::new(area.x, area.y, area.width - 2, area.height),
            Some(Rect::new(
                area.x.saturating_add(area.width - 1),
                area.y,
                1,
                area.height,
            )),
        ),
        ChartScrollbarAxis::Horizontal if area.height > 2 && area.width >= 3 => (
            Rect::new(area.x, area.y, area.width, area.height - 2),
            Some(Rect::new(
                area.x,
                area.y.saturating_add(area.height - 1),
                area.width,
                1,
            )),
        ),
        _ => (area, None),
    }
}

fn render_chart_scrollbar(
    frame: &mut Frame<'_>,
    area: Rect,
    axis: ChartScrollbarAxis,
    viewport: ChartScrollbarViewport,
    owner: ChartScrollbarOwner,
    state: &mut AppState,
) {
    let ChartScrollbarViewport {
        total,
        visible,
        offset_from_newest,
    } = viewport;
    if total <= visible || visible == 0 {
        return;
    }
    let length = match axis {
        ChartScrollbarAxis::Horizontal => area.width,
        ChartScrollbarAxis::Vertical => area.height,
    };
    if length < 3 {
        return;
    }

    let max_offset = total.saturating_sub(visible);
    let track_length = usize::from(length.saturating_sub(2));
    let thumb_length = track_length
        .saturating_mul(visible)
        .saturating_add(total.saturating_sub(1))
        .checked_div(total.max(1))
        .unwrap_or(1)
        .clamp(1, track_length);
    let thumb_travel = track_length.saturating_sub(thumb_length);
    let window_start = max_offset.saturating_sub(offset_from_newest.min(max_offset));
    let thumb_start = window_start
        .saturating_mul(thumb_travel)
        .checked_div(max_offset)
        .unwrap_or(0);

    let (older_char, newer_char) = match axis {
        ChartScrollbarAxis::Horizontal => ('<', '>'),
        ChartScrollbarAxis::Vertical => ('^', 'v'),
    };
    let point_at = |position: u16| match axis {
        ChartScrollbarAxis::Horizontal => (area.x.saturating_add(position), area.y),
        ChartScrollbarAxis::Vertical => (area.x, area.y.saturating_add(position)),
    };
    let rect_at = |position: u16| {
        let (x, y) = point_at(position);
        Rect::new(x, y, 1, 1)
    };
    let (older_action, newer_action) = match owner {
        ChartScrollbarOwner::Usage => (
            UiClickAction::ScrollUsageOlder,
            UiClickAction::ScrollUsageNewer,
        ),
        ChartScrollbarOwner::ApiStat => (
            UiClickAction::ScrollApiStatOlder,
            UiClickAction::ScrollApiStatNewer,
        ),
        ChartScrollbarOwner::Activity => (
            UiClickAction::ScrollActivityOlder,
            UiClickAction::ScrollActivityNewer,
        ),
    };
    state.ui_hit_targets.push(UiHitTarget {
        area: rect_at(0),
        action: older_action,
    });
    state.ui_hit_targets.push(UiHitTarget {
        area: rect_at(length - 1),
        action: newer_action,
    });

    let buf = frame.buffer_mut();
    for (position, ch, style) in [
        (
            0,
            older_char,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        (
            length - 1,
            newer_char,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ] {
        let (x, y) = point_at(position);
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.set_char(ch).set_style(style);
        }
    }

    for index in 0..track_length {
        let position = index as u16 + 1;
        let in_thumb = index >= thumb_start && index < thumb_start.saturating_add(thumb_length);
        let (x, y) = point_at(position);
        if let Some(cell) = buf.cell_mut((x, y)) {
            let (ch, style) = chart_scrollbar_cell(in_thumb);
            cell.set_char(ch).set_style(style);
        }
        let logical_start = if track_length <= 1 {
            0
        } else {
            index.saturating_mul(max_offset) / track_length.saturating_sub(1)
        };
        let offset = max_offset.saturating_sub(logical_start);
        let action = match owner {
            ChartScrollbarOwner::Usage => UiClickAction::SetUsageScrollOffset(offset),
            ChartScrollbarOwner::ApiStat => UiClickAction::SetApiStatScrollOffset(offset),
            ChartScrollbarOwner::Activity => UiClickAction::SetActivityScrollOffset(offset),
        };
        state.ui_hit_targets.push(UiHitTarget {
            area: rect_at(position),
            action,
        });
    }
}

fn chart_scrollbar_cell(in_thumb: bool) -> (char, Style) {
    if !in_thumb {
        return ('.', Style::default().fg(Color::DarkGray));
    }
    (' ', Style::default().bg(Color::White))
}

fn viewport_bounds(
    total: usize,
    visible_capacity: usize,
    offset_from_newest: usize,
) -> (usize, usize) {
    let visible = total.min(visible_capacity.max(1));
    let max_offset = total.saturating_sub(visible);
    let offset = offset_from_newest.min(max_offset);
    let start = max_offset.saturating_sub(offset);
    (start, start.saturating_add(visible).min(total))
}

fn viewport_label(
    total: usize,
    start: usize,
    end: usize,
    formatter: DisplayFormatter<'_>,
) -> String {
    if total == 0 || (start == 0 && end == total) {
        return formatter.format_usize(total);
    }
    let older = if start > 0 { "<" } else { " " };
    let newer = if end < total { ">" } else { " " };
    format!(
        "{older} {}-{} / {} {newer}",
        formatter.format_usize(start.saturating_add(1)),
        formatter.format_usize(end),
        formatter.format_usize(total)
    )
}

fn horizontal_bar_height(total: usize, height: u16) -> u16 {
    if total == 0 {
        return 1;
    }
    if total <= usize::from(height / 3) {
        3
    } else if total <= usize::from(height / 2) {
        2
    } else {
        1
    }
}

fn usage_horizontal_bar_height(total: usize, height: u16) -> u16 {
    if total == 0 {
        return 1;
    }
    let max_per_bar = height / (total as u16).max(1);
    if max_per_bar >= 5 {
        5
    } else if max_per_bar >= 4 {
        4
    } else if max_per_bar >= 3 {
        3
    } else {
        1
    }
}

fn update_api_stat_viewport(
    state: &mut AppState,
    area: Rect,
    total: usize,
    visible_capacity: usize,
) -> (usize, usize) {
    let (start, end) = viewport_bounds(total, visible_capacity, state.api_stat_period_offset);
    state.api_stat_period_offset = total.saturating_sub(end);
    state.api_stat_total_periods = total;
    state.api_stat_visible_periods = end.saturating_sub(start);
    state.api_stat_scroll_area = Some(area);
    (start, end)
}

fn update_usage_viewport(
    state: &mut AppState,
    area: Rect,
    total: usize,
    visible_capacity: usize,
) -> (usize, usize) {
    let (start, end) = viewport_bounds(total, visible_capacity, state.usage_period_offset);
    state.usage_period_offset = total.saturating_sub(end);
    state.usage_total_periods = total;
    state.usage_visible_periods = end.saturating_sub(start);
    state.usage_scroll_area = Some(area);
    (start, end)
}

fn render_api_stat_chart(
    frame: &mut Frame<'_>,
    area: Rect,
    usage: &crate::providers::codex::rpc::AccountUsage,
    state: &mut AppState,
) {
    match state.api_stat_graph {
        ApiStatGraph::Heat => render_api_stat_heatmap(frame, area, usage, state),
        ApiStatGraph::Bars
            if state.api_stat_grouping == ApiStatGrouping::Day
                && state.api_stat_orientation == ChartOrientation::Vertical =>
        {
            render_api_daily_chart(frame, area, usage, state)
        }
        ApiStatGraph::Bars => {
            let points = aggregate_api_stat_points(
                usage.daily_usage_buckets.as_deref().unwrap_or(&[]),
                state.api_stat_grouping,
                crate::usage::system_first_weekday(),
            );
            render_api_grouped_bars(frame, area, &points, state);
        }
    }
}

fn aggregate_api_stat_points(
    buckets: &[crate::providers::codex::rpc::DailyUsageBucket],
    grouping: ApiStatGrouping,
    first_weekday: Weekday,
) -> Vec<ApiStatPoint> {
    let mut grouped = BTreeMap::<NaiveDate, (u64, usize)>::new();
    for bucket in buckets {
        let Ok(date) = NaiveDate::parse_from_str(&bucket.start_date, "%Y-%m-%d") else {
            continue;
        };
        let start = api_stat_period_start(date, grouping, first_weekday);
        let entry = grouped.entry(start).or_default();
        entry.0 = entry.0.saturating_add(bucket.tokens);
        entry.1 = entry.1.saturating_add(1);
    }
    grouped
        .into_iter()
        .map(|(start, (tokens, active_days))| ApiStatPoint {
            start,
            end: api_stat_period_end(start, grouping),
            tokens,
            active_days,
        })
        .collect()
}

fn api_stat_period_start(
    date: NaiveDate,
    grouping: ApiStatGrouping,
    _first_weekday: Weekday,
) -> NaiveDate {
    match grouping {
        ApiStatGrouping::Day => date,
        ApiStatGrouping::Week => {
            date - ChronoDuration::days(date.weekday().num_days_from_monday() as i64)
        }
        ApiStatGrouping::Month => {
            NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap_or(date)
        }
    }
}

fn api_stat_period_end(start: NaiveDate, grouping: ApiStatGrouping) -> NaiveDate {
    match grouping {
        ApiStatGrouping::Day => start,
        ApiStatGrouping::Week => start + ChronoDuration::days(6),
        ApiStatGrouping::Month => {
            let (year, month) = if start.month() == 12 {
                (start.year().saturating_add(1), 1)
            } else {
                (start.year(), start.month() + 1)
            };
            NaiveDate::from_ymd_opt(year, month, 1)
                .map(|next| next - ChronoDuration::days(1))
                .unwrap_or(start)
        }
    }
}

fn api_stat_grouping_label(grouping: ApiStatGrouping) -> &'static str {
    match grouping {
        ApiStatGrouping::Day => "DAY",
        ApiStatGrouping::Week => "WEEK",
        ApiStatGrouping::Month => "MONTH",
    }
}

fn format_api_stat_point_label(
    point: &ApiStatPoint,
    grouping: ApiStatGrouping,
    formatter: DisplayFormatter<'_>,
) -> String {
    match grouping {
        ApiStatGrouping::Day => formatter.format_short_date(point.start),
        ApiStatGrouping::Week => {
            let range = if point.start.month() == point.end.month() {
                format!(
                    "{} {}-{}",
                    formatter.abbreviated_month(point.start.month()),
                    point.start.day(),
                    point.end.day()
                )
            } else {
                format!(
                    "{} {}-{} {}",
                    formatter.abbreviated_month(point.start.month()),
                    point.start.day(),
                    formatter.abbreviated_month(point.end.month()),
                    point.end.day()
                )
            };
            format!("W{:02} ({range})", point.start.iso_week().week())
        }
        ApiStatGrouping::Month => format!(
            "{} {}",
            formatter.abbreviated_month(point.start.month()),
            point.start.year()
        ),
    }
}

fn format_api_stat_point_tooltip(
    point: &ApiStatPoint,
    grouping: ApiStatGrouping,
    formatter: DisplayFormatter<'_>,
) -> String {
    let period = if grouping == ApiStatGrouping::Day {
        formatter.format_full_date(point.start)
    } else {
        format!(
            "{} - {}",
            formatter.format_full_date(point.start),
            formatter.format_full_date(point.end)
        )
    };
    format!(
        "{period} | {} tokens | {} active days",
        formatter.format_u64(point.tokens),
        formatter.format_usize(point.active_days)
    )
}

fn render_api_grouped_bars(
    frame: &mut Frame<'_>,
    area: Rect,
    points: &[ApiStatPoint],
    state: &mut AppState,
) {
    let grouping = state.api_stat_grouping;
    let inner = inset_with_border_and_padding(
        area,
        Padding {
            left: 1,
            right: 1,
            top: 1,
            bottom: 0,
        },
    );
    let visible_capacity = match state.api_stat_orientation {
        ChartOrientation::Vertical => vertical_bar_capacity(inner.width),
        ChartOrientation::Horizontal => {
            let bar_height = horizontal_bar_height(points.len(), inner.height);
            usize::from((inner.height / bar_height).max(1))
        }
    };
    let scrollbar_axis = match state.api_stat_orientation {
        ChartOrientation::Vertical => ChartScrollbarAxis::Horizontal,
        ChartOrientation::Horizontal => ChartScrollbarAxis::Vertical,
    };
    let (chart_inner, scrollbar_area) =
        reserve_chart_scrollbar(inner, scrollbar_axis, points.len() > visible_capacity);
    let (start, end) = update_api_stat_viewport(state, area, points.len(), visible_capacity);
    let visible = &points[start..end];
    let formatter = state.formatter();
    let title = format!(" TOKEN_ACTIVITY_BY_{} ", api_stat_grouping_label(grouping));
    let count = format!(
        " {} PERIODS ",
        viewport_label(points.len(), start, end, formatter)
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 1,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(title, Style::default().fg(Color::Gray)))
        .title_top(
            Line::from(Span::styled(count, Style::default().fg(Color::Gray))).right_aligned(),
        );
    frame.render_widget(block, area);
    if points.is_empty() {
        frame.render_widget(
            Paragraph::new("The account service returned no daily usage buckets.")
                .style(Style::default().fg(Color::Gray)),
            inner,
        );
        return;
    }

    match state.api_stat_orientation {
        ChartOrientation::Vertical => {
            render_api_grouped_vertical_bars(frame, chart_inner, visible, grouping, state)
        }
        ChartOrientation::Horizontal => {
            render_api_grouped_horizontal_bars(frame, chart_inner, visible, grouping, state)
        }
    }
    if let Some(scrollbar_area) = scrollbar_area {
        render_chart_scrollbar(
            frame,
            scrollbar_area,
            scrollbar_axis,
            ChartScrollbarViewport {
                total: points.len(),
                visible: end.saturating_sub(start),
                offset_from_newest: state.api_stat_period_offset,
            },
            ChartScrollbarOwner::ApiStat,
            state,
        );
    }
}

fn render_api_grouped_vertical_bars(
    frame: &mut Frame<'_>,
    area: Rect,
    points: &[ApiStatPoint],
    grouping: ApiStatGrouping,
    state: &mut AppState,
) {
    if area.width < 3 || area.height < 3 {
        return;
    }
    let (accent_color, accent_bright_color) = state.accent_colors();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(2), Constraint::Length(1)])
        .split(area);
    let bars_area = chunks[0];
    let labels_area = chunks[1];
    let values = points.iter().map(|point| point.tokens).collect::<Vec<_>>();
    let (bar_width, bar_gap) = compute_bar_layout(bars_area, points.len() as u16);
    let bar_width = bar_width.max(1);
    let max_value = values.iter().copied().max().unwrap_or(0).max(1);
    let hovered = hovered_vertical_bar_index(
        state.mouse_position,
        bars_area,
        bar_width,
        bar_gap,
        &values,
        max_value,
    );
    let tooltip = hovered.and_then(|index| {
        state.mouse_position.map(|mouse| {
            (
                mouse,
                format_api_stat_point_tooltip(&points[index], grouping, state.formatter()),
            )
        })
    });
    let right = bars_area.x.saturating_add(bars_area.width);
    let buf = frame.buffer_mut();
    let mut last_label_end = labels_area.x;
    for (index, point) in points.iter().enumerate() {
        let x = bars_area
            .x
            .saturating_add((index as u16).saturating_mul(bar_width.saturating_add(bar_gap)));
        if x >= right {
            break;
        }
        let width = bar_width.min(right.saturating_sub(x));
        let bar_fill = alternating_bar_fill(
            index,
            accent_color,
            accent_bright_color,
            state.bar_fill_mode,
        );
        let filled = ((bars_area.height as f64)
            * (point.tokens as f64 / max_value as f64).clamp(0.0, 1.0))
        .round() as u16;
        let bottom = bars_area
            .y
            .saturating_add(bars_area.height)
            .saturating_sub(1);
        let top = bottom.saturating_sub(filled.saturating_sub(1));
        for y in bars_area.y..bars_area.y.saturating_add(bars_area.height) {
            for cell_x in x..x.saturating_add(width) {
                if let Some(cell) = buf.cell_mut((cell_x, y)) {
                    cell.set_char(' ');
                    if filled > 0 && y >= top {
                        cell.set_char(bar_fill.glyph).set_style(bar_fill.cell_style);
                    }
                }
            }
        }
        if width >= 4 && filled >= 2 {
            let value = format_compact_kmb(point.tokens, width, state.formatter());
            let value = truncate_middle(&value, width as usize);
            let value_x = x.saturating_add(width.saturating_sub(value.len() as u16) / 2);
            let value_y = bottom.saturating_sub(1);
            for (offset, ch) in value.chars().enumerate() {
                if let Some(cell) = buf.cell_mut((value_x + offset as u16, value_y)) {
                    cell.set_char(ch).set_style(bar_fill.value_style);
                }
            }
        }

        let label = format_api_stat_point_label(point, grouping, state.formatter());
        if x >= last_label_end {
            let label = truncate_middle(&label, right.saturating_sub(x) as usize);
            for (offset, ch) in label.chars().enumerate() {
                if let Some(cell) = buf.cell_mut((x + offset as u16, labels_area.y)) {
                    cell.set_char(ch)
                        .set_style(Style::default().fg(Color::Gray));
                }
            }
            last_label_end = x.saturating_add(label.len() as u16).saturating_add(1);
        }
    }
    if let Some((mouse, text)) = tooltip {
        render_chart_tooltip(frame, area, mouse, &text);
    }
}

fn render_api_grouped_horizontal_bars(
    frame: &mut Frame<'_>,
    area: Rect,
    points: &[ApiStatPoint],
    grouping: ApiStatGrouping,
    state: &mut AppState,
) {
    if area.width < 18 || area.height == 0 {
        return;
    }
    let (accent_color, accent_bright_color) = state.accent_colors();
    let row_height = horizontal_bar_height(points.len(), area.height);
    let max_value = points
        .iter()
        .map(|point| point.tokens)
        .max()
        .unwrap_or(1)
        .max(1);
    let desired_label_width = points
        .iter()
        .map(|point| {
            UnicodeWidthStr::width(
                format_api_stat_point_label(point, grouping, state.formatter()).as_str(),
            ) as u16
        })
        .max()
        .unwrap_or(5)
        .saturating_add(1);
    let label_width = desired_label_width
        .min(area.width.saturating_sub(14).max(6))
        .max(6);
    let value_width = 17_u16.min(area.width / 3).max(6);
    let bar_width = area
        .width
        .saturating_sub(label_width)
        .saturating_sub(value_width)
        .saturating_sub(1)
        .max(1);
    let mut hovered = None;
    let buf = frame.buffer_mut();
    for (index, point) in points.iter().enumerate() {
        let row_y = area
            .y
            .saturating_add((index as u16).saturating_mul(row_height));
        if row_y >= area.y.saturating_add(area.height) {
            break;
        }
        let mid_y = row_y.saturating_add(row_height / 2);
        let label = truncate_middle(
            &format_api_stat_point_label(point, grouping, state.formatter()),
            label_width.saturating_sub(1) as usize,
        );
        write_text(
            buf,
            area.x,
            mid_y,
            label_width.saturating_sub(1),
            &label,
            Style::default().fg(Color::Gray),
        );
        let bar_x = area.x.saturating_add(label_width);
        let filled = ((bar_width as f64) * (point.tokens as f64 / max_value as f64).clamp(0.0, 1.0))
            .round() as u16;
        let bar_fill = alternating_bar_fill(
            index,
            accent_color,
            accent_bright_color,
            state.bar_fill_mode,
        );
        for y in row_y..row_y.saturating_add(row_height).min(area.y + area.height) {
            for offset in 0..bar_width {
                if let Some(cell) = buf.cell_mut((bar_x + offset, y)) {
                    cell.set_char(' ');
                    if offset < filled {
                        cell.set_char(bar_fill.glyph).set_style(bar_fill.cell_style);
                    }
                }
            }
        }
        let value = format_optional_account_tokens(Some(point.tokens), state.formatter());
        let value = truncate_middle(&value, value_width.saturating_sub(1) as usize);
        let value_x = area
            .x
            .saturating_add(area.width)
            .saturating_sub(value.len() as u16);
        write_text(
            buf,
            value_x,
            mid_y,
            value.len() as u16,
            &value,
            Style::default().fg(Color::Gray),
        );

        if let Some((mouse_x, mouse_y)) = state.mouse_position {
            if mouse_y >= row_y
                && mouse_y < row_y.saturating_add(row_height)
                && mouse_x >= bar_x
                && mouse_x < bar_x.saturating_add(filled)
            {
                hovered = Some((
                    (mouse_x, mouse_y),
                    format_api_stat_point_tooltip(point, grouping, state.formatter()),
                ));
            }
        }
    }
    if let Some((mouse, text)) = hovered {
        render_chart_tooltip(frame, area, mouse, &text);
    }
}

fn render_api_stat_heatmap(
    frame: &mut Frame<'_>,
    area: Rect,
    usage: &crate::providers::codex::rpc::AccountUsage,
    state: &mut AppState,
) {
    let mut values = BTreeMap::<NaiveDate, u64>::new();
    for bucket in usage.daily_usage_buckets.as_deref().unwrap_or(&[]) {
        if let Ok(date) = NaiveDate::parse_from_str(&bucket.start_date, "%Y-%m-%d") {
            values
                .entry(date)
                .and_modify(|tokens| *tokens = tokens.saturating_add(bucket.tokens))
                .or_insert(bucket.tokens);
        }
    }
    let inner = inset_with_border_and_padding(
        area,
        Padding {
            left: 1,
            right: 1,
            top: 1,
            bottom: 0,
        },
    );
    let first_weekday = Weekday::Mon;
    let first_date = *values.keys().next().unwrap_or(&Utc::now().date_naive());
    let last_date = *values.keys().next_back().unwrap_or(&first_date);
    let calendar_start = api_stat_period_start(first_date, ApiStatGrouping::Week, first_weekday);
    let calendar_end = api_stat_period_end(
        api_stat_period_start(last_date, ApiStatGrouping::Week, first_weekday),
        ApiStatGrouping::Week,
    );
    let weeks_total = if values.is_empty() {
        0
    } else {
        ((calendar_end - calendar_start).num_days() / 7 + 1).max(1) as usize
    };
    let grid_width = inner.width.saturating_sub(ACTIVITY_WEEKDAY_LABEL_WIDTH);
    let cell_width = activity_day_cell_width(grid_width, weeks_total);
    let weeks_capacity = usize::from(grid_width / cell_width.max(1)).max(1);
    let (chart_inner, scrollbar_area) = reserve_chart_scrollbar(
        inner,
        ChartScrollbarAxis::Horizontal,
        weeks_total > weeks_capacity,
    );
    let (week_start, week_end) = update_api_stat_viewport(state, area, weeks_total, weeks_capacity);
    let formatter = state.formatter();
    let title = " DAILY_TOKEN_HEATMAP ";
    let count = if weeks_total == 0 {
        " 0 ACTIVE DAYS ".to_string()
    } else {
        format!(
            " {} ACTIVE DAYS | {} WEEKS ",
            formatter.format_usize(values.len()),
            viewport_label(weeks_total, week_start, week_end, formatter)
        )
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 1,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(title, Style::default().fg(Color::Gray)))
        .title_top(
            Line::from(Span::styled(count, Style::default().fg(Color::Gray))).right_aligned(),
        );
    frame.render_widget(block, area);
    let inner = chart_inner;
    if values.is_empty() {
        frame.render_widget(
            Paragraph::new("The account service returned no daily usage buckets.")
                .style(Style::default().fg(Color::Gray)),
            inner,
        );
        return;
    }
    if inner.width <= ACTIVITY_WEEKDAY_LABEL_WIDTH || inner.height < 8 {
        render_activity_message(frame, inner, "Heatmap needs more space.");
        return;
    }

    let weeks_visible = week_end.saturating_sub(week_start);
    if weeks_visible == 0 {
        return;
    }
    let visible_start = calendar_start + ChronoDuration::weeks(week_start as i64);
    let grid_x = inner.x.saturating_add(ACTIVITY_WEEKDAY_LABEL_WIDTH);
    let max_value = values.values().copied().max().unwrap_or(0);
    let accent_color = state.accent_colors().0;
    let buf = frame.buffer_mut();

    let mut next_free_x = grid_x;
    for week in 0..weeks_visible {
        let week_start = visible_start + ChronoDuration::weeks(week as i64);
        let label_date = if week == 0 {
            Some(week_start)
        } else {
            (0..7)
                .map(|day| week_start + ChronoDuration::days(day))
                .find(|date| date.day() == 1)
        };
        let label = label_date.map(|date| formatter.abbreviated_month(date.month()));
        if let Some(label) = label {
            let x = grid_x.saturating_add((week as u16).saturating_mul(cell_width));
            if x >= next_free_x {
                write_text(
                    buf,
                    x,
                    inner.y,
                    UnicodeWidthStr::width(label.as_str()) as u16,
                    &label,
                    Style::default().fg(Color::Gray),
                );
                next_free_x = x
                    .saturating_add(UnicodeWidthStr::width(label.as_str()) as u16)
                    .saturating_add(1);
            }
        }
    }

    for row in 0..7usize {
        let y = inner.y.saturating_add(1 + row as u16);
        write_text(
            buf,
            inner.x,
            y,
            ACTIVITY_WEEKDAY_LABEL_WIDTH,
            &activity_weekday_label(first_weekday, row, formatter),
            Style::default().fg(Color::Gray),
        );
        for week in 0..weeks_visible {
            let date = visible_start
                + ChronoDuration::weeks(week as i64)
                + ChronoDuration::days(row as i64);
            let tokens = values.get(&date).copied().unwrap_or(0);
            let level = api_stat_color_level(tokens, max_value);
            let x = grid_x.saturating_add((week as u16).saturating_mul(cell_width));
            write_activity_cell(buf, x, y, cell_width, level, accent_color);
        }
    }

    let tooltip = state.mouse_position.and_then(|mouse| {
        if mouse.0 < grid_x
            || mouse.0 >= grid_x.saturating_add((weeks_visible as u16) * cell_width)
            || mouse.1 < inner.y.saturating_add(1)
            || mouse.1 >= inner.y.saturating_add(8)
        {
            return None;
        }
        let week = usize::from((mouse.0 - grid_x) / cell_width);
        let row = i64::from(mouse.1 - inner.y - 1);
        let date = visible_start + ChronoDuration::weeks(week as i64) + ChronoDuration::days(row);
        let tokens = values.get(&date).copied().unwrap_or(0);
        Some((
            mouse,
            format!(
                "{} | {} tokens",
                formatter.format_full_date(date),
                formatter.format_u64(tokens)
            ),
        ))
    });
    if let Some((mouse, text)) = tooltip {
        render_chart_tooltip(frame, inner, mouse, &text);
    }
    if let Some(scrollbar_area) = scrollbar_area {
        render_chart_scrollbar(
            frame,
            scrollbar_area,
            ChartScrollbarAxis::Horizontal,
            ChartScrollbarViewport {
                total: weeks_total,
                visible: week_end.saturating_sub(week_start),
                offset_from_newest: state.api_stat_period_offset,
            },
            ChartScrollbarOwner::ApiStat,
            state,
        );
    }
}

fn api_stat_color_level(value: u64, max_value: u64) -> usize {
    if value == 0 || max_value == 0 {
        return 0;
    }
    let level = ((value as f64 / max_value as f64) * ACTIVITY_COLOR_LEVELS as f64).ceil() as usize;
    level.clamp(1, ACTIVITY_COLOR_LEVELS)
}

fn render_api_daily_chart(
    frame: &mut Frame<'_>,
    area: Rect,
    usage: &crate::providers::codex::rpc::AccountUsage,
    state: &mut AppState,
) {
    let buckets = usage.daily_usage_buckets.as_deref().unwrap_or(&[]);
    let inner = inset_with_border_and_padding(
        area,
        Padding {
            left: 1,
            right: 1,
            top: 1,
            bottom: 0,
        },
    );
    let visible_capacity = vertical_bar_capacity(inner.width);
    let (chart_inner, scrollbar_area) = reserve_chart_scrollbar(
        inner,
        ChartScrollbarAxis::Horizontal,
        buckets.len() > visible_capacity,
    );
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(2), Constraint::Length(1)])
        .split(chart_inner);
    let bars_area = chunks[0];
    let labels_area = chunks[1];
    let (visible_start, visible_end) =
        update_api_stat_viewport(state, area, buckets.len(), visible_capacity);
    let visible = &buckets[visible_start..visible_end];
    let formatter = state.formatter();
    let (accent_color, accent_bright_color) = state.accent_colors();
    let count_label = if buckets.is_empty() {
        " NO DAILY DATA ".to_string()
    } else {
        let range = visible
            .first()
            .zip(visible.last())
            .map(|(first, last)| {
                let first = NaiveDate::parse_from_str(&first.start_date, "%Y-%m-%d")
                    .map(|date| formatter.format_full_date(date))
                    .unwrap_or_else(|_| first.start_date.clone());
                let last = NaiveDate::parse_from_str(&last.start_date, "%Y-%m-%d")
                    .map(|date| formatter.format_full_date(date))
                    .unwrap_or_else(|_| last.start_date.clone());
                format!(" {first} - {last} ")
            })
            .unwrap_or_default();
        format!(
            " {} ACTIVE DAYS{range}",
            viewport_label(buckets.len(), visible_start, visible_end, formatter)
        )
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 1,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(
            " DAILY_TOKEN_ACTIVITY ",
            Style::default().fg(Color::Gray),
        ))
        .title_top(
            Line::from(Span::styled(count_label, Style::default().fg(Color::Gray))).right_aligned(),
        );
    frame.render_widget(block.clone(), area);

    if buckets.is_empty() || chart_inner.width < 3 || chart_inner.height < 3 {
        if buckets.is_empty() {
            frame.render_widget(
                Paragraph::new("The account service returned no daily usage buckets.")
                    .style(Style::default().fg(Color::Gray)),
                chart_inner,
            );
        }
        return;
    }

    let values = visible
        .iter()
        .map(|bucket| bucket.tokens)
        .collect::<Vec<_>>();
    let (bar_width, bar_gap) = compute_bar_layout(bars_area, visible.len() as u16);
    let bar_width = bar_width.max(1);
    let max_value = values.iter().copied().max().unwrap_or(0).max(1);
    let hovered = hovered_vertical_bar_index(
        state.mouse_position,
        bars_area,
        bar_width,
        bar_gap,
        &values,
        max_value,
    );
    let tooltip = hovered.and_then(|index| {
        state.mouse_position.map(|mouse| {
            (
                mouse,
                format_vertical_bar_tooltip(
                    &visible[index].start_date,
                    visible[index].tokens,
                    UsageMetric::Tokens,
                    formatter,
                ),
            )
        })
    });

    let buf = frame.buffer_mut();
    let mut previous_month = None;
    let mut last_label_end = labels_area.x;
    for (index, bucket) in visible.iter().enumerate() {
        let x = bars_area
            .x
            .saturating_add((index as u16).saturating_mul(bar_width.saturating_add(bar_gap)));
        let right = bars_area.x.saturating_add(bars_area.width);
        if x >= right {
            break;
        }
        let width = bar_width.min(right.saturating_sub(x));
        let bar_fill = alternating_bar_fill(
            index,
            accent_color,
            accent_bright_color,
            state.bar_fill_mode,
        );
        let filled_height = ((bars_area.height as f64)
            * (bucket.tokens as f64 / max_value as f64).clamp(0.0, 1.0))
        .round() as u16;
        let bottom = bars_area
            .y
            .saturating_add(bars_area.height)
            .saturating_sub(1);
        let top = bottom.saturating_sub(filled_height.saturating_sub(1));
        for y in bars_area.y..bars_area.y.saturating_add(bars_area.height) {
            for cell_x in x..x.saturating_add(width) {
                if let Some(cell) = buf.cell_mut((cell_x, y)) {
                    cell.set_char(' ');
                    if filled_height > 0 && y >= top {
                        cell.set_char(bar_fill.glyph).set_style(bar_fill.cell_style);
                    }
                }
            }
        }

        if width >= 4 && filled_height >= 2 {
            let value = format_compact_kmb(bucket.tokens, width, formatter);
            let value = truncate_middle(&value, width as usize);
            let value_x = x.saturating_add(width.saturating_sub(value.len() as u16) / 2);
            let value_y = bottom.saturating_sub(1);
            for (offset, ch) in value.chars().enumerate() {
                if let Some(cell) = buf.cell_mut((value_x + offset as u16, value_y)) {
                    cell.set_char(ch).set_style(bar_fill.value_style);
                }
            }
        }

        let parsed = NaiveDate::parse_from_str(&bucket.start_date, "%Y-%m-%d").ok();
        let month_key = parsed.map(|date| (date.year(), date.month()));
        let label = if width >= 5 {
            parsed.map(|date| formatter.format_short_date(date))
        } else if month_key != previous_month {
            parsed.map(|date| formatter.abbreviated_month(date.month()))
        } else {
            None
        };
        previous_month = month_key;
        if let Some(label) = label {
            if x >= last_label_end {
                let label = truncate_middle(&label, right.saturating_sub(x) as usize);
                for (offset, ch) in label.chars().enumerate() {
                    if let Some(cell) = buf.cell_mut((x + offset as u16, labels_area.y)) {
                        cell.set_char(ch)
                            .set_style(Style::default().fg(Color::Gray));
                    }
                }
                last_label_end = x.saturating_add(label.len() as u16).saturating_add(1);
            }
        }
    }

    if let Some((mouse, text)) = tooltip {
        render_chart_tooltip(frame, chart_inner, mouse, &text);
    }
    if let Some(scrollbar_area) = scrollbar_area {
        render_chart_scrollbar(
            frame,
            scrollbar_area,
            ChartScrollbarAxis::Horizontal,
            ChartScrollbarViewport {
                total: buckets.len(),
                visible: visible_end.saturating_sub(visible_start),
                offset_from_newest: state.api_stat_period_offset,
            },
            ChartScrollbarOwner::ApiStat,
            state,
        );
    }
}

fn footer_hint(screen: ActiveScreen) -> &'static str {
    match screen {
        ActiveScreen::Usage => {
            "Usage: Page [0/1/2/F3], View [h] (combined/left/right), Select [x] (combined), Statistic [tab] (tokens/time/runs), Group [g/w] (day/week/month), Models [d] (today/7d/30d/all), Layout [f] (horizontal/vertical), Zone [z/F6] (local/UTC), Scroll [wheel/arrows/PgUp/PgDn/Home/End], Refresh [r/F5], Switch [s/F2], Help [?], Quit [q]"
        }
        ActiveScreen::Models => {
            "Models: Page [0/1/2/F3], View [h] (combined/left/right), Dates [d] (all/7d/30d), Refresh [r/F5], Switch [s/F2], Help [?], Quit [q]"
        }
        ActiveScreen::Cost => {
            "Cost: Page [0/1/2/F3], View [h] (combined/left/right), Dates [d] (all/7d/30d), Project [up/down/wheel], Refresh [r/F5], Switch [s/F2], Help [?], Quit [q]"
        }
        ActiveScreen::Activity => {
            "Activity: Page [0/1/2/F3], View [h] (combined/left/right), Statistic [tab] (tokens/time/runs), Projects [+/-], Scroll [wheel/left/right/PgUp/PgDn/Home/End], Refresh [r/F5], Switch [s/F2], Help [?], Quit [q]"
        }
        ActiveScreen::ApiStat => {
            "Codex API stats: View [b] (bars/heat), Group [g] (day/week/month), Layout [f] (vertical/horizontal), Zone: UTC (server), Scroll [wheel/arrows/PgUp/PgDn/Home/End], Refresh [r/F5], Switch [s/F2], Help [?], Quit [q]"
        }
        ActiveScreen::LimitResets => {
            "Limit resets: Refresh [r/F5], Switch [s/F2], Help [?], Quit [q]"
        }
        ActiveScreen::Read => "",
    }
}

fn footer_error(state: &AppState) -> String {
    let err = match state.active_screen {
        ActiveScreen::Usage => state
            .codex_usage_error
            .as_deref()
            .or(state.limits_error.as_deref())
            .or(state.limit_reset_error.as_deref()),
        ActiveScreen::Models | ActiveScreen::Cost | ActiveScreen::Activity => state
            .codex_usage_error
            .as_deref()
            .or(state.claude_usage_error.as_deref()),
        ActiveScreen::ApiStat => state.account_usage_error.as_deref(),
        ActiveScreen::LimitResets => state.limits_error.as_deref(),
        ActiveScreen::Read => None,
    }
    .unwrap_or("");
    if !err.is_empty() {
        return truncate_middle(err, 80);
    }
    let sync_error = state.sync.as_ref().and_then(|sync| {
        sync.error
            .as_deref()
            .or(sync.read_error.as_deref())
            .or_else(|| sync.problems.first().map(String::as_str))
    });
    match sync_error {
        Some(error) => truncate_middle(&format!("Sync: {error}"), 100),
        None => String::new(),
    }
}

/// The style hint, and in distributed mode the machine scope hint.
fn footer_style_text(state: &AppState) -> String {
    let style = format!("Style [n]: {}", state.formatter().style_label());
    match state.sync.as_ref() {
        Some(_) => {
            let scope = match state.machine_scope {
                MachineScope::All => "all".to_string(),
                MachineScope::ThisPc => "this".to_string(),
                MachineScope::Peer(key) => state
                    .sync
                    .as_ref()
                    .and_then(|sync| sync.peers.iter().find(|peer| peer.machine.key() == key))
                    .map(|peer| truncate_middle(&peer.machine.name, MACHINE_PILL_NAME_CHARS))
                    .unwrap_or_else(|| "?".to_string()),
            };
            format!("{style}  PCs [m]: {scope}")
        }
        None => style,
    }
}

fn footer_text(state: &AppState) -> String {
    let hint = footer_hint(state.active_screen);
    let style = footer_style_text(state);
    let err = footer_error(state);
    if err.is_empty() {
        format!("{hint}  {style}")
    } else {
        format!("{hint}  {style}  {err}")
    }
}

fn footer_height(width: u16, state: &AppState) -> u16 {
    wrapped_line_count(&footer_text(state), width).max(1)
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let err = footer_error(state);
    let style = footer_style_text(state);
    let line = Line::from(vec![
        Span::styled(
            footer_hint(state.active_screen),
            Style::default().fg(Color::Gray),
        ),
        Span::raw("  "),
        Span::styled(style, Style::default().fg(Color::Gray)),
        Span::raw(if err.is_empty() { "" } else { "  " }),
        Span::styled(err, Style::default().fg(Color::Red)),
    ]);

    frame.render_widget(Paragraph::new(line).wrap(Wrap { trim: true }), area);
}

fn render_usage(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    match usage_view_harness(state.harness_view) {
        Some(harness) => render_single_usage(frame, area, state, harness),
        None if state.harness_page == HarnessPage::All => render_all_usage(frame, area, state),
        None => render_combined_usage(frame, area, state),
    }
}

fn render_single_usage(frame: &mut Frame<'_>, area: Rect, state: &mut AppState, harness: Harness) {
    let panel = usage_panel(state, harness);
    let cards_height = usage_cards_height(state, &panel, area.width);
    // Limit reset credits exist only for Codex, but the Claude view keeps
    // the same controls height so the two views line up.
    let codex_reset_summary = reset_summary_text(state);
    let codex_reset_button = codex_reset_summary
        .as_ref()
        .map(|_| limit_reset_button_view(state));
    let controls_height = usage_controls_height(
        codex_reset_summary.as_deref(),
        area.width,
        codex_reset_button.as_ref().map(LimitResetButtonView::width),
    );
    let (reset_summary, reset_button) = match panel.harness {
        Harness::Codex => (codex_reset_summary, codex_reset_button),
        Harness::Claude | Harness::Antigravity | Harness::Grok => (None, None),
    };
    let chunks = usage_layout(area, controls_height, cards_height);

    let reset_hover = render_usage_controls(
        frame,
        chunks[0],
        state,
        reset_summary.as_deref(),
        reset_button.as_ref(),
    );
    let weekly_hover = render_usage_cards(frame, chunks[1], state, &panel);
    let days = panel
        .snapshot
        .as_deref()
        .map(|snapshot| aggregate_usage_days(snapshot.days_for_zone(state.usage_zone), state.range))
        .unwrap_or_default();
    render_usage_chart(
        frame,
        chunks[2],
        state,
        &panel,
        UsageChartInput {
            days: &days,
            owns_viewport: true,
            selected: false,
            models_footer: true,
        },
    );
    if let Some(hover) = reset_hover.or(weekly_hover) {
        render_weekly_pace_tooltip(frame, area, hover.mouse, &hover.text);
    }
}

/// Splits an area into two halves of equal width; an odd leftover column is
/// a gap between them.
fn equal_halves(area: Rect) -> (Rect, Rect) {
    let half = area.width / 2;
    let left = Rect::new(area.x, area.y, half, area.height);
    let right = Rect::new(
        area.x.saturating_add(area.width).saturating_sub(half),
        area.y,
        half,
        area.height,
    );
    (left, right)
}

/// Codex cards, Claude cards, then the Codex chart on the left and the
/// Claude chart on the right with the same days in the same rows.
fn render_combined_usage(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let [left_harness, right_harness] = state.harness_page.harnesses();
    let left = labeled_usage_panel(state, left_harness);
    let right = labeled_usage_panel(state, right_harness);
    let left_cards_height = usage_cards_height(state, &left, area.width);
    let right_cards_height = usage_cards_height(state, &right, area.width);
    // Codex's limit reset line sizes the controls on both pages, so the cards
    // are at the same level on page 2; only page 1 shows it.
    let reset_summary = reset_summary_text(state);
    let reset_button = reset_summary
        .as_ref()
        .map(|_| limit_reset_button_view(state));
    let controls_height = usage_controls_height(
        reset_summary.as_deref(),
        area.width,
        reset_button.as_ref().map(LimitResetButtonView::width),
    );
    let shows_resets = state.harness_page.contains(Harness::Codex);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(controls_height),
            Constraint::Length(left_cards_height),
            Constraint::Length(right_cards_height),
            // As in `usage_layout`: the cards keep their height and the
            // charts take what is left.
            Constraint::Fill(1),
        ])
        .split(area);

    let reset_hover = render_usage_controls(
        frame,
        chunks[0],
        state,
        reset_summary.as_deref().filter(|_| shows_resets),
        reset_button.as_ref().filter(|_| shows_resets),
    );
    let left_hover = render_usage_cards(frame, chunks[1], state, &left);
    let right_hover = render_usage_cards(frame, chunks[2], state, &right);
    // The selected harness's cards share its chart's outline color, and a
    // click on either card group selects that harness.
    let selected_cards = if state.usage_focus == left_harness {
        chunks[1]
    } else {
        chunks[2]
    };
    color_card_outlines(
        frame,
        selected_cards,
        state.harness_colors(state.usage_focus).1,
    );
    for (area, harness) in [(chunks[1], left_harness), (chunks[2], right_harness)] {
        state.ui_hit_targets.push(UiHitTarget {
            area,
            action: UiClickAction::SetUsageFocus(harness),
        });
    }

    let zone = state.usage_zone;
    let (left_days, right_days) = aligned_usage_days(
        left.snapshot
            .as_deref()
            .map_or(&[][..], |snapshot| snapshot.days_for_zone(zone)),
        right
            .snapshot
            .as_deref()
            .map_or(&[][..], |snapshot| snapshot.days_for_zone(zone)),
    );
    let left_periods = aggregate_usage_days(&left_days, state.range);
    let right_periods = aggregate_usage_days(&right_days, state.range);
    let (left_area, right_area) = equal_halves(chunks[3]);
    let focus = state.usage_focus;
    render_usage_chart(
        frame,
        left_area,
        state,
        &left,
        UsageChartInput {
            days: &left_periods,
            owns_viewport: false,
            selected: focus == left_harness,
            models_footer: true,
        },
    );
    render_usage_chart(
        frame,
        right_area,
        state,
        &right,
        UsageChartInput {
            days: &right_periods,
            owns_viewport: false,
            selected: focus == right_harness,
            models_footer: true,
        },
    );
    // Both charts scroll together; the wheel works over either one. A click
    // selects the chart that the color theme control edits.
    state.usage_scroll_area = Some(chunks[3]);
    for (area, harness) in [(left_area, left_harness), (right_area, right_harness)] {
        state.ui_hit_targets.push(UiHitTarget {
            area,
            action: UiClickAction::SetUsageFocus(harness),
        });
    }

    if let Some(hover) = reset_hover.or(left_hover).or(right_hover) {
        render_weekly_pace_tooltip(frame, area, hover.mouse, &hover.text);
    }
}

/// Cards of a harness on the ALL page: its limits, today, and one more (the
/// cache hit rate; runs or time for the other metrics), in one row.
const COMPACT_CARD_INDEXES: [usize; 3] = [0, 1, 4];

/// Height of that row for a panel `width` columns wide.
fn compact_cards_height(state: &AppState, panel: &UsagePanel, width: u16) -> u16 {
    let card_width = (width / 3).max(1);
    let specs = usage_card_specs(state, panel, card_width);
    COMPACT_CARD_INDEXES
        .iter()
        .filter_map(|index| specs.get(*index))
        .map(|spec| spec.required_height(card_width))
        .max()
        .unwrap_or(0)
}

/// The three cards of a harness on the ALL page, side by side in `area`.
fn render_compact_usage_cards(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    panel: &UsagePanel,
) -> Option<WeeklyPaceHover> {
    let cards = Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(area);
    let formatter = state.formatter();
    let hover = render_panel_limits_card(
        frame,
        cards[0],
        state,
        panel,
        uses_compact_limit_lines(cards[0].width),
    );
    let today_now = match state.usage_zone {
        UsageZone::Local => Local::now().naive_local(),
        UsageZone::Utc => Utc::now().naive_utc(),
    };
    let today_title = today_card_title(formatter, today_now);
    let aux_title = match state.metric {
        UsageMetric::Tokens => "CACHE_HIT_RATE",
        UsageMetric::Time => "RUNS",
        UsageMetric::Runs => "TIME",
    };
    let snapshot = panel.snapshot.as_deref();
    if let Some(pending) = snapshot.filter(|snapshot| snapshot.scan_pending_files > 0) {
        let progress = format!(
            "{} / {} files",
            formatter.format_usize(pending.scan_indexed_files),
            formatter.format_usize(pending.scan_total_files)
        );
        for (title, target) in [(today_title.as_str(), cards[1]), (aux_title, cards[2])] {
            frame.render_widget(
                card(title, "INDEXING", Some(&progress), Some("Please wait")),
                target,
            );
        }
        return hover;
    }
    let today = snapshot.and_then(|snapshot| snapshot.days_for_zone(state.usage_zone).last());
    let today_value = today
        .map(|day| {
            format!(
                "{} tokens",
                format_tokens_overview(day.total_tokens, formatter)
            )
        })
        .unwrap_or_else(|| "--".to_string());
    let runs = today.map(|day| format!("Runs {}", format_count(day.agent_runs, formatter)));
    let time = today.map(|day| format!("Time {}", format_duration_words(day.agent_time_ms)));
    render_today_card(
        frame,
        cards[1],
        state,
        panel,
        &today_title,
        &today_value,
        Some(runs.as_deref().unwrap_or_default()),
        Some(time.as_deref().unwrap_or_default()),
    );
    // The third card is the one the six-card row has in that place: its text
    // comes from the same card specs, so every metric is covered.
    let specs = usage_card_specs(state, panel, cards[2].width);
    if let Some(spec) = specs.get(COMPACT_CARD_INDEXES[2]) {
        let captions: Vec<Option<&str>> = spec
            .lines
            .iter()
            .skip(1)
            .map(|line| Some(line.as_str()))
            .collect();
        frame.render_widget(
            card_with_captions(
                aux_title,
                spec.lines.first().map_or("--", String::as_str),
                &captions,
            ),
            cards[2],
        );
    }
    hover
}

/// The main page: all four harnesses in a 2 x 2 grid, Codex and Claude on the
/// left, Antigravity and Grok on the right. Each cell is a row of three cards
/// (limits, today, cache hit rate) over the chart of that harness. The charts
/// show the same days in the same rows, and one scroll offset drives all four.
fn render_all_usage(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let [codex, claude, antigravity, grok] = [
        Harness::Codex,
        Harness::Claude,
        Harness::Antigravity,
        Harness::Grok,
    ]
    .map(|harness| labeled_usage_panel(state, harness));
    let half = area.width / 2;
    let top_height = compact_cards_height(state, &codex, half).max(compact_cards_height(
        state,
        &antigravity,
        half,
    ));
    let bottom_height =
        compact_cards_height(state, &claude, half).max(compact_cards_height(state, &grok, half));
    // The controls line is as tall as on the pages of two.
    let reset_summary = reset_summary_text(state);
    let reset_button = reset_summary
        .as_ref()
        .map(|_| limit_reset_button_view(state));
    let controls_height = usage_controls_height(
        reset_summary.as_deref(),
        area.width,
        reset_button.as_ref().map(LimitResetButtonView::width),
    );
    let chunks = Layout::vertical([
        Constraint::Length(controls_height),
        Constraint::Length(top_height),
        Constraint::Length(bottom_height),
        // The cards keep their height and the charts take what is left.
        Constraint::Fill(1),
    ])
    .split(area);

    let reset_hover = render_usage_controls(
        frame,
        chunks[0],
        state,
        reset_summary.as_deref(),
        reset_button.as_ref(),
    );
    let (top_left, top_right) = equal_halves(chunks[1]);
    let (bottom_left, bottom_right) = equal_halves(chunks[2]);
    let cells = [
        (top_left, &codex),
        (bottom_left, &claude),
        (top_right, &antigravity),
        (bottom_right, &grok),
    ];
    let mut hover = reset_hover;
    for (cell, panel) in cells {
        let cell_hover = render_compact_usage_cards(frame, cell, state, panel);
        hover = hover.or(cell_hover);
    }
    // The selected harness's cards share its chart's outline color, and a
    // click on a card group selects that harness.
    for (cell, panel) in cells {
        if panel.harness == state.usage_focus {
            color_card_outlines(frame, cell, state.harness_colors(panel.harness).1);
        }
        state.ui_hit_targets.push(UiHitTarget {
            area: cell,
            action: UiClickAction::SetUsageFocus(panel.harness),
        });
    }

    // Charts: two rows, each chart with its top models as the last line inside.
    let zone = state.usage_zone;
    let lists: Vec<&[UsageDay]> = [&codex, &claude, &antigravity, &grok]
        .iter()
        .map(|panel| {
            panel
                .snapshot
                .as_deref()
                .map_or(&[][..], |snapshot| snapshot.days_for_zone(zone))
        })
        .collect();
    let periods: Vec<Vec<UsageDay>> = aligned_usage_days_all(&lists)
        .iter()
        .map(|days| aggregate_usage_days(days, state.range))
        .collect();
    // Both rows are as tall, so the charts show the same number of days; an odd
    // row is left over at the bottom.
    let each = chunks[3].height / 2;
    let rows = Layout::vertical([
        Constraint::Length(each),
        Constraint::Length(each),
        Constraint::Min(0),
    ])
    .split(chunks[3]);
    let focus = state.usage_focus;
    for (row, left_index, right_index) in [(rows[0], 0, 2), (rows[1], 1, 3)] {
        let (left_chart, right_chart) = equal_halves(row);
        let panels = [&codex, &claude, &antigravity, &grok];
        for (chart, index) in [(left_chart, left_index), (right_chart, right_index)] {
            let panel = panels[index];
            render_usage_chart(
                frame,
                chart,
                state,
                panel,
                UsageChartInput {
                    days: &periods[index],
                    owns_viewport: false,
                    selected: focus == panel.harness,
                    models_footer: true,
                },
            );
            state.ui_hit_targets.push(UiHitTarget {
                area: chart,
                action: UiClickAction::SetUsageFocus(panel.harness),
            });
        }
    }
    state.usage_scroll_area = Some(chunks[3]);
    if let Some(hover) = hover {
        render_weekly_pace_tooltip(frame, area, hover.mouse, &hover.text);
    }
}

/// One harness's usage data as the USAGE cards, chart, and top models read it.
struct UsagePanel {
    harness: Harness,
    snapshot: Option<Arc<crate::usage::LocalUsageSnapshot>>,
    /// Harness name shown in the LIMITS card and chart titles when two
    /// panels share the screen.
    label: Option<&'static str>,
}

fn usage_panel(state: &AppState, harness: Harness) -> UsagePanel {
    UsagePanel {
        harness,
        snapshot: state.usage_snapshot(harness),
        label: None,
    }
}

fn labeled_usage_panel(state: &AppState, harness: Harness) -> UsagePanel {
    UsagePanel {
        label: Some(match harness {
            Harness::Codex => "CODEX",
            Harness::Claude => "CLAUDE",
            Harness::Antigravity => "ANTIGRAVITY",
            Harness::Grok => "GROK",
        }),
        ..usage_panel(state, harness)
    }
}

/// The harnesses a view covers, in display order.
fn view_harnesses(view: HarnessView, page: crate::harness::HarnessPage) -> &'static [Harness] {
    match view.harness() {
        None => page.slice(),
        Some(harness) => harness.only(),
    }
}

/// The usage snapshots of the selected view's harnesses that have one.
fn view_snapshots(state: &AppState) -> Vec<(Harness, Arc<crate::usage::LocalUsageSnapshot>)> {
    view_harnesses(state.harness_view, state.harness_page)
        .iter()
        .filter_map(|harness| {
            state
                .usage_snapshot(*harness)
                .map(|snapshot| (*harness, snapshot))
        })
        .collect()
}

/// Consecutive day keys of `range`, ending today; for all time they start
/// at the first day any of the snapshots has model usage.
fn range_days(
    snapshots: &[(Harness, &crate::usage::LocalUsageSnapshot)],
    zone: UsageZone,
    range: DayRange,
) -> Vec<String> {
    let last = match zone {
        UsageZone::Local => Local::now().date_naive(),
        UsageZone::Utc => Utc::now().date_naive(),
    };
    let first = match range.days() {
        Some(count) => last - ChronoDuration::days(count.saturating_sub(1) as i64),
        None => snapshots
            .iter()
            .flat_map(|(_, snapshot)| snapshot.model_daily_for_zone(zone))
            .filter_map(|series| series.days.keys().next())
            .filter_map(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok())
            .min()
            .unwrap_or(last)
            .min(last),
    };
    first
        .iter_days()
        .take_while(|day| *day <= last)
        .map(|day| day.format("%Y-%m-%d").to_string())
        .collect()
}

/// The DATES and STYLE controls of the MODELS and COST screens.
fn render_range_controls(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    selected: DayRange,
    action: fn(DayRange) -> UiClickAction,
) {
    let accent = state.accent_text_color();
    let labels: Vec<String> = DayRange::ALL
        .iter()
        .map(|range| format!(" {} ", range.short_label()))
        .collect();
    let mut segments: Vec<(&str, Option<UiClickAction>)> = vec![(" DATES ", None)];
    let mut spans = vec![control_group_label("DATES", accent)];
    for (label, range) in labels.iter().zip(DayRange::ALL) {
        segments.push((label.as_str(), Some(action(range))));
        spans.push(pill(range.short_label(), range == selected));
    }
    segments.extend([
        (" STYLE ", None),
        (
            " CLASS ",
            Some(UiClickAction::SetDisplayStyle(DisplayStyle::Classic)),
        ),
        (
            " SCOMP ",
            Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemCompact)),
        ),
        (
            " SFULL ",
            Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemFull)),
        ),
    ]);
    spans.push(control_group_label("STYLE", accent));
    spans.extend([
        pill("CLASS", state.display_style == DisplayStyle::Classic),
        pill("SCOMP", state.display_style == DisplayStyle::SystemCompact),
        pill("SFULL", state.display_style == DisplayStyle::SystemFull),
    ]);
    register_right_aligned_targets(state, area, &segments);
    frame.render_widget(
        Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
        area,
    );
}

/// The harness of a single-harness USAGE view, or `None` for the combined
/// view.
fn usage_view_harness(view: HarnessView) -> Option<Harness> {
    view.harness()
}

/// Card columns of a panel: a labeled (combined view) panel keeps all six
/// cards in one row at any width, so both card groups leave room for the
/// charts.
fn panel_card_layout(panel: &UsagePanel, width: u16) -> UsageCardLayout {
    if panel.label.is_some() {
        UsageCardLayout {
            columns: 6,
            min_card_width: width.saturating_mul(16) / 100,
        }
    } else {
        usage_card_layout(width)
    }
}

/// Recolors the outlines of the cards in `area`: only the plain border
/// glyphs change, so titles and content keep their colors. Card content never
/// uses box-drawing glyphs.
fn color_card_outlines(frame: &mut Frame<'_>, area: Rect, color: Color) {
    const OUTLINE: [&str; 6] = [
        symbols::line::HORIZONTAL,
        symbols::line::VERTICAL,
        symbols::line::TOP_LEFT,
        symbols::line::TOP_RIGHT,
        symbols::line::BOTTOM_LEFT,
        symbols::line::BOTTOM_RIGHT,
    ];
    let area = area.intersection(frame.area());
    let buffer = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buffer[(x, y)];
            if OUTLINE.contains(&cell.symbol()) {
                cell.set_fg(color);
            }
        }
    }
}

/// The six cards of a one-row card group. A labeled (combined view) panel puts
/// three cards in each half that `equal_halves` gives the charts, so the
/// middle card gap lines up with the chart divider.
fn six_card_columns(row: Rect, panel: &UsagePanel) -> [Rect; 6] {
    if panel.label.is_some() {
        let (left, right) = equal_halves(row);
        let thirds = |half: Rect| Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(half);
        let (left, right) = (thirds(left), thirds(right));
        return [left[0], left[1], left[2], right[0], right[1], right[2]];
    }
    let cards = Layout::horizontal([
        Constraint::Percentage(17),
        Constraint::Percentage(17),
        Constraint::Percentage(17),
        Constraint::Percentage(17),
        Constraint::Percentage(16),
        Constraint::Percentage(16),
    ])
    .split(row);
    [cards[0], cards[1], cards[2], cards[3], cards[4], cards[5]]
}

/// Pads two day lists to the same consecutive date range, so their charts
/// show the same days in the same rows.
fn aligned_usage_days(left: &[UsageDay], right: &[UsageDay]) -> (Vec<UsageDay>, Vec<UsageDay>) {
    let mut both = aligned_usage_days_all(&[left, right]);
    let right = both.pop().unwrap_or_default();
    let left = both.pop().unwrap_or_default();
    (left, right)
}

/// Pads any number of day lists to the same consecutive date range.
fn aligned_usage_days_all(lists: &[&[UsageDay]]) -> Vec<Vec<UsageDay>> {
    let parse = |day: &UsageDay| NaiveDate::parse_from_str(&day.day, "%Y-%m-%d").ok();
    let mut first: Option<NaiveDate> = None;
    let mut last: Option<NaiveDate> = None;
    for day in lists.iter().flat_map(|list| list.iter()) {
        if let Some(date) = parse(day) {
            first = Some(first.map_or(date, |current| current.min(date)));
            last = Some(last.map_or(date, |current| current.max(date)));
        }
    }
    let (Some(first), Some(last)) = (first, last) else {
        return lists.iter().map(|list| list.to_vec()).collect();
    };
    let pad = |days: &[UsageDay]| -> Vec<UsageDay> {
        let by_day: BTreeMap<&str, &UsageDay> =
            days.iter().map(|day| (day.day.as_str(), day)).collect();
        let mut out = Vec::new();
        let mut date = first;
        while date <= last {
            let key = date.format("%Y-%m-%d").to_string();
            out.push(match by_day.get(key.as_str()) {
                Some(day) => (*day).clone(),
                None => UsageDay {
                    day: key,
                    input_tokens: 0,
                    cache_write_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: 0,
                    total_tokens: 0,
                    agent_time_ms: 0,
                    agent_runs: 0,
                },
            });
            date = match date.succ_opt() {
                Some(next) => next,
                None => break,
            };
        }
        out
    };
    lists.iter().map(|list| pad(list)).collect()
}

fn usage_layout(area: Rect, controls_height: u16, cards_height: u16) -> [Rect; 3] {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(controls_height),
            Constraint::Length(cards_height),
            // Cards must keep their measured height. `Min` has higher priority than `Length`
            // in ratatui, so a short terminal would otherwise collapse the cards to borders in
            // order to preserve the chart's minimum height. Let the chart consume the remaining
            // space and degrade first instead.
            Constraint::Fill(1),
        ])
        .split(area);
    [chunks[0], chunks[1], chunks[2]]
}

/// ACTIVITY: the cards of a single-harness view, then one heatmap per
/// project. The combined view leaves out the cards (they are on USAGE) so
/// more project heatmaps fit, and sums each project over both harnesses.
fn render_activity(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let panel = usage_view_harness(state.harness_view).map(|harness| usage_panel(state, harness));
    let cards_height = panel
        .as_ref()
        .map_or(0, |panel| usage_cards_height(state, panel, area.width));
    // Limit reset credits exist only for Codex, but every view keeps the
    // same controls height so the views line up.
    let codex_reset_summary = reset_summary_text(state);
    let controls_height = activity_controls_height(codex_reset_summary.as_deref(), area.width);
    let reset_summary = codex_reset_summary.filter(|_| {
        view_harnesses(state.harness_view, state.harness_page).contains(&Harness::Codex)
    });
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(controls_height),
            Constraint::Length(cards_height),
            Constraint::Min(1),
        ])
        .split(area);

    render_activity_controls(frame, chunks[0], state, reset_summary.as_deref());
    let weekly_hover = panel
        .as_ref()
        .and_then(|panel| render_usage_cards(frame, chunks[1], state, panel));
    render_activity_heatmaps(frame, chunks[2], state);
    if let Some(hover) = weekly_hover {
        render_weekly_pace_tooltip(frame, area, hover.mouse, &hover.text);
    }
}

fn render_activity_controls(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    reset_summary: Option<&str>,
) {
    let reset_height = reset_summary_height(reset_summary, area.width.saturating_sub(2), None);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(reset_height)])
        .split(area);

    let workspace_label = state
        .workspace_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "All workspaces".to_string());

    let tokens = pill("TOKENS", state.metric == UsageMetric::Tokens);
    let time = pill("TIME", state.metric == UsageMetric::Time);
    let runs = pill("RUNS", state.metric == UsageMetric::Runs);
    let project_count = state.activity_project_limit.to_string();

    render_flat_activity_controls(
        frame,
        chunks[0],
        state,
        &workspace_label,
        vec![tokens, time, runs],
        project_count,
    );

    if let Some(text) = reset_summary {
        let _ = render_reset_summary(frame, inset_header_area(chunks[1]), text, None);
    }
}

fn render_flat_activity_controls(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    workspace_label: &str,
    metric_pills: Vec<Span<'static>>,
    project_count: String,
) {
    let area = inset_header_area(area);
    let row = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Min(0)])
        .split(area);
    render_workspace_label(frame, row[0], workspace_label);

    register_right_aligned_targets(
        state,
        row[1],
        &[
            (" VIEW ", None),
            (
                " TOKENS ",
                Some(UiClickAction::SetMetric(UsageMetric::Tokens)),
            ),
            (" TIME ", Some(UiClickAction::SetMetric(UsageMetric::Time))),
            (" RUNS ", Some(UiClickAction::SetMetric(UsageMetric::Runs))),
            (" PROJECTS ", None),
            (" + ", Some(UiClickAction::IncreaseProjects)),
            (&project_count, None),
            (" -", Some(UiClickAction::DecreaseProjects)),
        ],
    );

    let accent_color = state.accent_text_color();
    let mut spans = vec![control_group_label("VIEW", accent_color)];
    spans.extend(metric_pills);
    spans.push(control_group_label("PROJECTS", accent_color));
    spans.extend(activity_project_control_spans(project_count));
    frame.render_widget(
        Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
        row[1],
    );
}

fn activity_project_control_spans(project_count: String) -> [Span<'static>; 3] {
    [
        pill("+", false),
        Span::styled(project_count, Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(" -", Style::default().fg(Color::Gray)),
    ]
}

fn render_activity_heatmaps(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let metric_label = match state.metric {
        UsageMetric::Tokens => "TOKENS",
        UsageMetric::Time => "TIME",
        UsageMetric::Runs => "RUNS",
    };
    let inner = inset_with_border_and_padding(
        area,
        Padding {
            left: 2,
            right: 2,
            top: 1,
            bottom: 0,
        },
    );
    let snapshots = view_snapshots(state);
    if let Some((indexed, total)) = snapshots
        .iter()
        .any(|(_, snapshot)| snapshot.scan_pending_files > 0)
        .then(|| {
            snapshots
                .iter()
                .fold((0, 0), |(indexed, total), (_, snapshot)| {
                    (
                        indexed + snapshot.scan_indexed_files,
                        total + snapshot.scan_total_files,
                    )
                })
        })
    {
        state.activity_scroll_area = Some(area);
        state.activity_total_weeks = 0;
        state.activity_visible_weeks = 0;
        state.activity_week_offset = 0;
        let formatter = state.formatter();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .title_top(
                Line::from(Span::styled(
                    format!(
                        " INDEXING {} / {} ",
                        formatter.format_usize(indexed),
                        formatter.format_usize(total)
                    ),
                    Style::default().fg(Color::Gray),
                ))
                .left_aligned(),
            )
            .title_top(
                Line::from(Span::styled(
                    format!(" {metric_label} "),
                    Style::default().add_modifier(Modifier::BOLD),
                ))
                .right_aligned(),
            );
        frame.render_widget(block, area);
        render_activity_message(frame, inner, "Indexing local sessions. Please wait.");
        return;
    }
    let grid_width = inner.width.saturating_sub(ACTIVITY_WEEKDAY_LABEL_WIDTH);
    let cell_width = activity_day_cell_width(grid_width, ACTIVITY_TIMELINE_WEEKS);
    let weeks_visible = ACTIVITY_TIMELINE_WEEKS.min((grid_width / cell_width.max(1)) as usize);
    let (chart_inner, scrollbar_area) = reserve_chart_scrollbar(
        inner,
        ChartScrollbarAxis::Horizontal,
        weeks_visible < ACTIVITY_TIMELINE_WEEKS,
    );
    state.activity_scroll_area = Some(area);
    state.activity_total_weeks = ACTIVITY_TIMELINE_WEEKS;
    state.activity_visible_weeks = weeks_visible;
    let max_offset = ACTIVITY_TIMELINE_WEEKS.saturating_sub(weeks_visible);
    state.activity_week_offset = state.activity_week_offset.min(max_offset);
    let older = if state.activity_week_offset < max_offset {
        "<"
    } else {
        " "
    };
    let newer = if state.activity_week_offset > 0 {
        ">"
    } else {
        " "
    };
    let range_title = if max_offset == 0 {
        format!(" Last {ACTIVITY_TIMELINE_WEEKS} weeks ")
    } else {
        format!(
            " {older} Weeks {}-{} of {ACTIVITY_TIMELINE_WEEKS} {newer} ",
            max_offset
                .saturating_sub(state.activity_week_offset)
                .saturating_add(1),
            max_offset
                .saturating_sub(state.activity_week_offset)
                .saturating_add(weeks_visible)
        )
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .title_top(
            Line::from(Span::styled(range_title, Style::default().fg(Color::Gray))).left_aligned(),
        )
        .title_top(
            Line::from(Span::styled(
                format!(" {metric_label} "),
                Style::default().add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        );
    frame.render_widget(block, area);
    if let Some(scrollbar_area) = scrollbar_area {
        render_chart_scrollbar(
            frame,
            scrollbar_area,
            ChartScrollbarAxis::Horizontal,
            ChartScrollbarViewport {
                total: ACTIVITY_TIMELINE_WEEKS,
                visible: weeks_visible,
                offset_from_newest: state.activity_week_offset,
            },
            ChartScrollbarOwner::Activity,
            state,
        );
    }
    let inner = chart_inner;

    let Some(first_weekday) = snapshots
        .first()
        .map(|(_, snapshot)| snapshot.activity_first_weekday)
    else {
        render_activity_message(frame, inner, "Loading activity...");
        return;
    };
    let projects: std::borrow::Cow<'_, [ProjectActivity]> = match &snapshots[..] {
        [(_, snapshot)] => std::borrow::Cow::Borrowed(&snapshot.project_activity),
        _ => std::borrow::Cow::Owned(crate::usage::merge_project_activity(
            &snapshots
                .iter()
                .map(|(_, snapshot)| snapshot.project_activity.as_slice())
                .collect::<Vec<_>>(),
        )),
    };
    if projects.is_empty() {
        render_activity_message(frame, inner, "No project activity found.");
        return;
    }
    if inner.width <= ACTIVITY_WEEKDAY_LABEL_WIDTH || inner.height < ACTIVITY_PROJECT_HEIGHT {
        render_activity_message(frame, inner, "Activity view needs more space.");
        return;
    }

    let fit_by_height = ((inner.height.saturating_add(1)) / ACTIVITY_PROJECT_STRIDE).max(1);
    let visible_projects = state
        .activity_project_limit
        .min(projects.len())
        .min(fit_by_height as usize);

    let accent_color = state.accent_colors().0;
    let mut y = inner.y;
    for project in projects.iter().take(visible_projects) {
        let slot = Rect {
            x: inner.x,
            y,
            width: inner.width,
            height: ACTIVITY_PROJECT_HEIGHT
                .min(inner.y.saturating_add(inner.height).saturating_sub(y)),
        };
        render_project_activity_heatmap(
            frame,
            slot,
            project,
            state.metric,
            first_weekday,
            state.formatter(),
            state.activity_week_offset,
            accent_color,
        );
        y = y.saturating_add(ACTIVITY_PROJECT_STRIDE);
        if y >= inner.y.saturating_add(inner.height) {
            break;
        }
    }
}

fn render_activity_message(frame: &mut Frame<'_>, area: Rect, message: &str) {
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            message.to_string(),
            Style::default().fg(Color::Gray),
        )))
        .wrap(Wrap { trim: true }),
        area,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_project_activity_heatmap(
    frame: &mut Frame<'_>,
    area: Rect,
    project: &ProjectActivity,
    metric: UsageMetric,
    first_weekday: Weekday,
    formatter: DisplayFormatter<'_>,
    week_offset_from_newest: usize,
    accent_color: Color,
) {
    if area.height < ACTIVITY_PROJECT_HEIGHT || area.width <= ACTIVITY_WEEKDAY_LABEL_WIDTH {
        return;
    }

    let weeks_total = project.days.len() / 7;
    if weeks_total == 0 {
        return;
    }
    let grid_width = area.width.saturating_sub(ACTIVITY_WEEKDAY_LABEL_WIDTH);
    let cell_width = activity_day_cell_width(grid_width, weeks_total);
    let weeks_visible = weeks_total.min((grid_width / cell_width) as usize);
    if weeks_visible == 0 {
        return;
    }
    let max_offset = weeks_total.saturating_sub(weeks_visible);
    let week_offset = max_offset.saturating_sub(week_offset_from_newest.min(max_offset));
    let grid_x = area.x.saturating_add(ACTIVITY_WEEKDAY_LABEL_WIDTH);

    let header = format_activity_project_header(project, metric, area.width as usize, formatter);
    let buf = frame.buffer_mut();
    write_text(
        buf,
        area.x,
        area.y,
        area.width,
        &header,
        Style::default().add_modifier(Modifier::BOLD),
    );

    render_activity_month_labels(
        buf,
        project,
        week_offset,
        weeks_visible,
        (grid_x, area.y + 1),
        cell_width,
        formatter,
    );

    let max_value = project
        .days
        .iter()
        .map(|day| activity_day_value(day, metric))
        .max()
        .unwrap_or(0);
    for row in 0..7usize {
        let y = area.y.saturating_add(2 + row as u16);
        if y >= area.y.saturating_add(area.height) {
            break;
        }
        write_text(
            buf,
            area.x,
            y,
            ACTIVITY_WEEKDAY_LABEL_WIDTH,
            &activity_weekday_label(first_weekday, row, formatter),
            Style::default().fg(Color::Gray),
        );
        for week in 0..weeks_visible {
            let day_idx = (week_offset + week) * 7 + row;
            let Some(day) = project.days.get(day_idx) else {
                continue;
            };
            let value = activity_day_value(day, metric);
            let level = activity_color_level(value, max_value);
            let x = grid_x.saturating_add((week as u16).saturating_mul(cell_width));
            write_activity_cell(buf, x, y, cell_width, level, accent_color);
        }
    }
}

fn render_activity_month_labels(
    buf: &mut ratatui::buffer::Buffer,
    project: &ProjectActivity,
    week_offset: usize,
    weeks_visible: usize,
    origin: (u16, u16),
    cell_width: u16,
    formatter: DisplayFormatter<'_>,
) {
    let (grid_x, y) = origin;
    let mut next_free_x = grid_x;
    let grid_end = grid_x.saturating_add((weeks_visible as u16).saturating_mul(cell_width));
    for week in 0..weeks_visible {
        let absolute_week = week_offset + week;
        let Some(label) =
            activity_month_label_for_week(project, absolute_week, week == 0, formatter)
        else {
            continue;
        };
        let x = grid_x.saturating_add((week as u16).saturating_mul(cell_width));
        if x < next_free_x || x >= grid_end {
            continue;
        }
        let available = grid_end.saturating_sub(x);
        write_text(
            buf,
            x,
            y,
            (UnicodeWidthStr::width(label.as_str()) as u16).min(available),
            &label,
            Style::default().fg(Color::Gray),
        );
        next_free_x = x
            .saturating_add(UnicodeWidthStr::width(label.as_str()) as u16)
            .saturating_add(1);
    }
}

fn activity_month_label_for_week(
    project: &ProjectActivity,
    week: usize,
    force: bool,
    formatter: DisplayFormatter<'_>,
) -> Option<String> {
    let start = week.saturating_mul(7);
    let end = start.saturating_add(7).min(project.days.len());
    let days = project.days.get(start..end)?;
    if force {
        let date = parse_activity_date(&days.first()?.day)?;
        return Some(formatter.abbreviated_month(date.month()));
    }
    for day in days {
        let date = parse_activity_date(&day.day)?;
        if date.day() == 1 {
            return Some(formatter.abbreviated_month(date.month()));
        }
    }
    None
}

fn parse_activity_date(day: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()
}

fn format_activity_project_header(
    project: &ProjectActivity,
    metric: UsageMetric,
    max_width: usize,
    formatter: DisplayFormatter<'_>,
) -> String {
    let name = activity_project_name(&project.display_path);
    let active_days = project
        .days
        .iter()
        .filter(|day| activity_day_value(day, metric) > 0)
        .count();
    let total = activity_metric_total_label(project, metric, formatter);
    let last = project
        .last_activity_day
        .as_deref()
        .map(|day| format_activity_date_short(day, formatter))
        .unwrap_or_else(|| "--".to_string());
    truncate_middle(
        &format!(
            "[{name}]  {} days  {total}  last {last}",
            formatter.format_usize(active_days)
        ),
        max_width,
    )
}

fn activity_project_name(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|value| !value.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

fn activity_metric_total_label(
    project: &ProjectActivity,
    metric: UsageMetric,
    formatter: DisplayFormatter<'_>,
) -> String {
    match metric {
        UsageMetric::Tokens => {
            let total = project.total_tokens.max(0) as u64;
            let out_of_cache = (project.total_tokens - project.cache_read_tokens).max(0) as u64;
            let pair = format_horizontal_value(
                total,
                Some(out_of_cache),
                UsageMetric::Tokens,
                20,
                formatter,
            );
            format!("{pair} tokens")
        }
        UsageMetric::Time => format_duration_compact(project.agent_time_ms),
        UsageMetric::Runs => format!("{} runs", format_count(project.agent_runs, formatter)),
    }
}

fn format_activity_date_short(day: &str, formatter: DisplayFormatter<'_>) -> String {
    let Some(date) = parse_activity_date(day) else {
        return day.to_string();
    };
    formatter.format_short_date(date)
}

fn activity_day_value(day: &crate::usage::UsageDay, metric: UsageMetric) -> i64 {
    match metric {
        UsageMetric::Tokens => day.total_tokens.max(0),
        UsageMetric::Time => day.agent_time_ms.max(0),
        UsageMetric::Runs => day.agent_runs.max(0),
    }
}

fn activity_color_level(value: i64, max_value: i64) -> usize {
    if value <= 0 || max_value <= 0 {
        return 0;
    }
    let level = ((value as f64 / max_value as f64) * ACTIVITY_COLOR_LEVELS as f64).ceil() as usize;
    level.clamp(1, ACTIVITY_COLOR_LEVELS)
}

fn activity_day_cell_width(grid_width: u16, weeks_total: usize) -> u16 {
    if weeks_total > 0 && usize::from(grid_width) >= weeks_total.saturating_mul(2) {
        2
    } else {
        1
    }
}

fn activity_weekday_label(
    first_weekday: Weekday,
    row: usize,
    formatter: DisplayFormatter<'_>,
) -> String {
    let monday_row = activity_weekday_row(first_weekday, Weekday::Mon);
    if row < monday_row || !(row - monday_row).is_multiple_of(2) {
        return String::new();
    }
    match activity_weekday_for_row(first_weekday, row) {
        day @ (Weekday::Mon | Weekday::Wed | Weekday::Fri | Weekday::Sun) => {
            formatter.abbreviated_weekday(day)
        }
        _ => String::new(),
    }
}

fn activity_weekday_for_row(first_weekday: Weekday, row: usize) -> Weekday {
    weekday_from_monday_index((first_weekday.num_days_from_monday() as usize + row) % 7)
}

fn activity_weekday_row(first_weekday: Weekday, weekday: Weekday) -> usize {
    let first = first_weekday.num_days_from_monday() as usize;
    let day = weekday.num_days_from_monday() as usize;
    (7 + day - first) % 7
}

fn weekday_from_monday_index(index: usize) -> Weekday {
    match index % 7 {
        0 => Weekday::Mon,
        1 => Weekday::Tue,
        2 => Weekday::Wed,
        3 => Weekday::Thu,
        4 => Weekday::Fri,
        5 => Weekday::Sat,
        _ => Weekday::Sun,
    }
}

fn write_activity_cell(
    buf: &mut ratatui::buffer::Buffer,
    x: u16,
    y: u16,
    width: u16,
    level: usize,
    accent_color: Color,
) {
    let style = if level > 0 {
        Style::default().bg(ACTIVITY_BASE_COLORS
            .get(level.saturating_sub(1))
            .copied()
            .unwrap_or(accent_color))
    } else {
        Style::default()
    };
    for dx in 0..width {
        if let Some(cell) = buf.cell_mut((x.saturating_add(dx), y)) {
            cell.set_char(' ').set_style(style);
        }
    }
}

fn write_text(
    buf: &mut ratatui::buffer::Buffer,
    x: u16,
    y: u16,
    max_width: u16,
    text: &str,
    style: Style,
) {
    if max_width == 0 {
        return;
    }
    for (idx, ch) in text.chars().take(max_width as usize).enumerate() {
        if let Some(cell) = buf.cell_mut((x.saturating_add(idx as u16), y)) {
            cell.set_char(ch).set_style(style);
        }
    }
}

fn render_usage_controls(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    reset_summary: Option<&str>,
    reset_button: Option<&LimitResetButtonView>,
) -> Option<WeeklyPaceHover> {
    // The row under the controls has the reset summary at the left and the
    // color swatches at the right; the summary wraps in what they leave.
    let row_width = area.width.saturating_sub(2);
    let reserve = theme_swatches_reserve(row_width);
    let reset_height = reset_summary_height(
        reset_summary,
        row_width.saturating_sub(reserve),
        reset_button.map(LimitResetButtonView::width),
    )
    .max(CONTROLS_SECOND_ROW_HEIGHT);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(reset_height)])
        .split(area);

    let workspace_label = state
        .workspace_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "All workspaces".to_string());

    let tokens = pill("TOKENS", state.metric == UsageMetric::Tokens);
    let time = pill("TIME", state.metric == UsageMetric::Time);
    let runs = pill("RUNS", state.metric == UsageMetric::Runs);
    let day = pill("DAY", state.range == ChartRange::Day);
    let week = pill("WEEK", state.range == ChartRange::Week);
    let month = pill("MONTH", state.range == ChartRange::Month);
    let vert = pill("VERT", state.orientation == ChartOrientation::Vertical);
    let horz = pill("HORZ", state.orientation == ChartOrientation::Horizontal);
    let local = pill("LOCAL", state.usage_zone == UsageZone::Local);
    let utc = pill("UTC", state.usage_zone == UsageZone::Utc);
    let classic = pill("CLASS", state.display_style == DisplayStyle::Classic);
    let system_compact = pill("SCOMP", state.display_style == DisplayStyle::SystemCompact);
    let system_full = pill("SFULL", state.display_style == DisplayStyle::SystemFull);

    render_flat_usage_controls(
        frame,
        chunks[0],
        state,
        &workspace_label,
        vec![
            tokens,
            time,
            runs,
            day,
            week,
            month,
            vert,
            horz,
            local,
            utc,
            classic,
            system_compact,
            system_full,
        ],
    );

    let second = inset_header_area(chunks[1]);
    if reserve > 0 {
        render_theme_swatches(
            frame,
            Rect {
                height: 1,
                ..second
            },
            state,
        );
    }
    let summary_area = Rect {
        width: second.width.saturating_sub(reserve),
        ..second
    };
    let button_area = reset_summary
        .and_then(|text| render_reset_summary(frame, summary_area, text, reset_button));
    let button = reset_button?;
    let button_area = button_area?;
    if button.clickable {
        state.ui_hit_targets.push(UiHitTarget {
            area: button_area,
            action: UiClickAction::PromptLimitReset,
        });
    }
    let mouse = state.mouse_position?;
    rect_contains(button_area, mouse).then(|| WeeklyPaceHover {
        mouse,
        text: button.tooltip.clone(),
    })
}

fn render_workspace_label(frame: &mut Frame<'_>, area: Rect, workspace_label: &str) {
    let left = Paragraph::new(Line::from(vec![
        Span::styled("WORKSPACE", Style::default().fg(Color::Gray)),
        Span::raw("  "),
        Span::styled(
            truncate_middle(workspace_label, 48),
            Style::default().add_modifier(Modifier::BOLD),
        ),
    ]));
    frame.render_widget(left, area);
}

fn render_flat_usage_controls(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    workspace_label: &str,
    pills: Vec<Span<'static>>,
) {
    let area = inset_header_area(area);
    let row = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(116)])
        .split(area);
    render_workspace_label(frame, row[0], workspace_label);

    register_right_aligned_targets(
        state,
        row[1],
        &[
            (" VIEW ", None),
            (
                " TOKENS ",
                Some(UiClickAction::SetMetric(UsageMetric::Tokens)),
            ),
            (" TIME ", Some(UiClickAction::SetMetric(UsageMetric::Time))),
            (" RUNS ", Some(UiClickAction::SetMetric(UsageMetric::Runs))),
            (" GRAPH ", None),
            (" DAY ", Some(UiClickAction::SetRange(ChartRange::Day))),
            (" WEEK ", Some(UiClickAction::SetRange(ChartRange::Week))),
            (" MONTH ", Some(UiClickAction::SetRange(ChartRange::Month))),
            (" BARS ", None),
            (
                " VERT ",
                Some(UiClickAction::SetOrientation(ChartOrientation::Vertical)),
            ),
            (
                " HORZ ",
                Some(UiClickAction::SetOrientation(ChartOrientation::Horizontal)),
            ),
            (" ZONE ", None),
            (
                " LOCAL ",
                Some(UiClickAction::SetUsageZone(UsageZone::Local)),
            ),
            (" UTC ", Some(UiClickAction::SetUsageZone(UsageZone::Utc))),
            (" STYLE ", None),
            (
                " CLASS ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::Classic)),
            ),
            (
                " SCOMP ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemCompact)),
            ),
            (
                " SFULL ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemFull)),
            ),
        ],
    );

    let accent_color = state.accent_text_color();
    let mut spans = vec![control_group_label("VIEW", accent_color)];
    spans.extend(pills[0..3].iter().cloned());
    spans.push(control_group_label("GRAPH", accent_color));
    spans.extend(pills[3..6].iter().cloned());
    spans.push(control_group_label("BARS", accent_color));
    spans.extend(pills[6..8].iter().cloned());
    spans.push(control_group_label("ZONE", accent_color));
    spans.extend(pills[8..10].iter().cloned());
    spans.push(control_group_label("STYLE", accent_color));
    spans.extend(pills[10..13].iter().cloned());
    frame.render_widget(
        Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
        row[1],
    );
}

fn control_group_label(label: &'static str, accent_color: Color) -> Span<'static> {
    Span::styled(
        format!(" {label} "),
        Style::default()
            .fg(Color::Black)
            .bg(accent_color)
            .add_modifier(Modifier::BOLD),
    )
}

fn render_history_style_controls(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let controls_area = crate::read::tui::history_style_controls_area(area);
    if controls_area.width == 0 {
        return;
    }
    use crate::read::catalog::ProjectViewMode;
    let mode = state.read_browser.project_mode();
    if controls_area.width >= 68 {
        let segments = [
            (" PROJECTS ", None),
            (
                " STRICT ",
                Some(UiClickAction::SetHistoryProjectMode(
                    ProjectViewMode::Strict,
                )),
            ),
            (
                " DEEP  ",
                Some(UiClickAction::SetHistoryProjectMode(ProjectViewMode::Deep)),
            ),
            (
                " FULL ",
                Some(UiClickAction::SetHistoryProjectMode(ProjectViewMode::Full)),
            ),
            (
                " CUSTOM ",
                Some(UiClickAction::SetHistoryProjectMode(
                    ProjectViewMode::Custom,
                )),
            ),
            (" ", None),
            (" STYLE ", None),
            (
                " CLASS ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::Classic)),
            ),
            (
                " SCOMP ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemCompact)),
            ),
            (
                " SFULL ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemFull)),
            ),
        ];
        let spans = vec![
            control_group_label("PROJECTS", state.accent_text_color()),
            pill("STRICT", mode == ProjectViewMode::Strict),
            pill("DEEP ", mode == ProjectViewMode::Deep),
            pill("FULL", mode == ProjectViewMode::Full),
            pill("CUSTOM", mode == ProjectViewMode::Custom),
            Span::raw(" "),
            control_group_label("STYLE", state.accent_text_color()),
            pill("CLASS", state.display_style == DisplayStyle::Classic),
            pill("SCOMP", state.display_style == DisplayStyle::SystemCompact),
            pill("SFULL", state.display_style == DisplayStyle::SystemFull),
        ];
        frame.render_widget(
            Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
            controls_area,
        );
        state
            .ui_hit_targets
            .extend(right_aligned_targets(controls_area, &segments));

        if mode == ProjectViewMode::Deep {
            let depth_area = crate::read::tui::history_depth_controls_area(area);
            let depth = format!(" {} ", state.read_browser.deep_depth());
            let depth_segments = [
                (" DEPTH ", Some(UiClickAction::HistoryDepthWheel)),
                (" - ", Some(UiClickAction::DecreaseHistoryDepth)),
                (depth.as_str(), Some(UiClickAction::HistoryDepthWheel)),
                (" + ", Some(UiClickAction::IncreaseHistoryDepth)),
            ];
            let depth_spans = vec![
                control_group_label("DEPTH", state.accent_text_color()),
                pill("-", false),
                pill(&state.read_browser.deep_depth().to_string(), true),
                pill("+", false),
            ];
            frame.render_widget(Paragraph::new(Line::from(depth_spans)), depth_area);
            state
                .ui_hit_targets
                .extend(right_aligned_targets(depth_area, &depth_segments));
        }
    } else {
        let segments = [
            ("  ", None),
            (" STYLE ", None),
            (
                " CLASS ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::Classic)),
            ),
            (
                " SCOMP ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemCompact)),
            ),
            (
                " SFULL ",
                Some(UiClickAction::SetDisplayStyle(DisplayStyle::SystemFull)),
            ),
        ];
        let spans = vec![
            Span::raw("  "),
            control_group_label("STYLE", state.accent_text_color()),
            pill("CLASS", state.display_style == DisplayStyle::Classic),
            pill("SCOMP", state.display_style == DisplayStyle::SystemCompact),
            pill("SFULL", state.display_style == DisplayStyle::SystemFull),
        ];
        frame.render_widget(
            Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
            controls_area,
        );
        state
            .ui_hit_targets
            .extend(right_aligned_targets(controls_area, &segments));
    }
}

#[derive(Debug)]
struct CardSpec {
    lines: Vec<String>,
    reserved_rows: u16,
}

// The LIMITS card paints its gauge after the text, then keeps the normal bottom spacer.
const LIMITS_CARD_RESERVED_ROWS: u16 = 1;

impl CardSpec {
    fn new(value: String, captions: Vec<String>) -> Self {
        Self::new_with_reserved_rows(value, captions, 0)
    }

    fn limits(value: String, captions: Vec<String>) -> Self {
        Self::new_with_reserved_rows(value, captions, LIMITS_CARD_RESERVED_ROWS)
    }

    fn new_with_reserved_rows(value: String, captions: Vec<String>, reserved_rows: u16) -> Self {
        let mut lines = Vec::with_capacity(1 + captions.len());
        lines.push(value);
        for caption in captions {
            if !caption.trim().is_empty() {
                lines.push(caption);
            }
        }
        Self {
            lines,
            reserved_rows,
        }
    }

    fn required_height(&self, card_width: u16) -> u16 {
        const CARD_VERTICAL_CHROME: u16 = 3;
        const CARD_BOTTOM_SPACER: u16 = 1;
        const CARD_MIN_HEIGHT: u16 = 6;
        let content_width = card_width.saturating_sub(5).max(1);
        let mut lines = 0_u16;
        for line in &self.lines {
            lines = lines.saturating_add(wrapped_line_count(line, content_width));
        }
        CARD_VERTICAL_CHROME
            .saturating_add(CARD_BOTTOM_SPACER)
            .saturating_add(lines)
            .saturating_add(self.reserved_rows)
            .max(CARD_MIN_HEIGHT)
    }
}

#[derive(Debug, Clone, Copy)]
struct UsageCardLayout {
    columns: usize,
    min_card_width: u16,
}

fn usage_card_layout(width: u16) -> UsageCardLayout {
    if width >= 180 {
        // The final two cards use 16% of the row, so use that width for safe measurement.
        UsageCardLayout {
            columns: 6,
            min_card_width: width.saturating_mul(16) / 100,
        }
    } else {
        // The smaller 3-card rows use 34% / 33% / 33%; measure against the narrowest card.
        UsageCardLayout {
            columns: 3,
            min_card_width: width.saturating_mul(33) / 100,
        }
    }
}

fn uses_compact_limit_lines(card_width: u16) -> bool {
    // Full reset labels need about 33 cells after the card's border and horizontal padding.
    card_width < 38
}

fn limits_card_content(state: &AppState, compact: bool) -> (String, Vec<String>) {
    limits_card_lines(&codex_limits_card_input(state), compact, state.formatter())
}

/// The value line and captions of a LIMITS card.
fn limits_card_lines(
    input: &LimitsCardInput,
    compact: bool,
    formatter: DisplayFormatter<'_>,
) -> (String, Vec<String>) {
    match input {
        LimitsCardInput::Message { head, detail } => (head.clone(), detail.clone()),
        LimitsCardInput::Loading => ("Loading...".to_string(), Vec::new()),
        LimitsCardInput::Limits {
            limits,
            credits_line,
            note,
        } => {
            let (value, caption1, caption2, caption3) =
                format_limits_compact_card_lines(limits, compact, formatter, credits_line.clone());
            let captions = [caption1, caption2, caption3, note.clone()]
                .into_iter()
                .flatten()
                .collect();
            (value, captions)
        }
    }
}

fn usage_card_specs(state: &AppState, panel: &UsagePanel, card_width: u16) -> Vec<CardSpec> {
    let formatter = state.formatter();
    let snapshot = panel.snapshot.as_deref();
    let totals = snapshot
        .map(|snapshot| snapshot.totals_view_for_zone(state.metric, formatter, state.usage_zone));
    let today = snapshot.and_then(|snapshot| snapshot.days_for_zone(state.usage_zone).last());
    let limits_card = || match panel.harness {
        Harness::Codex => {
            let (value, captions) =
                limits_card_content(state, uses_compact_limit_lines(card_width));
            CardSpec::limits(value, captions)
        }
        Harness::Claude => {
            let input = claude_limits_card_input(state, now_unix_secs());
            let (value, captions) =
                limits_card_lines(&input, uses_compact_limit_lines(card_width), formatter);
            CardSpec::limits(value, captions)
        }
        Harness::Antigravity | Harness::Grok => {
            let input = match panel.harness {
                Harness::Antigravity => antigravity_limits_card_input(state, now_unix_secs()),
                _ => no_limits_card_input(panel.harness),
            };
            let (value, captions) =
                limits_card_lines(&input, uses_compact_limit_lines(card_width), formatter);
            CardSpec::limits(value, captions)
        }
    };

    if let Some(pending) = snapshot.filter(|snapshot| snapshot.scan_pending_files > 0) {
        let progress = format!(
            "{} / {} files",
            formatter.format_usize(pending.scan_indexed_files),
            formatter.format_usize(pending.scan_total_files)
        );
        let mut cards = Vec::with_capacity(6);
        cards.push(limits_card());
        for _ in 0..5 {
            cards.push(CardSpec::new(
                "INDEXING".to_string(),
                vec![progress.clone(), "Please wait".to_string()],
            ));
        }
        return cards;
    }

    let today_value = today
        .map(|day| {
            format!(
                "{} tokens",
                format_tokens_overview(day.total_tokens, formatter)
            )
        })
        .unwrap_or_else(|| "--".to_string());
    let today_captions = vec![
        today
            .map(|day| cache_hit_rate_label(day.prompt_tokens(), day.cache_read_tokens, formatter))
            .unwrap_or_default(),
        today
            .map(|day| format!("Runs {}", format_count(day.agent_runs, formatter)))
            .unwrap_or_default(),
        today
            .map(|day| format!("Time {}", format_duration_words(day.agent_time_ms)))
            .unwrap_or_default(),
    ];

    let last7_runs = snapshot
        .map(|snapshot| {
            snapshot
                .last7_days_for_zone(state.usage_zone)
                .iter()
                .map(|day| day.agent_runs)
                .sum::<i64>()
        })
        .map(|runs| format!("Runs {}", format_count(runs, formatter)));
    let last30_runs = snapshot
        .map(|snapshot| {
            snapshot
                .days_for_zone(state.usage_zone)
                .iter()
                .map(|day| day.agent_runs)
                .sum::<i64>()
        })
        .map(|runs| format!("Runs {}", format_count(runs, formatter)));

    let mut cards = Vec::with_capacity(6);
    cards.push(limits_card());
    cards.push(CardSpec::new(today_value, today_captions));

    match state.metric {
        UsageMetric::Tokens => {
            let last7 = totals
                .as_ref()
                .map(|totals| totals.last7_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let avg = totals
                .as_ref()
                .map(|totals| totals.avg_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let last30 = totals
                .as_ref()
                .map(|totals| totals.last30_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let cache = totals
                .as_ref()
                .map(|totals| totals.cache_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let peak = totals
                .as_ref()
                .map(|totals| totals.peak_day_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let peak_sub = totals
                .as_ref()
                .map(|totals| totals.peak_sub_label.clone())
                .unwrap_or_default();
            let total = totals
                .as_ref()
                .map(|totals| totals.total_label.clone())
                .unwrap_or_else(|| "--".to_string());

            cards.push(CardSpec::new(
                last7,
                vec![
                    format!("Avg {avg} / day"),
                    last7_runs.clone().unwrap_or_default(),
                ],
            ));
            cards.push(CardSpec::new(
                last30,
                vec![format!("Total {total}"), last30_runs.unwrap_or_default()],
            ));
            cards.push(CardSpec::new(
                cache,
                vec!["Last 7 days".to_string(), last7_runs.unwrap_or_default()],
            ));
            cards.push(CardSpec::new(peak, vec![peak_sub]));
        }
        UsageMetric::Time => {
            let last7 = totals
                .as_ref()
                .map(|totals| totals.last7_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let avg = totals
                .as_ref()
                .map(|totals| totals.avg_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let last30 = totals
                .as_ref()
                .map(|totals| totals.last30_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let runs = totals
                .as_ref()
                .map(|totals| totals.runs_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let peak = totals
                .as_ref()
                .map(|totals| totals.peak_day_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let peak_sub = totals
                .as_ref()
                .map(|totals| totals.peak_sub_label.clone())
                .unwrap_or_default();
            let total = totals
                .as_ref()
                .map(|totals| totals.total_label.clone())
                .unwrap_or_else(|| "--".to_string());

            cards.push(CardSpec::new(
                last7,
                vec![format!("Avg {avg} / day"), last7_runs.unwrap_or_default()],
            ));
            cards.push(CardSpec::new(
                last30,
                vec![format!("Total {total}"), last30_runs.unwrap_or_default()],
            ));
            cards.push(CardSpec::new(runs, vec!["Last 7 days".to_string()]));
            cards.push(CardSpec::new(peak, vec![peak_sub]));
        }
        UsageMetric::Runs => {
            let last7 = totals
                .as_ref()
                .map(|totals| totals.last7_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let avg = totals
                .as_ref()
                .map(|totals| totals.avg_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let last30 = totals
                .as_ref()
                .map(|totals| totals.last30_primary_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let peak = totals
                .as_ref()
                .map(|totals| totals.peak_day_label.clone())
                .unwrap_or_else(|| "--".to_string());
            let peak_sub = totals
                .as_ref()
                .map(|totals| totals.peak_sub_label.clone())
                .unwrap_or_default();
            let avg30 = snapshot
                .filter(|snapshot| !snapshot.days_for_zone(state.usage_zone).is_empty())
                .map(|snapshot| {
                    let days = snapshot.days_for_zone(state.usage_zone);
                    let total_runs = days.iter().map(|day| day.agent_runs).sum::<i64>();
                    format_count(
                        (total_runs as f64 / days.len() as f64).round() as i64,
                        formatter,
                    )
                })
                .unwrap_or_else(|| "--".to_string());
            let tokens7 = snapshot
                .map(|snapshot| {
                    format!(
                        "Tokens {}",
                        format_tokens_compact(
                            snapshot.totals_for_zone(state.usage_zone).last7_days_tokens,
                            formatter,
                        )
                    )
                })
                .unwrap_or_else(|| "--".to_string());
            let tokens30 = snapshot
                .map(|snapshot| {
                    format!(
                        "Tokens {}",
                        format_tokens_compact(
                            snapshot
                                .totals_for_zone(state.usage_zone)
                                .last30_days_tokens,
                            formatter,
                        )
                    )
                })
                .unwrap_or_else(|| "--".to_string());
            let time7 = snapshot
                .map(|snapshot| {
                    let total_ms = snapshot
                        .last7_days_for_zone(state.usage_zone)
                        .iter()
                        .map(|day| day.agent_time_ms)
                        .sum::<i64>();
                    format_duration_compact(total_ms)
                })
                .unwrap_or_else(|| "--".to_string());

            cards.push(CardSpec::new(
                last7,
                vec![format!("Avg {avg} / day"), tokens7],
            ));
            cards.push(CardSpec::new(
                last30,
                vec![format!("Avg {avg30} / day"), tokens30],
            ));
            cards.push(CardSpec::new(time7, vec!["Last 7 days".to_string()]));
            cards.push(CardSpec::new(peak, vec![peak_sub]));
        }
    }

    cards
}

/// The heights of a panel's card rows. The harness in the same position on the
/// other page is measured too and the taller of the two is used, so the cards
/// are drawn at the same level on both pages and the screen does not jump when
/// the page is switched.
fn usage_card_row_heights(state: &AppState, panel: &UsagePanel, width: u16) -> Vec<u16> {
    let mut heights = own_card_row_heights(state, panel, width);
    let page = panel.harness.page();
    let position = page
        .harnesses()
        .iter()
        .position(|harness| *harness == panel.harness)
        .unwrap_or(0);
    let counterpart = page.other().harnesses()[position];
    let other = UsagePanel {
        harness: counterpart,
        snapshot: state.usage_snapshot(counterpart),
        label: panel.label.map(|_| harness_pill_label(counterpart)),
    };
    for (index, height) in own_card_row_heights(state, &other, width)
        .into_iter()
        .enumerate()
    {
        match heights.get_mut(index) {
            Some(own) => *own = (*own).max(height),
            None => heights.push(height),
        }
    }
    heights
}

fn own_card_row_heights(state: &AppState, panel: &UsagePanel, width: u16) -> Vec<u16> {
    let layout = panel_card_layout(panel, width);
    let card_width = layout.min_card_width.max(1);
    let cards = usage_card_specs(state, panel, card_width);
    let mut row_heights = Vec::with_capacity(cards.len().div_ceil(layout.columns));
    for row in cards.chunks(layout.columns) {
        row_heights.push(card_row_height(row, card_width));
    }
    row_heights
}

fn card_row_height(cards: &[CardSpec], card_width: u16) -> u16 {
    let mut height = 0_u16;
    for card in cards {
        height = height.max(card.required_height(card_width));
    }
    height
}

fn usage_cards_height(state: &AppState, panel: &UsagePanel, width: u16) -> u16 {
    let mut total = 0_u16;
    for height in usage_card_row_heights(state, panel, width) {
        total = total.saturating_add(height);
    }
    total
}

fn render_usage_cards(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    panel: &UsagePanel,
) -> Option<WeeklyPaceHover> {
    let mut weekly_hover: Option<WeeklyPaceHover> = None;
    let formatter = state.formatter();
    let today_now = match state.usage_zone {
        UsageZone::Local => Local::now().naive_local(),
        UsageZone::Utc => Utc::now().naive_utc(),
    };
    let today_title = today_card_title(formatter, today_now);
    let card_layout = panel_card_layout(panel, area.width);
    let row_heights = usage_card_row_heights(state, panel, area.width);
    let two_rows = row_heights.len() > 1;
    let (row1, row2) = if two_rows {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(row_heights[0]),
                Constraint::Length(row_heights[1]),
            ])
            .split(area);
        (Some(rows[0]), Some(rows[1]))
    } else {
        (Some(area), None)
    };

    let snapshot = panel.snapshot.as_deref();
    let totals =
        snapshot.map(|s| s.totals_view_for_zone(state.metric, formatter, state.usage_zone));
    let today = snapshot.and_then(|s| s.days_for_zone(state.usage_zone).last());

    if let Some(pending) = panel
        .snapshot
        .as_deref()
        .filter(|snapshot| snapshot.scan_pending_files > 0)
    {
        let progress = format!(
            "{} / {} files",
            formatter.format_usize(pending.scan_indexed_files),
            formatter.format_usize(pending.scan_total_files)
        );
        let aux_title = match state.metric {
            UsageMetric::Tokens => "CACHE_HIT_RATE",
            UsageMetric::Time => "RUNS",
            UsageMetric::Runs => "TIME",
        };
        let render_pending = |frame: &mut Frame<'_>, title: &str, target: Rect| {
            frame.render_widget(
                card(title, "INDEXING", Some(&progress), Some("Please wait")),
                target,
            );
        };
        if let Some(row1) = row1 {
            if row2.is_none() {
                let cards = six_card_columns(row1, panel);
                if let Some(hover) = render_panel_limits_card(
                    frame,
                    cards[0],
                    state,
                    panel,
                    uses_compact_limit_lines(card_layout.min_card_width),
                ) {
                    weekly_hover = Some(hover);
                };
                frame.render_widget(
                    card(
                        &today_title,
                        "INDEXING",
                        Some(&progress),
                        Some("Please wait"),
                    ),
                    cards[1],
                );
                for (title, target) in [
                    ("LAST_7_DAYS", cards[2]),
                    ("LAST_30_DAYS", cards[3]),
                    (aux_title, cards[4]),
                    ("PEAK_DAY", cards[5]),
                ] {
                    render_pending(frame, title, target);
                }
            } else {
                let top = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([
                        Constraint::Percentage(34),
                        Constraint::Percentage(33),
                        Constraint::Percentage(33),
                    ])
                    .split(row1);
                if let Some(hover) = render_panel_limits_card(
                    frame,
                    top[0],
                    state,
                    panel,
                    uses_compact_limit_lines(card_layout.min_card_width),
                ) {
                    weekly_hover = Some(hover);
                };
                frame.render_widget(
                    card(
                        &today_title,
                        "INDEXING",
                        Some(&progress),
                        Some("Please wait"),
                    ),
                    top[1],
                );
                render_pending(frame, "LAST_7_DAYS", top[2]);
            }
        }
        if let Some(row2) = row2 {
            let bottom = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Percentage(34),
                    Constraint::Percentage(33),
                    Constraint::Percentage(33),
                ])
                .split(row2);
            render_pending(frame, "LAST_30_DAYS", bottom[0]);
            render_pending(frame, aux_title, bottom[1]);
            render_pending(frame, "PEAK_DAY", bottom[2]);
        }
        return weekly_hover;
    }

    // TODAY card always shows Tokens / Hit Rate / Runs / Time.
    let today_value = today
        .map(|d| {
            format!(
                "{} tokens",
                format_tokens_overview(d.total_tokens, formatter)
            )
        })
        .unwrap_or_else(|| "--".to_string());
    let today_caption1 = today
        .map(|d| format!("Runs {}", format_count(d.agent_runs, formatter)))
        .unwrap_or_default();
    let today_caption2 = today
        .map(|d| format!("Time {}", format_duration_words(d.agent_time_ms)))
        .unwrap_or_default();

    let last7_runs_sum = snapshot
        .map(|s| {
            s.last7_days_for_zone(state.usage_zone)
                .iter()
                .map(|d| d.agent_runs)
                .sum::<i64>()
        })
        .unwrap_or(0);
    let last30_runs_sum = snapshot
        .map(|s| {
            s.days_for_zone(state.usage_zone)
                .iter()
                .map(|d| d.agent_runs)
                .sum::<i64>()
        })
        .unwrap_or(0);
    let last7_runs_caption = if snapshot.is_some() {
        Some(format!("Runs {}", format_count(last7_runs_sum, formatter)))
    } else {
        None
    };
    let last30_runs_caption = if snapshot.is_some() {
        Some(format!("Runs {}", format_count(last30_runs_sum, formatter)))
    } else {
        None
    };

    match state.metric {
        UsageMetric::Tokens => {
            let last7 = totals
                .as_ref()
                .map(|t| t.last7_primary_label.clone())
                .unwrap_or("--".into());
            let avg = totals
                .as_ref()
                .map(|t| t.avg_primary_label.clone())
                .unwrap_or("--".into());
            let last30 = totals
                .as_ref()
                .map(|t| t.last30_primary_label.clone())
                .unwrap_or("--".into());
            let cache = totals
                .as_ref()
                .map(|t| t.cache_label.clone())
                .unwrap_or("--".into());
            let peak = totals
                .as_ref()
                .map(|t| t.peak_day_label.clone())
                .unwrap_or("--".into());
            let peak_sub = totals
                .as_ref()
                .map(|t| t.peak_sub_label.clone())
                .unwrap_or("".into());
            let total = totals
                .as_ref()
                .map(|t| t.total_label.clone())
                .unwrap_or("--".into());

            if let Some(row1) = row1 {
                if row2.is_none() {
                    let cards = six_card_columns(row1, panel);
                    if let Some(hover) = render_panel_limits_card(
                        frame,
                        cards[0],
                        state,
                        panel,
                        uses_compact_limit_lines(card_layout.min_card_width),
                    ) {
                        weekly_hover = Some(hover);
                    };
                    render_today_card(
                        frame,
                        cards[1],
                        state,
                        panel,
                        &today_title,
                        &today_value,
                        Some(&today_caption1),
                        Some(&today_caption2),
                    );
                    let runs7 = last7_runs_caption.as_deref();
                    let runs30 = last30_runs_caption.as_deref();
                    frame.render_widget(
                        card(
                            "LAST_7_DAYS",
                            &last7,
                            Some(&format!("Avg {avg} / day")),
                            runs7,
                        ),
                        cards[2],
                    );
                    frame.render_widget(
                        card(
                            "LAST_30_DAYS",
                            &last30,
                            Some(&format!("Total {total}")),
                            runs30,
                        ),
                        cards[3],
                    );
                    frame.render_widget(
                        card("CACHE_HIT_RATE", &cache, Some("Last 7 days"), runs7),
                        cards[4],
                    );
                    frame.render_widget(card("PEAK_DAY", &peak, Some(&peak_sub), None), cards[5]);
                } else {
                    let top = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([
                            Constraint::Percentage(34),
                            Constraint::Percentage(33),
                            Constraint::Percentage(33),
                        ])
                        .split(row1);
                    if let Some(hover) = render_panel_limits_card(
                        frame,
                        top[0],
                        state,
                        panel,
                        uses_compact_limit_lines(card_layout.min_card_width),
                    ) {
                        weekly_hover = Some(hover);
                    };
                    let runs7 = last7_runs_caption.as_deref();
                    render_today_card(
                        frame,
                        top[1],
                        state,
                        panel,
                        &today_title,
                        &today_value,
                        Some(&today_caption1),
                        Some(&today_caption2),
                    );
                    frame.render_widget(
                        card(
                            "LAST_7_DAYS",
                            &last7,
                            Some(&format!("Avg {avg} / day")),
                            runs7,
                        ),
                        top[2],
                    );
                }
            }
            if let Some(row2) = row2 {
                let bottom = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([
                        Constraint::Percentage(34),
                        Constraint::Percentage(33),
                        Constraint::Percentage(33),
                    ])
                    .split(row2);
                let runs7 = last7_runs_caption.as_deref();
                let runs30 = last30_runs_caption.as_deref();
                frame.render_widget(
                    card(
                        "LAST_30_DAYS",
                        &last30,
                        Some(&format!("Total {total}")),
                        runs30,
                    ),
                    bottom[0],
                );
                frame.render_widget(
                    card("CACHE_HIT_RATE", &cache, Some("Last 7 days"), runs7),
                    bottom[1],
                );
                frame.render_widget(card("PEAK_DAY", &peak, Some(&peak_sub), None), bottom[2]);
            }
        }
        UsageMetric::Time => {
            let last7 = totals
                .as_ref()
                .map(|t| t.last7_primary_label.clone())
                .unwrap_or("--".into());
            let avg = totals
                .as_ref()
                .map(|t| t.avg_primary_label.clone())
                .unwrap_or("--".into());
            let last30 = totals
                .as_ref()
                .map(|t| t.last30_primary_label.clone())
                .unwrap_or("--".into());
            let runs = totals
                .as_ref()
                .map(|t| t.runs_label.clone())
                .unwrap_or("--".into());
            let peak = totals
                .as_ref()
                .map(|t| t.peak_day_label.clone())
                .unwrap_or("--".into());
            let peak_sub = totals
                .as_ref()
                .map(|t| t.peak_sub_label.clone())
                .unwrap_or("".into());
            let total = totals
                .as_ref()
                .map(|t| t.total_label.clone())
                .unwrap_or("--".into());

            if let Some(row1) = row1 {
                if row2.is_none() {
                    let cards = six_card_columns(row1, panel);
                    if let Some(hover) = render_panel_limits_card(
                        frame,
                        cards[0],
                        state,
                        panel,
                        uses_compact_limit_lines(card_layout.min_card_width),
                    ) {
                        weekly_hover = Some(hover);
                    };
                    render_today_card(
                        frame,
                        cards[1],
                        state,
                        panel,
                        &today_title,
                        &today_value,
                        Some(&today_caption1),
                        Some(&today_caption2),
                    );
                    let runs7 = last7_runs_caption.as_deref();
                    let runs30 = last30_runs_caption.as_deref();
                    frame.render_widget(
                        card(
                            "LAST_7_DAYS",
                            &last7,
                            Some(&format!("Avg {avg} / day")),
                            runs7,
                        ),
                        cards[2],
                    );
                    frame.render_widget(
                        card(
                            "LAST_30_DAYS",
                            &last30,
                            Some(&format!("Total {total}")),
                            runs30,
                        ),
                        cards[3],
                    );
                    frame.render_widget(card("RUNS", &runs, Some("Last 7 days"), None), cards[4]);
                    frame.render_widget(card("PEAK_DAY", &peak, Some(&peak_sub), None), cards[5]);
                } else {
                    let top = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([
                            Constraint::Percentage(34),
                            Constraint::Percentage(33),
                            Constraint::Percentage(33),
                        ])
                        .split(row1);
                    if let Some(hover) = render_panel_limits_card(
                        frame,
                        top[0],
                        state,
                        panel,
                        uses_compact_limit_lines(card_layout.min_card_width),
                    ) {
                        weekly_hover = Some(hover);
                    };
                    let runs7 = last7_runs_caption.as_deref();
                    render_today_card(
                        frame,
                        top[1],
                        state,
                        panel,
                        &today_title,
                        &today_value,
                        Some(&today_caption1),
                        Some(&today_caption2),
                    );
                    frame.render_widget(
                        card(
                            "LAST_7_DAYS",
                            &last7,
                            Some(&format!("Avg {avg} / day")),
                            runs7,
                        ),
                        top[2],
                    );
                }
            }
            if let Some(row2) = row2 {
                let bottom = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([
                        Constraint::Percentage(34),
                        Constraint::Percentage(33),
                        Constraint::Percentage(33),
                    ])
                    .split(row2);
                let runs30 = last30_runs_caption.as_deref();
                frame.render_widget(
                    card(
                        "LAST_30_DAYS",
                        &last30,
                        Some(&format!("Total {total}")),
                        runs30,
                    ),
                    bottom[0],
                );
                frame.render_widget(card("RUNS", &runs, Some("Last 7 days"), None), bottom[1]);
                frame.render_widget(card("PEAK_DAY", &peak, Some(&peak_sub), None), bottom[2]);
            }
        }
        UsageMetric::Runs => {
            let last7 = totals
                .as_ref()
                .map(|t| t.last7_primary_label.clone())
                .unwrap_or("--".into());
            let avg = totals
                .as_ref()
                .map(|t| t.avg_primary_label.clone())
                .unwrap_or("--".into());
            let last30 = totals
                .as_ref()
                .map(|t| t.last30_primary_label.clone())
                .unwrap_or("--".into());
            let peak = totals
                .as_ref()
                .map(|t| t.peak_day_label.clone())
                .unwrap_or("--".into());
            let peak_sub = totals
                .as_ref()
                .map(|t| t.peak_sub_label.clone())
                .unwrap_or("".into());

            let avg30 = snapshot
                .map(|s| {
                    let days = s.days_for_zone(state.usage_zone);
                    if days.is_empty() {
                        0
                    } else {
                        let total_runs = days.iter().map(|d| d.agent_runs).sum::<i64>();
                        (total_runs as f64 / days.len() as f64).round() as i64
                    }
                })
                .unwrap_or(0);
            let avg30_label = if snapshot.is_some() {
                format_count(avg30, formatter)
            } else {
                "--".into()
            };

            let tokens7 = snapshot
                .map(|s| {
                    format!(
                        "Tokens {}",
                        format_tokens_compact(
                            s.totals_for_zone(state.usage_zone).last7_days_tokens,
                            formatter,
                        )
                    )
                })
                .unwrap_or_else(|| "--".into());
            let tokens30 = snapshot
                .map(|s| {
                    format!(
                        "Tokens {}",
                        format_tokens_compact(
                            s.totals_for_zone(state.usage_zone).last30_days_tokens,
                            formatter,
                        )
                    )
                })
                .unwrap_or_else(|| "--".into());
            let time7 = snapshot
                .map(|s| {
                    let ms = s
                        .last7_days_for_zone(state.usage_zone)
                        .iter()
                        .map(|d| d.agent_time_ms)
                        .sum::<i64>();
                    format_duration_compact(ms)
                })
                .unwrap_or_else(|| "--".into());

            if let Some(row1) = row1 {
                if row2.is_none() {
                    let cards = six_card_columns(row1, panel);
                    if let Some(hover) = render_panel_limits_card(
                        frame,
                        cards[0],
                        state,
                        panel,
                        uses_compact_limit_lines(card_layout.min_card_width),
                    ) {
                        weekly_hover = Some(hover);
                    };
                    render_today_card(
                        frame,
                        cards[1],
                        state,
                        panel,
                        &today_title,
                        &today_value,
                        Some(&today_caption1),
                        Some(&today_caption2),
                    );
                    frame.render_widget(
                        card(
                            "LAST_7_DAYS",
                            &last7,
                            Some(&format!("Avg {avg} / day")),
                            Some(&tokens7),
                        ),
                        cards[2],
                    );
                    frame.render_widget(
                        card(
                            "LAST_30_DAYS",
                            &last30,
                            Some(&format!("Avg {avg30_label} / day")),
                            Some(&tokens30),
                        ),
                        cards[3],
                    );
                    frame.render_widget(card("TIME", &time7, Some("Last 7 days"), None), cards[4]);
                    frame.render_widget(card("PEAK_DAY", &peak, Some(&peak_sub), None), cards[5]);
                } else {
                    let top = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([
                            Constraint::Percentage(34),
                            Constraint::Percentage(33),
                            Constraint::Percentage(33),
                        ])
                        .split(row1);
                    if let Some(hover) = render_panel_limits_card(
                        frame,
                        top[0],
                        state,
                        panel,
                        uses_compact_limit_lines(card_layout.min_card_width),
                    ) {
                        weekly_hover = Some(hover);
                    };
                    render_today_card(
                        frame,
                        top[1],
                        state,
                        panel,
                        &today_title,
                        &today_value,
                        Some(&today_caption1),
                        Some(&today_caption2),
                    );
                    frame.render_widget(
                        card(
                            "LAST_7_DAYS",
                            &last7,
                            Some(&format!("Avg {avg} / day")),
                            Some(&tokens7),
                        ),
                        top[2],
                    );
                }
            }
            if let Some(row2) = row2 {
                let bottom = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([
                        Constraint::Percentage(34),
                        Constraint::Percentage(33),
                        Constraint::Percentage(33),
                    ])
                    .split(row2);
                frame.render_widget(
                    card(
                        "LAST_30_DAYS",
                        &last30,
                        Some(&format!("Avg {avg30_label} / day")),
                        Some(&tokens30),
                    ),
                    bottom[0],
                );
                frame.render_widget(card("TIME", &time7, Some("Last 7 days"), None), bottom[1]);
                frame.render_widget(card("PEAK_DAY", &peak, Some(&peak_sub), None), bottom[2]);
            }
        }
    }
    weekly_hover
}

fn aggregate_usage_days(days: &[UsageDay], grouping: ChartRange) -> Vec<UsageDay> {
    let mut grouped = BTreeMap::<NaiveDate, UsageDay>::new();
    for day in days {
        let Ok(date) = NaiveDate::parse_from_str(&day.day, "%Y-%m-%d") else {
            continue;
        };
        let start = usage_period_start(date, grouping);
        let entry = grouped.entry(start).or_insert_with(|| UsageDay {
            day: start.format("%Y-%m-%d").to_string(),
            input_tokens: 0,
            cache_write_tokens: 0,
            cache_read_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            agent_time_ms: 0,
            agent_runs: 0,
        });
        entry.input_tokens = entry.input_tokens.saturating_add(day.input_tokens);
        entry.cache_write_tokens = entry
            .cache_write_tokens
            .saturating_add(day.cache_write_tokens);
        entry.cache_read_tokens = entry
            .cache_read_tokens
            .saturating_add(day.cache_read_tokens);
        entry.output_tokens = entry.output_tokens.saturating_add(day.output_tokens);
        entry.total_tokens = entry.total_tokens.saturating_add(day.total_tokens);
        entry.agent_time_ms = entry.agent_time_ms.saturating_add(day.agent_time_ms);
        entry.agent_runs = entry.agent_runs.saturating_add(day.agent_runs);
    }
    grouped.into_values().collect()
}

fn usage_period_start(date: NaiveDate, grouping: ChartRange) -> NaiveDate {
    match grouping {
        ChartRange::Day => date,
        ChartRange::Week => {
            date - ChronoDuration::days(date.weekday().num_days_from_monday() as i64)
        }
        ChartRange::Month => NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap_or(date),
    }
}

fn usage_period_end(start: NaiveDate, grouping: ChartRange) -> NaiveDate {
    match grouping {
        ChartRange::Day => start,
        ChartRange::Week => start + ChronoDuration::days(6),
        ChartRange::Month => {
            let (year, month) = if start.month() == 12 {
                (start.year().saturating_add(1), 1)
            } else {
                (start.year(), start.month() + 1)
            };
            NaiveDate::from_ymd_opt(year, month, 1)
                .map(|next| next - ChronoDuration::days(1))
                .unwrap_or(start)
        }
    }
}

fn format_usage_period_label(
    start: NaiveDate,
    grouping: ChartRange,
    formatter: DisplayFormatter<'_>,
    compact: bool,
) -> String {
    match grouping {
        ChartRange::Day if compact => format!("{:02}", start.day()),
        ChartRange::Day => {
            format_day_label_weekday_mmdd(&start.format("%Y-%m-%d").to_string(), formatter)
        }
        ChartRange::Week if compact => format!("W{:02}", start.iso_week().week()),
        ChartRange::Week => {
            let end = usage_period_end(start, grouping);
            let range = if start.month() == end.month() {
                format!(
                    "{} {}-{}",
                    formatter.abbreviated_month(start.month()),
                    start.day(),
                    end.day()
                )
            } else {
                format!(
                    "{} {}-{} {}",
                    formatter.abbreviated_month(start.month()),
                    start.day(),
                    formatter.abbreviated_month(end.month()),
                    end.day()
                )
            };
            format!("W{:02} ({range})", start.iso_week().week())
        }
        ChartRange::Month => format!(
            "{} {}",
            formatter.abbreviated_month(start.month()),
            start.year()
        ),
    }
}

fn format_usage_period_tooltip(
    start: NaiveDate,
    grouping: ChartRange,
    formatter: DisplayFormatter<'_>,
) -> String {
    if grouping == ChartRange::Day {
        formatter.format_full_date(start)
    } else {
        format!(
            "{} - {}",
            formatter.format_full_date(start),
            formatter.format_full_date(usage_period_end(start, grouping))
        )
    }
}

/// Chart inputs: the (aggregated) periods to draw, whether this chart may
/// reset the shared scroll position while its harness is still indexing, and
/// whether it is the selected chart of the combined view (the one the color
/// theme control edits). Side-by-side charts get the same periods and equal
/// widths, so they show the same days in the same rows.
struct UsageChartInput<'a> {
    days: &'a [UsageDay],
    owns_viewport: bool,
    selected: bool,
    /// The MODELS line of the harness, drawn as the last row inside the
    /// chart's border: it stays where it is while the periods scroll above
    /// it.
    models_footer: bool,
}

/// Rows a chart needs at least to keep a MODELS line inside it: the borders,
/// the top padding, two periods, and the line.
const CHART_MIN_HEIGHT_WITH_MODELS: u16 = 7;

fn render_usage_chart(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    panel: &UsagePanel,
    input: UsageChartInput<'_>,
) {
    let footer = input.models_footer && area.height >= CHART_MIN_HEIGHT_WITH_MODELS;
    render_usage_chart_body(frame, area, state, panel, input, u16::from(footer));
    if footer {
        // The last row inside the border, as wide as the chart's own rows.
        let inner = chart_inner_area(area);
        let strip = Rect {
            y: inner.y.saturating_add(inner.height).saturating_sub(1),
            height: 1,
            ..inner
        };
        render_top_models(frame, strip, state, panel);
    }
}

/// The area inside a chart's border and padding.
fn chart_inner_area(area: Rect) -> Rect {
    inset_with_border_and_padding(
        area,
        Padding {
            left: 2,
            right: 2,
            top: 1,
            bottom: 0,
        },
    )
}

fn render_usage_chart_body(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    panel: &UsagePanel,
    input: UsageChartInput<'_>,
    reserved_rows: u16,
) {
    // Note: We draw bars manually to control label placement and padding.
    let (accent_color, accent_bright_color) = state.harness_colors(panel.harness);
    let border_style = if input.selected {
        Style::default().fg(accent_bright_color)
    } else {
        Style::default()
    };
    let range_label = match state.range {
        ChartRange::Day => "Usage by day",
        ChartRange::Week => "Usage by ISO week",
        ChartRange::Month => "Usage by month",
    };
    // Inner area: account for borders and provide padding (top padding = 1 line);
    // the rows kept for the MODELS line are not part of it.
    let inner = chart_inner_area(area);
    let inner = Rect {
        height: inner.height.saturating_sub(reserved_rows),
        ..inner
    };

    if let Some(pending) = panel
        .snapshot
        .as_deref()
        .filter(|snapshot| snapshot.scan_pending_files > 0)
    {
        if input.owns_viewport {
            state.usage_period_offset = 0;
            state.usage_visible_periods = 0;
            state.usage_total_periods = 0;
            state.usage_scroll_area = Some(area);
        }
        let formatter = state.formatter();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .border_style(border_style)
            .title_top(
                Line::from(Span::styled(
                    format!(" {range_label} "),
                    Style::default().fg(Color::Gray),
                ))
                .left_aligned(),
            )
            .title_top(
                Line::from(Span::styled(
                    format!(
                        " INDEXING {} / {} ",
                        formatter.format_usize(pending.scan_indexed_files),
                        formatter.format_usize(pending.scan_total_files)
                    ),
                    Style::default().add_modifier(Modifier::BOLD),
                ))
                .right_aligned(),
            );
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(Text::from(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "INDEXING LOCAL SESSIONS",
                    Style::default().add_modifier(Modifier::BOLD),
                )),
                Line::from("Please wait. Values appear when the local snapshot is complete."),
            ]))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let all_days = input.days;
    let visible_capacity = match state.orientation {
        ChartOrientation::Vertical => vertical_bar_capacity(inner.width),
        ChartOrientation::Horizontal => {
            let bar_height = usage_horizontal_bar_height(all_days.len(), inner.height);
            usize::from((inner.height / bar_height).max(1))
        }
    };
    let scrollbar_axis = match state.orientation {
        ChartOrientation::Vertical => ChartScrollbarAxis::Horizontal,
        ChartOrientation::Horizontal => ChartScrollbarAxis::Vertical,
    };
    let (chart_inner, scrollbar_area) =
        reserve_chart_scrollbar(inner, scrollbar_axis, all_days.len() > visible_capacity);
    let (start, end) = update_usage_viewport(state, area, all_days.len(), visible_capacity);
    let days = &all_days[start..end];
    let formatter = state.formatter();
    let range_label = match panel.label {
        Some(label) => format!("{label} :: {range_label}"),
        None => range_label.to_string(),
    };
    let range_title = if all_days.len() == days.len() {
        range_label.clone()
    } else {
        format!(
            "{range_label} :: {}",
            viewport_label(all_days.len(), start, end, formatter)
        )
    };
    let inner = chart_inner;
    let mut labels: Vec<String> = Vec::with_capacity(days.len());
    let mut tooltip_labels: Vec<String> = Vec::with_capacity(days.len());
    let mut values: Vec<u64> = Vec::with_capacity(days.len());
    let mut token_rows: Vec<TokenColumns> = Vec::with_capacity(days.len());
    let token_column_count = token_column_count(panel.harness);
    for day in days {
        let date = NaiveDate::parse_from_str(&day.day, "%Y-%m-%d").ok();
        let label = date
            .map(|date| {
                format_usage_period_label(
                    date,
                    state.range,
                    formatter,
                    state.orientation == ChartOrientation::Vertical,
                )
            })
            .unwrap_or_else(|| day.day.clone());
        let tooltip = date
            .map(|date| format_usage_period_tooltip(date, state.range, formatter))
            .unwrap_or_else(|| day.day.clone());
        labels.push(label);
        tooltip_labels.push(tooltip);
    }
    for day in days {
        let value = match state.metric {
            UsageMetric::Tokens => day.total_tokens.max(0) as u64,
            UsageMetric::Time => (day.agent_time_ms.max(0) as u64) / 60_000,
            UsageMetric::Runs => day.agent_runs.max(0) as u64,
        };
        values.push(value);
        token_rows.push(usage_day_token_columns(day, panel.harness));
    }

    // The horizontal layout is known before the frame is drawn, so the token
    // heading can sit over the value columns.
    let left_title_end = area.x.saturating_add(1).saturating_add(
        u16::try_from(UnicodeWidthStr::width(range_label.as_str()).saturating_add(2))
            .unwrap_or(u16::MAX),
    );
    let horizontal_layout = if state.orientation == ChartOrientation::Horizontal {
        horizontal_chart_layout(
            inner,
            HorizontalChartRows {
                labels: &labels,
                values: &values,
                token_rows: &token_rows,
            },
            state.metric,
            panel.harness,
            left_title_end,
            formatter,
        )
    } else {
        None
    };
    let token_heading = horizontal_layout.and_then(|layout| layout.token_heading);
    let left_title = fitted_left_title(
        &range_title,
        &range_label,
        area,
        token_heading.map(|heading| token_heading_start(inner.right(), heading)),
    );
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(border_style)
        .title_top(
            Line::from(Span::styled(
                format!(" {left_title} "),
                Style::default().fg(Color::Gray),
            ))
            .left_aligned(),
        );
    // Only show TOKENS/TIME in horizontal mode, per request. Token columns
    // too narrow for their labels get the short heading as one title.
    if state.orientation == ChartOrientation::Horizontal && token_heading.is_none() {
        let metric_label = match state.metric {
            UsageMetric::Tokens => token_heading_text(panel.harness, true),
            UsageMetric::Time => "TIME".to_string(),
            UsageMetric::Runs => "RUNS".to_string(),
        };
        block = block.title_top(
            Line::from(Span::styled(
                format!(" {metric_label} "),
                Style::default().add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        );
    }
    frame.render_widget(block, area);
    if let Some(heading) = token_heading {
        render_token_heading(frame.buffer_mut(), area, inner.right(), heading);
    }

    if inner.height < 2 {
        return;
    }

    match state.orientation {
        ChartOrientation::Vertical => {
            if values.is_empty() || inner.width < 3 || inner.height < 3 {
                return;
            }

            // 1 line for labels at the bottom, remaining for bars.
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(2), Constraint::Length(1)])
                .split(inner);
            let bars_area = chunks[0];
            let labels_area = chunks[1];

            let (bar_width, bar_gap) = compute_bar_layout(bars_area, values.len() as u16);
            let bw = bar_width.max(1);

            let max_value = values.iter().copied().max().unwrap_or(0).max(1);
            let hovered_bar = hovered_vertical_bar_index(
                state.mouse_position,
                bars_area,
                bw,
                bar_gap,
                &values,
                max_value,
            );
            let hover_tooltip = hovered_bar.and_then(|index| {
                state.mouse_position.map(|mouse| {
                    (
                        mouse,
                        format_vertical_bar_tooltip(
                            &tooltip_labels[index],
                            values[index],
                            state.metric,
                            formatter,
                        ),
                    )
                })
            });
            let buf = frame.buffer_mut();

            // Bars are laid left-to-right.
            for (i, (label, value)) in labels.iter().zip(values.iter()).enumerate() {
                let x0 = bars_area
                    .x
                    .saturating_add((i as u16).saturating_mul(bw.saturating_add(bar_gap)));
                if x0 >= bars_area.x.saturating_add(bars_area.width) {
                    break;
                }
                let w = bw.min(
                    bars_area
                        .x
                        .saturating_add(bars_area.width)
                        .saturating_sub(x0),
                );
                if w == 0 {
                    break;
                }

                let bar_fill =
                    alternating_bar_fill(i, accent_color, accent_bright_color, state.bar_fill_mode);

                let ratio = (*value as f64) / (max_value as f64);
                let filled_h = ((bars_area.height as f64) * ratio.clamp(0.0, 1.0)).round() as u16;

                // Fill bar area with background for filled portion.
                let bottom_y = bars_area
                    .y
                    .saturating_add(bars_area.height)
                    .saturating_sub(1);
                let top_filled_y = bottom_y.saturating_sub(filled_h.saturating_sub(1));
                for yy in bars_area.y..bars_area.y.saturating_add(bars_area.height) {
                    for xx in x0..x0.saturating_add(w) {
                        if let Some(cell) = buf.cell_mut((xx, yy)) {
                            cell.set_char(' ');
                            if filled_h > 0 && yy >= top_filled_y {
                                cell.set_char(bar_fill.glyph).set_style(bar_fill.cell_style);
                            }
                        }
                    }
                }

                // Value text inside bar, one line above the bottom.
                if bars_area.height >= 3 && filled_h >= 2 {
                    let text_y = bottom_y.saturating_sub(1); // 1-line bottom space
                    let text = match state.metric {
                        UsageMetric::Tokens => format_vertical_token_value(*value, w, formatter),
                        UsageMetric::Time => {
                            let raw = format_minutes_hhmm(*value);
                            if raw.len() <= w as usize {
                                raw
                            } else if w >= 4 {
                                // fallback: compact minutes
                                format_compact_kmb(*value, w, formatter)
                            } else {
                                String::new()
                            }
                        }
                        UsageMetric::Runs => {
                            let raw = formatter.format_u64(*value);
                            if raw.len() <= w as usize {
                                raw
                            } else {
                                format_compact_kmb(*value, w, formatter)
                            }
                        }
                    };
                    let text = truncate_middle(&text, w as usize);
                    let start_x = x0.saturating_add((w.saturating_sub(text.len() as u16)) / 2);
                    for (j, ch) in text.chars().enumerate() {
                        if j as u16 >= w {
                            break;
                        }
                        if let Some(cell) = buf.cell_mut((start_x + j as u16, text_y)) {
                            cell.set_char(ch).set_style(bar_fill.value_style);
                        }
                    }
                }

                // Label under the bar (centered).
                let label_text = truncate_middle(label, w as usize);
                let label_start_x =
                    x0.saturating_add((w.saturating_sub(label_text.len() as u16)) / 2);
                for (j, ch) in label_text.chars().enumerate() {
                    if j as u16 >= w {
                        break;
                    }
                    if let Some(cell) = buf.cell_mut((label_start_x + j as u16, labels_area.y)) {
                        cell.set_char(ch)
                            .set_style(Style::default().fg(Color::Gray));
                    }
                }
            }

            if let Some((mouse, tooltip)) = hover_tooltip {
                render_chart_tooltip(frame, inner, mouse, &tooltip);
            }
        }
        ChartOrientation::Horizontal => {
            // Multi-line horizontal bars, values outside to the right; the
            // geometry comes from `horizontal_chart_layout`.
            let Some(HorizontalChartLayout {
                bar_h,
                start,
                label_w,
                bar_w,
                value_w,
                token_column_widths,
                ..
            }) = horizontal_layout
            else {
                return;
            };
            let value_gap = HORIZONTAL_VALUE_GAP;
            let visible_labels = &labels[start..];
            let visible_values = &values[start..];
            let visible_token_rows = &token_rows[start..];
            let max_value = visible_values.iter().copied().max().unwrap_or(0).max(1);

            let buf = frame.buffer_mut();

            for (idx, (label, value)) in
                visible_labels.iter().zip(visible_values.iter()).enumerate()
            {
                let y0 = inner.y.saturating_add((idx as u16).saturating_mul(bar_h));
                if y0 >= inner.y.saturating_add(inner.height) {
                    break;
                }
                let row_area = Rect {
                    x: inner.x,
                    y: y0,
                    width: inner.width,
                    height: bar_h.min(inner.y.saturating_add(inner.height).saturating_sub(y0)),
                };

                let label_area = Rect {
                    x: row_area.x,
                    y: row_area.y,
                    width: label_w.min(row_area.width),
                    height: row_area.height,
                };
                let bar_area = Rect {
                    x: row_area.x.saturating_add(label_area.width),
                    y: row_area.y,
                    width: bar_w.min(
                        row_area
                            .width
                            .saturating_sub(label_area.width)
                            .saturating_sub(value_gap)
                            .saturating_sub(value_w),
                    ),
                    height: row_area.height,
                };
                let value_area = Rect {
                    x: inner.x.saturating_add(inner.width).saturating_sub(value_w),
                    y: row_area.y,
                    width: value_w,
                    height: row_area.height,
                };

                // Center line for label/value.
                let mid_y = row_area.y.saturating_add(row_area.height / 2);

                // Render label on the middle line.
                let label_text = truncate_middle(label, label_area.width as usize);
                for (i, ch) in label_text.chars().enumerate() {
                    if i as u16 >= label_area.width {
                        break;
                    }
                    if let Some(cell) = buf.cell_mut((label_area.x + i as u16, mid_y)) {
                        cell.set_char(ch)
                            .set_style(Style::default().fg(Color::Gray));
                    }
                }

                // Fill bar background according to ratio.
                let ratio = (*value as f64) / (max_value as f64);
                let filled = ((bar_area.width as f64) * ratio.clamp(0.0, 1.0)).round() as u16;
                let bar_fill = alternating_bar_fill(
                    idx,
                    accent_color,
                    accent_bright_color,
                    state.bar_fill_mode,
                );
                for yy in bar_area.y..bar_area.y.saturating_add(bar_area.height) {
                    for xx in bar_area.x..bar_area.x.saturating_add(bar_area.width) {
                        if let Some(cell) = buf.cell_mut((xx, yy)) {
                            cell.set_char(' ');
                            if xx < bar_area.x.saturating_add(filled) {
                                cell.set_char(bar_fill.glyph).set_style(bar_fill.cell_style);
                            }
                        }
                    }
                }

                // Value outside the bar, on the middle line, with 1 leading space.
                let value_max_width = value_area.width;
                let value_text = if state.metric == UsageMetric::Tokens {
                    format_horizontal_token_columns(
                        visible_token_rows[idx],
                        token_column_count,
                        value_max_width,
                        token_column_widths,
                        formatter,
                    )
                } else {
                    format_horizontal_value(*value, None, state.metric, value_max_width, formatter)
                };
                // Right-align numeric values within the dedicated value column.
                let value_text_width =
                    u16::try_from(UnicodeWidthStr::width(value_text.as_str())).unwrap_or(u16::MAX);
                let start_x = value_area
                    .x
                    .saturating_add(value_area.width)
                    .saturating_sub(value_text_width);
                let mut cell_offset = 0u16;
                for ch in value_text.chars() {
                    if cell_offset >= value_area.width {
                        break;
                    }
                    if let Some(cell) = buf.cell_mut((start_x + cell_offset, mid_y)) {
                        cell.set_char(ch)
                            .set_style(Style::default().fg(Color::Gray));
                    }
                    cell_offset = cell_offset.saturating_add(
                        UnicodeWidthChar::width(ch)
                            .unwrap_or(0)
                            .min(u16::MAX as usize) as u16,
                    );
                }
            }
        }
    }
    if let Some(scrollbar_area) = scrollbar_area {
        render_chart_scrollbar(
            frame,
            scrollbar_area,
            scrollbar_axis,
            ChartScrollbarViewport {
                total: all_days.len(),
                visible: end.saturating_sub(start),
                offset_from_newest: state.usage_period_offset,
            },
            ChartScrollbarOwner::Usage,
            state,
        );
    }
}

/// Token values of one chart row: the first `count` of up to four columns.
type TokenColumns = [u64; 4];

/// Number of token columns a harness shows.
fn token_column_count(harness: Harness) -> usize {
    match harness {
        Harness::Codex => 3,
        Harness::Claude | Harness::Antigravity | Harness::Grok => 4,
    }
}

/// Labels of the token columns, in full or short form.
fn token_column_labels(harness: Harness, short: bool) -> [&'static str; 4] {
    match (harness, short) {
        (Harness::Codex, false) => ["INPUT", "NON-CACHED", "OUTPUT", ""],
        (Harness::Codex, true) => ["IN", "NC", "OUT", ""],
        (Harness::Claude | Harness::Antigravity | Harness::Grok, false) => {
            ["INPUT", "CACHE-WRITE", "CACHE-READ", "OUTPUT"]
        }
        (Harness::Claude | Harness::Antigravity | Harness::Grok, true) => ["IN", "CW", "CR", "OUT"],
    }
}

/// The token heading as one title, for columns too narrow for their labels.
fn token_heading_text(harness: Harness, short: bool) -> String {
    let labels = token_column_labels(harness, short);
    format!(
        "TOKENS ({})",
        labels[..token_column_count(harness)].join(" / ")
    )
}

/// Token column labels drawn in the chart's top border over their columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TokenHeading {
    /// " TOKENS: ", or a single space where the chart is too narrow for it.
    prefix: &'static str,
    labels: [&'static str; 4],
    widths: [usize; 4],
    count: usize,
}

/// Column where the token heading starts; it ends where the value columns end.
fn token_heading_start(value_right: u16, heading: TokenHeading) -> u16 {
    let width = heading
        .prefix
        .len()
        .saturating_add(heading.labels[0].len())
        .saturating_add(
            (1..heading.count)
                .map(|idx| heading.widths[idx].saturating_add(3))
                .sum::<usize>(),
        );
    value_right.saturating_sub(u16::try_from(width).unwrap_or(u16::MAX))
}

/// Draws the token heading in the chart's top border: each label is
/// right-aligned over its column like the values below, with the separators
/// in line.
fn render_token_heading(buf: &mut Buffer, area: Rect, value_right: u16, heading: TokenHeading) {
    let mut text = String::from(heading.prefix);
    text.push_str(heading.labels[0]);
    for idx in 1..heading.count {
        text.push_str(" / ");
        text.push_str(&right_align_token_cell(
            heading.labels[idx],
            heading.widths[idx],
        ));
    }
    // A space before the border resumes, unless the corner follows.
    if value_right < area.right().saturating_sub(1) {
        text.push(' ');
    }
    buf.set_string(
        token_heading_start(value_right, heading),
        area.y,
        text,
        Style::default().add_modifier(Modifier::BOLD),
    );
}

/// Rows of the horizontal chart: period labels, bar values, and token columns.
struct HorizontalChartRows<'a> {
    labels: &'a [String],
    values: &'a [u64],
    token_rows: &'a [TokenColumns],
}

/// Geometry of the horizontal chart.
#[derive(Debug, Clone, Copy)]
struct HorizontalChartLayout {
    bar_h: u16,
    /// First row that fits; the rows before it are not drawn.
    start: usize,
    label_w: u16,
    bar_w: u16,
    value_w: u16,
    token_column_widths: Option<[usize; 4]>,
    token_heading: Option<TokenHeading>,
}

/// Spaces between a bar and its value.
const HORIZONTAL_VALUE_GAP: u16 = 1;

/// Lays out the horizontal chart: the label is on the left, the bar in the
/// middle, and the value outside the bar after `HORIZONTAL_VALUE_GAP`.
/// `left_title_end` is where the essential part of the chart's left title
/// (harness and range) ends; the token heading prefers to leave it whole.
fn horizontal_chart_layout(
    inner: Rect,
    rows: HorizontalChartRows<'_>,
    metric: UsageMetric,
    harness: Harness,
    left_title_end: u16,
    formatter: DisplayFormatter<'_>,
) -> Option<HorizontalChartLayout> {
    // - Prefer bar height 5, else 3, else 1, depending on how many bars fit for the current range.
    // - If even height=1 can't fit all bars, show the most recent subset that fits.
    let count = rows.values.len();
    if count == 0 || inner.width < 10 || inner.height < 1 {
        return None;
    }

    // Decide bar height based on available space and selected range.
    let max_per_bar = inner.height / (count as u16).max(1);
    let preferred_h = if max_per_bar >= 5 {
        5
    } else if max_per_bar >= 4 {
        4
    } else if max_per_bar >= 3 {
        3
    } else {
        1
    };
    let bar_h = preferred_h.clamp(1, 5);

    let fit_bars = (inner.height / bar_h).max(1) as usize;
    let start = count.saturating_sub(fit_bars);

    let visible_labels = &rows.labels[start..];
    let visible_values = &rows.values[start..];
    let visible_token_rows = &rows.token_rows[start..];

    // Compute label column width based on label lengths (clamped).
    let mut max_label_len = 0usize;
    for l in visible_labels {
        max_label_len = max_label_len.max(l.len());
    }
    let label_w = (max_label_len as u16)
        .saturating_add(1)
        .min(inner.width.saturating_sub(12).max(4))
        .max(4);

    let value_gap = HORIZONTAL_VALUE_GAP;
    let min_bar_w: u16 = 10;

    let available = inner.width.saturating_sub(label_w);
    if available <= value_gap + 1 {
        return None;
    }

    // Reserve the space needed by independently aligned token columns, wide
    // enough for the full labels.
    let column_count = token_column_count(harness);
    let desired_value_w = if metric == UsageMetric::Tokens {
        horizontal_token_columns_widths(
            visible_token_rows,
            column_count,
            u16::MAX,
            token_column_labels(harness, false).map(str::len),
            formatter,
        )
        .map(|widths| {
            widths
                .iter()
                .sum::<usize>()
                .saturating_add(token_column_separators_width(column_count))
        })
        .unwrap_or(1)
    } else {
        let mut max_len = 0usize;
        for v in visible_values {
            let s = format_horizontal_value(*v, None, metric, u16::MAX, formatter);
            max_len = max_len.max(s.len());
        }
        max_len
    };
    let desired_value_w = if metric == UsageMetric::Tokens {
        (desired_value_w as u16).max(1)
    } else {
        (desired_value_w as u16).clamp(6, 32)
    };

    let mut value_w = desired_value_w.min(available.saturating_sub(value_gap).max(1));
    if available > min_bar_w.saturating_add(value_gap) {
        value_w = value_w.min(
            available
                .saturating_sub(value_gap)
                .saturating_sub(min_bar_w),
        );
    }
    // Keep at least 1 cell for the bar; if we're extremely cramped, shrink values.
    value_w = value_w.clamp(1, available.saturating_sub(value_gap).max(1));
    let bar_w = available
        .saturating_sub(value_gap)
        .saturating_sub(value_w)
        .max(1);
    let (token_column_widths, token_heading) = if metric == UsageMetric::Tokens {
        token_columns_with_heading(
            visible_token_rows,
            harness,
            value_w,
            inner.right(),
            left_title_end,
            formatter,
        )
    } else {
        (None, None)
    };

    Some(HorizontalChartLayout {
        bar_h,
        start,
        label_w,
        bar_w,
        value_w,
        token_column_widths,
        token_heading,
    })
}

/// Token column widths and the heading that fits over them. In order of
/// preference: full labels, short labels, short labels without the TOKENS
/// prefix; the first that fits its columns and leaves the left title whole
/// wins, else the smallest that fits its columns. Columns too narrow even
/// for the short labels get no aligned heading.
fn token_columns_with_heading(
    rows: &[TokenColumns],
    harness: Harness,
    value_w: u16,
    value_right: u16,
    left_title_end: u16,
    formatter: DisplayFormatter<'_>,
) -> (Option<[usize; 4]>, Option<TokenHeading>) {
    let count = token_column_count(harness);
    let mut smallest = None;
    for (short, prefix) in [(false, " TOKENS: "), (true, " TOKENS: "), (true, " ")] {
        let labels = token_column_labels(harness, short);
        let min_widths = labels.map(str::len);
        let Some(widths) =
            horizontal_token_columns_widths(rows, count, value_w, min_widths, formatter)
        else {
            continue;
        };
        if (0..count).any(|idx| widths[idx] < min_widths[idx]) {
            continue;
        }
        let heading = TokenHeading {
            prefix,
            labels,
            widths,
            count,
        };
        if token_heading_start(value_right, heading) > left_title_end {
            return (Some(widths), Some(heading));
        }
        smallest = Some((widths, heading));
    }
    match smallest {
        Some((widths, heading)) => (Some(widths), Some(heading)),
        None => (
            horizontal_token_columns_widths(rows, count, value_w, [0; 4], formatter),
            None,
        ),
    }
}

/// The chart's left title, shortened to end before the token heading: the
/// full title, else the harness and range without the viewport, else that
/// cut to fit.
fn fitted_left_title(
    full: &str,
    essential: &str,
    area: Rect,
    heading_start: Option<u16>,
) -> String {
    let Some(heading_start) = heading_start else {
        return full.to_string();
    };
    // The title is drawn as " {title} " after the corner, with one border
    // cell before the heading.
    let room = usize::from(heading_start.saturating_sub(area.x.saturating_add(2)));
    let fits = |title: &str| UnicodeWidthStr::width(title).saturating_add(2) <= room;
    if fits(full) {
        full.to_string()
    } else if fits(essential) {
        essential.to_string()
    } else {
        essential.chars().take(room.saturating_sub(2)).collect()
    }
}

fn token_column_separators_width(count: usize) -> usize {
    count.saturating_sub(1).saturating_mul(3)
}

/// Codex: all prompt input, the part not read from cache, and output.
/// Claude Code: all prompt input, cache writes, cache reads, and output.
fn usage_day_token_columns(day: &UsageDay, harness: Harness) -> TokenColumns {
    match harness {
        Harness::Codex => {
            let prompt = day.prompt_tokens();
            [
                prompt.max(0) as u64,
                prompt.saturating_sub(day.cache_read_tokens).max(0) as u64,
                day.total_tokens.saturating_sub(prompt).max(0) as u64,
                0,
            ]
        }
        // INPUT includes cache writes and reads, as Codex's does; the uncached
        // remainder is a few tokens per request.
        Harness::Claude | Harness::Antigravity | Harness::Grok => [
            day.prompt_tokens().max(0) as u64,
            day.cache_write_tokens.max(0) as u64,
            day.cache_read_tokens.max(0) as u64,
            day.output_tokens.max(0) as u64,
        ],
    }
}

fn hovered_vertical_bar_index(
    mouse_position: Option<(u16, u16)>,
    bars_area: Rect,
    bar_width: u16,
    bar_gap: u16,
    values: &[u64],
    max_value: u64,
) -> Option<usize> {
    let (mouse_x, mouse_y) = mouse_position?;
    let right = bars_area.x.saturating_add(bars_area.width);
    let bottom = bars_area.y.saturating_add(bars_area.height);
    if mouse_x < bars_area.x
        || mouse_x >= right
        || mouse_y < bars_area.y
        || mouse_y >= bottom
        || bar_width == 0
    {
        return None;
    }

    let stride = bar_width.saturating_add(bar_gap);
    if stride == 0 {
        return None;
    }
    let offset_x = mouse_x.saturating_sub(bars_area.x);
    let index = (offset_x / stride) as usize;
    let value = *values.get(index)?;
    let bar_x = bars_area
        .x
        .saturating_add((index as u16).saturating_mul(stride));
    let actual_width = bar_width.min(right.saturating_sub(bar_x));
    if mouse_x >= bar_x.saturating_add(actual_width) {
        return None;
    }

    let ratio = (value as f64) / (max_value.max(1) as f64);
    let filled_height = ((bars_area.height as f64) * ratio.clamp(0.0, 1.0)).round() as u16;
    if filled_height == 0 {
        return None;
    }
    let bottom_y = bottom.saturating_sub(1);
    let top_filled_y = bottom_y.saturating_sub(filled_height.saturating_sub(1));
    (mouse_y >= top_filled_y).then_some(index)
}

fn format_vertical_bar_tooltip(
    day: &str,
    value: u64,
    metric: UsageMetric,
    formatter: DisplayFormatter<'_>,
) -> String {
    let date = NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .map(|date| formatter.format_full_date(date))
        .unwrap_or_else(|_| day.to_string());
    let value = match metric {
        UsageMetric::Tokens => format!("{} tokens", formatter.format_u64(value)),
        UsageMetric::Time => format_duration_words(
            value.min((i64::MAX as u64) / 60_000).saturating_mul(60_000) as i64,
        ),
        UsageMetric::Runs => format!("{} runs", formatter.format_u64(value)),
    };
    format!("{date} | {value}")
}

fn render_chart_tooltip(frame: &mut Frame<'_>, bounds: Rect, mouse: (u16, u16), text: &str) {
    render_hover_tooltip(frame, bounds, mouse, text);
}

fn render_hover_tooltip(frame: &mut Frame<'_>, bounds: Rect, mouse: (u16, u16), text: &str) {
    render_hover_tooltip_with_horizontal_padding(frame, bounds, mouse, text, 0);
}

fn render_weekly_pace_tooltip(frame: &mut Frame<'_>, bounds: Rect, mouse: (u16, u16), text: &str) {
    render_hover_tooltip_with_horizontal_padding(frame, bounds, mouse, text, 1);
}

fn render_hover_tooltip_with_horizontal_padding(
    frame: &mut Frame<'_>,
    bounds: Rect,
    mouse: (u16, u16),
    text: &str,
    horizontal_padding: u16,
) {
    let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    if lines.is_empty() {
        return;
    }
    let content_width = lines
        .iter()
        .map(|line| UnicodeWidthStr::width(*line))
        .max()
        .unwrap_or(0)
        .min(u16::MAX as usize) as u16;
    let content_height = lines.len().min(u16::MAX as usize) as u16;
    let Some(area) = hover_tooltip_rect_with_horizontal_padding(
        bounds,
        mouse,
        content_width,
        content_height,
        horizontal_padding,
    ) else {
        return;
    };
    let inner_width = area
        .width
        .saturating_sub(2)
        .saturating_sub(horizontal_padding.saturating_mul(2))
        .max(1) as usize;
    let styled_lines: Vec<Line<'static>> = lines
        .into_iter()
        .map(|line| {
            Line::from(Span::styled(
                truncate_middle(line, inner_width),
                Style::default().add_modifier(Modifier::BOLD),
            ))
        })
        .collect();
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(Color::White))
        .padding(Padding {
            left: horizontal_padding,
            right: horizontal_padding,
            top: 0,
            bottom: 0,
        })
        .style(Style::default().bg(Color::Black));
    let alignment = if content_height <= 1 {
        Alignment::Center
    } else {
        Alignment::Left
    };
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(Text::from(styled_lines))
            .alignment(alignment)
            .block(block),
        area,
    );
}

#[cfg(test)]
fn chart_tooltip_rect(bounds: Rect, mouse: (u16, u16), content_width: u16) -> Option<Rect> {
    hover_tooltip_rect_with_horizontal_padding(bounds, mouse, content_width, 1, 0)
}

fn hover_tooltip_rect_with_horizontal_padding(
    bounds: Rect,
    mouse: (u16, u16),
    content_width: u16,
    content_height: u16,
    horizontal_padding: u16,
) -> Option<Rect> {
    let horizontal_frame = 2u16.saturating_add(horizontal_padding.saturating_mul(2));
    let min_width = horizontal_frame.saturating_add(1);
    if bounds.width < min_width || bounds.height < 3 {
        return None;
    }
    let width = content_width
        .saturating_add(horizontal_frame)
        .clamp(min_width, bounds.width);
    let height = content_height.saturating_add(2).clamp(3, bounds.height);
    let right = bounds.x.saturating_add(bounds.width);
    let bottom = bounds.y.saturating_add(bounds.height);
    let max_x = right.saturating_sub(width);
    let max_y = bottom.saturating_sub(height);

    let preferred_x = if mouse.0.saturating_add(1).saturating_add(width) <= right {
        mouse.0.saturating_add(1)
    } else {
        mouse.0.saturating_sub(width)
    };
    let preferred_y = if mouse.1 >= bounds.y.saturating_add(height) {
        mouse.1.saturating_sub(height)
    } else {
        mouse.1.saturating_add(1)
    };

    Some(Rect::new(
        preferred_x.clamp(bounds.x, max_x),
        preferred_y.clamp(bounds.y, max_y),
        width,
        height,
    ))
}

fn format_vertical_token_value(
    value: u64,
    max_width: u16,
    formatter: DisplayFormatter<'_>,
) -> String {
    let preferred = match formatter.style() {
        DisplayStyle::Classic => value.to_string(),
        DisplayStyle::SystemCompact => format_tokens_compact(value as i64, formatter),
        DisplayStyle::SystemFull => formatter.format_u64(value),
    };
    if preferred.len() <= max_width as usize {
        preferred
    } else {
        format_compact_kmb(value, max_width, formatter)
    }
}

fn format_day_label_weekday_mmdd(day: &str, formatter: DisplayFormatter<'_>) -> String {
    // Input: YYYY-MM-DD
    // Output: Mon 02/02
    let parsed = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok();
    let Some(date) = parsed else {
        return day.to_string();
    };
    formatter.format_chart_day(date)
}

fn format_horizontal_value(
    value: u64,
    out_of_cache_tokens: Option<u64>,
    metric: UsageMetric,
    max_width: u16,
    formatter: DisplayFormatter<'_>,
) -> String {
    if max_width == 0 {
        return String::new();
    }

    if metric == UsageMetric::Tokens {
        if let Some(out_of_cache) = out_of_cache_tokens {
            let compact = format!(
                "{} / {}",
                format_tokens_overview(value as i64, formatter),
                format_tokens_overview(out_of_cache as i64, formatter)
            );
            if compact.len() <= max_width as usize {
                return compact;
            }

            if formatter.style() == DisplayStyle::SystemFull {
                return compact;
            }

            let pair_width = max_width.saturating_sub(1);
            if pair_width >= 2 {
                let mut left_w = ((pair_width as usize * 2) / 3) as u16;
                left_w = left_w.clamp(1, pair_width.saturating_sub(1));
                let right_w = pair_width.saturating_sub(left_w);
                return format!(
                    "{} / {}",
                    format_compact_kmb(value, left_w, formatter),
                    format_compact_kmb(out_of_cache, right_w, formatter),
                );
            }
        }
    }

    let full = match metric {
        UsageMetric::Tokens => format_tokens_overview(value as i64, formatter),
        UsageMetric::Time => format_minutes_hhmm(value),
        UsageMetric::Runs => format_count(value as i64, formatter),
    };
    if full.len() <= max_width as usize {
        return full;
    }
    if metric == UsageMetric::Tokens && formatter.style() == DisplayStyle::SystemFull {
        return full;
    }

    // If we can't fit the full value, try compact with the same suffix.
    // (No suffix for horizontal values; the chart header indicates the unit.)

    // Final fallback: compact only.
    format_compact_kmb(value, max_width, formatter)
}

/// Widths of the token columns that fit in `max_width`: full values, else
/// compact ones, else an even split. Each column is at least its
/// `min_widths` entry (its heading label) unless only the even split fits.
fn horizontal_token_columns_widths(
    rows: &[TokenColumns],
    count: usize,
    max_width: u16,
    min_widths: [usize; 4],
    formatter: DisplayFormatter<'_>,
) -> Option<[usize; 4]> {
    let count = count.min(4);
    let separators = token_column_separators_width(count);
    let mut widths = [0usize; 4];
    widths[..count].copy_from_slice(&min_widths[..count]);
    for row in rows {
        for idx in 0..count {
            let formatted = format_tokens_overview(row[idx] as i64, formatter);
            widths[idx] = widths[idx].max(UnicodeWidthStr::width(formatted.as_str()));
        }
    }

    let full_width = widths.iter().sum::<usize>().saturating_add(separators);
    if full_width <= max_width as usize {
        return Some(widths);
    }
    if usize::from(max_width) < separators + count {
        return None;
    }

    let digits_width = usize::from(max_width).saturating_sub(separators);
    let mut compact_widths = [0usize; 4];
    compact_widths[..count].copy_from_slice(&min_widths[..count]);
    for row in rows {
        for idx in 0..count {
            let compact = format_compact_kmb(row[idx], 5, formatter);
            compact_widths[idx] = compact_widths[idx].max(UnicodeWidthStr::width(compact.as_str()));
        }
    }
    if compact_widths.iter().sum::<usize>() <= digits_width {
        return Some(compact_widths);
    }

    let base = digits_width / count;
    let remainder = digits_width % count;
    let mut even = [0usize; 4];
    for (idx, width) in even.iter_mut().enumerate().take(count) {
        *width = base + usize::from(idx < remainder);
    }
    Some(even)
}

fn format_horizontal_token_columns(
    row: TokenColumns,
    count: usize,
    max_width: u16,
    columns: Option<[usize; 4]>,
    formatter: DisplayFormatter<'_>,
) -> String {
    let Some(widths) = columns else {
        return "\u{2026}".to_string();
    };
    let mut value = String::new();
    for idx in 0..count.min(4) {
        if idx > 0 {
            value.push_str(" / ");
        }
        let cell = format_token_column_cell(row[idx], widths[idx], formatter);
        value.push_str(&right_align_token_cell(&cell, widths[idx]));
    }
    if UnicodeWidthStr::width(value.as_str()) <= max_width as usize {
        value
    } else {
        "\u{2026}".to_string()
    }
}

fn format_token_column_cell(value: u64, width: usize, formatter: DisplayFormatter<'_>) -> String {
    let full = format_tokens_overview(value as i64, formatter);
    if UnicodeWidthStr::width(full.as_str()) <= width {
        return full;
    }

    let compact = format_compact_kmb(value, width.min(u16::MAX as usize) as u16, formatter);
    let has_magnitude_suffix = compact.ends_with('K')
        || compact.ends_with('M')
        || compact.ends_with('B')
        || compact.ends_with('T');
    if value >= 1_000 && has_magnitude_suffix && UnicodeWidthStr::width(compact.as_str()) <= width {
        compact
    } else {
        "\u{2026}".to_string()
    }
}

fn right_align_token_cell(value: &str, width: usize) -> String {
    let padding = width.saturating_sub(UnicodeWidthStr::width(value));
    format!("{}{}", " ".repeat(padding), value)
}

fn format_duration_words(ms: i64) -> String {
    let mut secs = ms.max(0) / 1000;
    let hours = secs / 3600;
    secs %= 3600;
    let mins = secs / 60;

    if hours > 0 {
        let hour_label = if hours == 1 { "hour" } else { "hours" };
        if mins > 0 {
            format!("{hours} {hour_label} {mins} min")
        } else {
            format!("{hours} {hour_label}")
        }
    } else {
        format!("{mins} min")
    }
}

fn format_minutes_hhmm(total_minutes: u64) -> String {
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if hours > 99 {
        return "99:59".to_string();
    }
    format!("{:02}:{:02}", hours, minutes)
}

/// The strip shows every range of the top models switch from this width.
const TOP_MODELS_FULL_SWITCH_WIDTH: u16 = 96;

/// The models used in `range` on `harness`'s snapshot, largest first, at most
/// four, with their share of everything used in it. Built from the per-day
/// model series, so any range works and the other machines' usage in an
/// all-PCs snapshot is counted.
fn top_models_in_range(
    snapshot: &crate::usage::LocalUsageSnapshot,
    harness: Harness,
    zone: UsageZone,
    range: DayRange,
) -> Vec<crate::usage::LocalUsageModel> {
    let pairs = [(harness, snapshot)];
    let days = range_days(&pairs, zone, range);
    let first_day = match range {
        DayRange::AllTime => None,
        _ => days.first().map(String::as_str),
    };
    let models = models::models_in_range(&pairs, zone, first_day);
    let total: i64 = models.iter().map(|usage| usage.total.total()).sum();
    models
        .iter()
        .filter(|usage| usage.series.model != "unknown")
        .take(4)
        .map(|usage| {
            let tokens = usage.total.total();
            crate::usage::LocalUsageModel {
                model: usage.series.model.clone(),
                tokens,
                share_percent: if total > 0 {
                    ((tokens as f64) / (total as f64) * 1000.0).round() / 10.0
                } else {
                    0.0
                },
            }
        })
        .collect()
}

fn render_top_models(frame: &mut Frame<'_>, area: Rect, state: &mut AppState, panel: &UsagePanel) {
    let formatter = state.formatter();
    let snapshot = panel
        .snapshot
        .as_deref()
        .filter(|snapshot| snapshot.scan_pending_files == 0);
    let range = state.top_models_range;
    let models = snapshot
        .map(|s| top_models_in_range(s, panel.harness, state.usage_zone, range))
        .unwrap_or_default();

    let models_area = area;

    let accent = state.harness_themes.get(panel.harness).text_color();
    let mut spans: Vec<Span<'static>> = vec![control_group_label("MODELS", accent), Span::raw(" ")];
    // All the ranges when there is room, else the current one, which a click
    // replaces with the next.
    let options: Vec<(DayRange, DayRange)> = if area.width >= TOP_MODELS_FULL_SWITCH_WIDTH {
        DayRange::WITH_TODAY
            .iter()
            .map(|option| (*option, *option))
            .collect()
    } else {
        vec![(range, range.cycled_with_today())]
    };
    let mut next_x = models_area.x.saturating_add(
        u16::try_from(UnicodeWidthStr::width(spans[0].content.as_ref()) + 1).unwrap_or(u16::MAX),
    );
    let right = models_area.x.saturating_add(models_area.width);
    let mut switch_targets = Vec::new();
    for (shown, clicked) in options {
        let span = pill(shown.short_label(), shown == range);
        let width =
            u16::try_from(UnicodeWidthStr::width(span.content.as_ref())).unwrap_or(u16::MAX);
        if next_x.saturating_add(width) <= right {
            switch_targets.push(UiHitTarget {
                area: Rect::new(next_x, models_area.y, width, 1),
                action: UiClickAction::SetTopModelsRange(clicked),
            });
        }
        next_x = next_x.saturating_add(width);
        spans.push(span);
    }
    spans.push(Span::raw("  "));
    if models.is_empty() {
        if panel
            .snapshot
            .as_deref()
            .is_some_and(|snapshot| snapshot.scan_pending_files > 0)
        {
            spans.push(Span::raw("INDEXING... PLEASE WAIT"));
        } else {
            spans.push(Span::raw("--"));
        }
    } else {
        for (idx, m) in models.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::raw(" "));
            }
            spans.push(Span::styled(
                format!(
                    "{} {}%",
                    truncate_middle(&crate::usage::model_display_name(&m.model), 18),
                    formatter.format_one_decimal(m.share_percent)
                ),
                Style::default().add_modifier(Modifier::BOLD),
            ));
        }
    }
    state.ui_hit_targets.extend(switch_targets);
    frame.render_widget(Paragraph::new(Line::from(spans)), models_area);
}

/// Columns of the color theme control: the chart fill toggle (`#`) and a
/// swatch per theme.
fn theme_swatches_width() -> u16 {
    THEME_MODE_SELECTOR_WIDTH.saturating_add(
        u16::try_from(AccentTheme::ALL.len())
            .unwrap_or(u16::MAX)
            .saturating_mul(THEME_SWATCH_WIDTH),
    )
}

const THEME_MODE_SELECTOR_WIDTH: u16 = 2;
const THEME_SWATCH_WIDTH: u16 = 2;
/// Narrower than this, the controls row has no room for the swatches.
const THEME_SWATCHES_MIN_ROW_WIDTH: u16 = 80;

/// Columns the swatches take at the right end of a row `row_width` wide, with
/// a gap before them; 0 when the row is too narrow for them.
fn theme_swatches_reserve(row_width: u16) -> u16 {
    if row_width >= THEME_SWATCHES_MIN_ROW_WIDTH {
        theme_swatches_width().saturating_add(2)
    } else {
        0
    }
}

/// The color theme control of the USAGE screen: the chart fill toggle (`#`)
/// and a swatch per theme, which sets the theme of the selected harness.
/// Aligned to the right end of `area`.
fn render_theme_swatches(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let total = theme_swatches_width();
    if area.width < total || area.height == 0 {
        return;
    }
    let x = area.x.saturating_add(area.width - total);
    state.ui_hit_targets.push(UiHitTarget {
        area: Rect::new(x, area.y, 1, 1),
        action: UiClickAction::ToggleBarFillMode,
    });
    let accent = state.accent_text_color();
    let mode_style = match state.bar_fill_mode {
        BarFillMode::Semigraphic => Style::default().fg(accent).add_modifier(Modifier::BOLD),
        BarFillMode::DualColorBackground => Style::default()
            .fg(Color::White)
            .bg(accent)
            .add_modifier(Modifier::BOLD),
    };
    let mut spans = vec![Span::styled("#", mode_style), Span::raw(" ")];
    for (index, theme) in AccentTheme::ALL.iter().copied().enumerate() {
        let swatch_x = x
            .saturating_add(THEME_MODE_SELECTOR_WIDTH)
            .saturating_add((index as u16).saturating_mul(THEME_SWATCH_WIDTH));
        state.ui_hit_targets.push(UiHitTarget {
            area: Rect::new(swatch_x, area.y, THEME_SWATCH_WIDTH, 1),
            action: UiClickAction::SetAccentTheme(theme),
        });
        let (accent_color, accent_bright_color) = theme.colors();
        spans.push(Span::styled(" ", Style::default().bg(accent_color)));
        spans.push(Span::styled(" ", Style::default().bg(accent_bright_color)));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect::new(x, area.y, total, 1),
    );
}

fn render_help_overlay(frame: &mut Frame<'_>, area: Rect, screen: ActiveScreen, sync: bool) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 2,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(
            " Help ",
            Style::default().add_modifier(Modifier::BOLD),
        ));

    let text = match screen {
        ActiveScreen::Usage => Text::from(vec![
            Line::from("Keys:"),
            Line::from("  h    - switch view (Combined/Codex/Claude)"),
            Line::from("  x    - select Codex/Claude (or click its chart or cards)"),
            Line::from("  Tab  - toggle statistic (Tokens/Time/Runs)"),
            Line::from("  g/w  - group by day/ISO week/month"),
            Line::from("  d    - top models of today/7 days/30 days/all time"),
            Line::from("  f    - toggle layout (Horz/Vert)"),
            Line::from("  z/F6 - toggle calendar zone (Local/UTC)"),
            Line::from("  Wheel/arrows/PgUp/PgDn/Home/End - scroll periods"),
            Line::from("  n    - cycle display style (Classic/System Compact/Full)"),
            Line::from("  c    - cycle its color theme; click # to toggle chart fill"),
            Line::from("  Mouse - click tabs/controls/format/quit"),
            Line::from("  r/F5 - refresh usage + limits"),
            Line::from("  s/F2 - switch screen"),
            Line::from("  ?    - toggle help"),
            Line::from("  q    - quit (confirm)"),
        ]),
        ActiveScreen::Activity => Text::from(vec![
            Line::from("Keys:"),
            Line::from("  h    - switch view (Combined/Codex/Claude)"),
            Line::from("  Tab  - toggle statistic (Tokens/Time/Runs)"),
            Line::from("  +/=  - show more projects"),
            Line::from("  -    - show fewer projects"),
            Line::from("  Left/Right or wheel - scroll weeks"),
            Line::from("  PgUp/PgDn/Home/End - jump through weeks"),
            Line::from("  n    - cycle display style (Classic/System Compact/Full)"),
            Line::from("  c    - cycle color theme; click # to toggle chart fill"),
            Line::from("  Mouse - click tabs/view/projects/quit"),
            Line::from("  r/F5 - refresh usage + limits"),
            Line::from("  s/F2 - switch screen"),
            Line::from("  ?    - toggle help"),
            Line::from("  q    - quit (confirm)"),
        ]),
        ActiveScreen::ApiStat => Text::from(vec![
            Line::from("Keys:"),
            Line::from("  g    - group bars by day/week/month"),
            Line::from("  b    - toggle bars/heatmap"),
            Line::from("  f    - toggle vertical/horizontal bars"),
            Line::from("  Zone - UTC from the server"),
            Line::from("  Wheel/arrows/PgUp/PgDn/Home/End - scroll periods"),
            Line::from("  r/F5 - refresh Codex account statistics"),
            Line::from("  n    - cycle display style (Classic/System Compact/Full)"),
            Line::from("  c    - cycle color theme; click # to toggle chart fill"),
            Line::from("  Mouse - click tabs; hover a daily bar for its exact value"),
            Line::from("  s/F2 - switch screen"),
            Line::from("  ?    - toggle help"),
            Line::from("  q    - quit (confirm)"),
        ]),
        ActiveScreen::LimitResets => Text::from(vec![
            Line::from("Keys:"),
            Line::from("  r/F5 - refresh reset credits"),
            Line::from("  n    - cycle display style (Classic/System Compact/Full)"),
            Line::from("  c    - cycle color theme; click # to toggle chart fill"),
            Line::from("  Mouse - click tabs/quit"),
            Line::from("  s/F2 - switch screen"),
            Line::from("  ?    - toggle help"),
            Line::from("  q    - quit (confirm)"),
        ]),
        ActiveScreen::Models | ActiveScreen::Cost => Text::from(vec![
            Line::from("Keys:"),
            Line::from("  h    - switch view (Combined/Codex/Claude)"),
            Line::from("  d    - cycle dates (All time/7 days/30 days)"),
            Line::from("  Up/Down/wheel - select a project (COST)"),
            Line::from("  n    - cycle display style (Classic/System Compact/Full)"),
            Line::from("  c    - cycle the color theme"),
            Line::from("  Mouse - click tabs/controls/quit"),
            Line::from("  r/F5 - refresh usage + limits"),
            Line::from("  s/F2 - switch screen"),
            Line::from("  ?    - toggle help"),
            Line::from("  q    - quit (confirm)"),
        ]),
        ActiveScreen::Read => Text::from(vec![
            Line::from("Keys:"),
            Line::from("  n    - cycle display style (Classic/System Compact/Full)"),
            Line::from("  c    - cycle color theme; click # to toggle chart fill"),
            Line::from("  r/F5 - discover/refresh repositories (asks first)"),
            Line::from("  Mouse - click tabs/quit"),
            Line::from("  q    - quit (confirm)"),
        ]),
    };
    // Distributed mode adds the machine scope key, before the last lines.
    let mut text = text;
    if sync
        && matches!(
            screen,
            ActiveScreen::Usage
                | ActiveScreen::Models
                | ActiveScreen::Cost
                | ActiveScreen::Activity
                | ActiveScreen::Read
        )
    {
        let at = text.lines.len().saturating_sub(4).max(1);
        text.lines.insert(
            at,
            Line::from("  m    - show all PCs or this PC (distributed mode)"),
        );
    }
    // The popup fits the text: borders and padding take five columns and
    // three rows. Lines wrap only on a narrow terminal.
    let line_widths: Vec<usize> = text.lines.iter().map(Line::width).collect();
    let longest = line_widths.iter().copied().max().unwrap_or(0);
    let w = area.width.min(
        u16::try_from(longest.saturating_add(5))
            .unwrap_or(u16::MAX)
            .max(60),
    );
    let inner_width = usize::from(w.saturating_sub(5).max(1));
    let rows: usize = line_widths
        .iter()
        .map(|width| width.div_ceil(inner_width).max(1))
        .sum();
    let h = area
        .height
        .min(u16::try_from(rows.saturating_add(3)).unwrap_or(u16::MAX));
    let popup = centered_rect(w, h, area);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(text)
            .block(block)
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: true }),
        popup,
    );
}

fn render_no_sessions_overlay(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let w = area.width.min(74);
    let h = area.height.min(11);
    let popup = centered_rect(w, h, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 2,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(
            " Warning! ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));

    let project = state
        .workspace_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "--".to_string());

    let text = Text::from(vec![
        Line::from("No Codex session files were found for this project."),
        Line::from(Span::styled(
            truncate_middle(&project, 64),
            Style::default().fg(Color::Gray),
        )),
        Line::from(""),
        Line::from("Usage will stay empty until you run Codex in this repo."),
        Line::from("Continue anyway?"),
        Line::from(""),
        Line::from(Span::styled(
            "Press Enter/Y to continue. ESC/Q to quit",
            Style::default().fg(Color::Gray),
        )),
    ]);

    frame.render_widget(
        Paragraph::new(text)
            .block(block)
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: true }),
        popup,
    );
}

fn render_history_catalog_scan_confirmation(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
) {
    state.ui_hit_targets.clear();

    let desired_height =
        u16::try_from(state.history_project_roots.len().saturating_add(12)).unwrap_or(u16::MAX);
    let max_height = area.height.saturating_sub(2).max(8);
    let popup = centered_rect(area.width.min(92), desired_height.min(max_height), area);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .title(Span::styled(
                " Repository scan warning ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
        popup,
    );

    let mut lines = vec![
        Line::from(Span::styled(
            "llmon will scan these folders for Git repositories.",
            Style::default().fg(Color::Yellow),
        )),
        Line::from(Span::styled(
            "macOS may ask to access protected folders.",
            Style::default().fg(Color::Yellow),
        )),
        Line::from(Span::styled(
            "Continue only if you trust these folders.",
            Style::default().fg(Color::Yellow),
        )),
        Line::from(Span::styled(
            "Configured roots:",
            Style::default().add_modifier(Modifier::BOLD),
        )),
    ];
    for root in &state.history_project_roots {
        lines.push(Line::from(format!("- {}", root.display())));
    }
    lines.extend([
        Line::from(Span::styled(
            format!(
                "Search depth: {}; maximum folders: {}.",
                state.history_catalog_max_depth, state.history_catalog_max_directories
            ),
            Style::default().fg(Color::Gray),
        )),
        Line::from(Span::styled(
            "Enter/Y: scan. Esc/N: cancel.",
            Style::default().fg(Color::Gray),
        )),
    ]);

    let message_area = Rect::new(
        popup.x.saturating_add(2),
        popup.y.saturating_add(1),
        popup.width.saturating_sub(4),
        popup.height.saturating_sub(4),
    );
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: true }),
        message_area,
    );

    let buttons_area = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(popup.height.saturating_sub(2)),
        popup.width.saturating_sub(2),
        1,
    );
    let segments = [
        (" YES ", Some(UiClickAction::ConfirmHistoryCatalogScan)),
        ("   ", None),
        (" NO ", Some(UiClickAction::CancelHistoryCatalogScan)),
    ];
    state
        .ui_hit_targets
        .extend(centered_targets(buttons_area, &segments));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            pill("YES", false),
            Span::raw("   "),
            pill("NO", true),
        ]))
        .alignment(Alignment::Center),
        buttons_area,
    );
}

fn render_limit_reset_confirmation(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    state.ui_hit_targets.clear();

    let popup = centered_rect(area.width.min(58), area.height.min(11), area);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .title(Span::styled(
                " Use reset credit ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
        popup,
    );

    let message_area = Rect::new(
        popup.x.saturating_add(2),
        popup.y.saturating_add(2),
        popup.width.saturating_sub(4),
        popup.height.saturating_sub(5),
    );
    frame.render_widget(
        Paragraph::new(Text::from(vec![
            Line::from("Consume one reset credit and reset exhausted limits?"),
            Line::from(""),
            Line::from(Span::styled(
                "The RESET button will be locked for one hour.",
                Style::default().fg(Color::Gray),
            )),
            Line::from(Span::styled(
                "Y confirms; N/Esc cancels.",
                Style::default().fg(Color::Gray),
            )),
        ]))
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true }),
        message_area,
    );

    let buttons_area = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(popup.height.saturating_sub(2)),
        popup.width.saturating_sub(2),
        1,
    );
    let segments = [
        (" YES ", Some(UiClickAction::ConfirmLimitReset)),
        ("   ", None),
        (" NO ", Some(UiClickAction::CancelLimitReset)),
    ];
    state
        .ui_hit_targets
        .extend(centered_targets(buttons_area, &segments));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            pill("YES", state.limit_reset_confirm_yes_selected),
            Span::raw("   "),
            pill("NO", !state.limit_reset_confirm_yes_selected),
        ]))
        .alignment(Alignment::Center),
        buttons_area,
    );
}

fn render_quit_confirmation(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    state.ui_hit_targets.clear();

    let popup = centered_rect(area.width.min(39), area.height.min(10), area);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .title(Span::styled(
                " Quit ",
                Style::default().add_modifier(Modifier::BOLD),
            )),
        popup,
    );

    let message_area = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(2),
        popup.width.saturating_sub(2),
        3.min(popup.height.saturating_sub(3)),
    );
    frame.render_widget(
        Paragraph::new(Text::from(vec![
            Line::from("Are you sure you want to quit?"),
            Line::from(Span::styled(
                "Left/Right selects; Enter chooses",
                Style::default().fg(Color::Gray),
            )),
            Line::from(Span::styled(
                "Y yes; N/Esc no; Space toggles",
                Style::default().fg(Color::Gray),
            )),
        ]))
        .alignment(Alignment::Center),
        message_area,
    );

    let checkbox_area = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(6),
        popup.width.saturating_sub(2),
        1,
    );
    let checkbox_text = if state.quit_dont_ask_again {
        "[x] Don't show again"
    } else {
        "[ ] Don't show again"
    };
    state.ui_hit_targets.extend(centered_targets(
        checkbox_area,
        &[(checkbox_text, Some(UiClickAction::ToggleQuitDontAskAgain))],
    ));
    frame.render_widget(
        Paragraph::new(Line::from(checkbox_span(
            state.quit_dont_ask_again,
            Some("Don't show again"),
        )))
        .alignment(Alignment::Center),
        checkbox_area,
    );

    let buttons_area = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(popup.height.saturating_sub(2)),
        popup.width.saturating_sub(2),
        1,
    );
    let segments = [
        (" YES ", Some(UiClickAction::ConfirmQuit)),
        ("   ", None),
        (" NO ", Some(UiClickAction::CancelQuit)),
    ];
    state
        .ui_hit_targets
        .extend(centered_targets(buttons_area, &segments));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            pill("YES", state.quit_confirm_yes_selected),
            Span::raw("   "),
            pill("NO", !state.quit_confirm_yes_selected),
        ]))
        .alignment(Alignment::Center),
        buttons_area,
    );
}

fn render_quit_preference_confirmation(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    state.ui_hit_targets.clear();
    let disable_confirmation = state.quit_preference_prompt.unwrap_or(false);
    let (title, question, explanation) = if disable_confirmation {
        (
            " Exit confirmation ",
            "Disable exit confirmation?",
            "q and QUIT will exit immediately.",
        )
    } else {
        (
            " Exit confirmation ",
            "Enable exit confirmation?",
            "q and QUIT will ask before exiting.",
        )
    };

    let popup = centered_rect(area.width.min(43), area.height.min(8), area);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Plain)
            .title(Span::styled(
                title,
                Style::default().add_modifier(Modifier::BOLD),
            )),
        popup,
    );

    let message_area = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(2),
        popup.width.saturating_sub(2),
        2.min(popup.height.saturating_sub(3)),
    );
    frame.render_widget(
        Paragraph::new(Text::from(vec![
            Line::from(question),
            Line::from(Span::styled(explanation, Style::default().fg(Color::Gray))),
        ]))
        .alignment(Alignment::Center),
        message_area,
    );

    let buttons_area = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(popup.height.saturating_sub(2)),
        popup.width.saturating_sub(2),
        1,
    );
    let segments = [
        (
            " YES ",
            Some(UiClickAction::ConfirmQuitConfirmationPreference),
        ),
        ("   ", None),
        (
            " NO ",
            Some(UiClickAction::CancelQuitConfirmationPreference),
        ),
    ];
    state
        .ui_hit_targets
        .extend(centered_targets(buttons_area, &segments));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            pill("YES", false),
            Span::raw("   "),
            pill("NO", true),
        ]))
        .alignment(Alignment::Center),
        buttons_area,
    );
}

fn checkbox_span(checked: bool, label: Option<&str>) -> Span<'static> {
    let mark = if checked { "x" } else { " " };
    let text = match label {
        Some(label) => format!("[{mark}] {label}"),
        None => format!(" [{mark}] "),
    };
    let style = if checked {
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    Span::styled(text, style)
}

fn pill(label: &str, active: bool) -> Span<'static> {
    let style = if active {
        Style::default()
            .fg(Color::Black)
            .bg(Color::White)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    Span::styled(format!(" {label} "), style)
}

fn register_right_aligned_targets(
    state: &mut AppState,
    area: Rect,
    segments: &[(&str, Option<UiClickAction>)],
) {
    state
        .ui_hit_targets
        .extend(right_aligned_targets(area, segments));
}

fn right_aligned_targets(
    area: Rect,
    segments: &[(&str, Option<UiClickAction>)],
) -> Vec<UiHitTarget> {
    let total_width = segments.iter().fold(0_u16, |total, (text, _)| {
        total.saturating_add(UnicodeWidthStr::width(*text).min(u16::MAX as usize) as u16)
    });
    if total_width > area.width || area.height == 0 {
        return Vec::new();
    }

    let mut targets = Vec::new();
    let mut x = area.x.saturating_add(area.width - total_width);
    for (text, action) in segments {
        let width = UnicodeWidthStr::width(*text).min(u16::MAX as usize) as u16;
        if let Some(action) = action {
            if width > 0 {
                targets.push(UiHitTarget {
                    area: Rect {
                        x,
                        y: area.y,
                        width,
                        height: 1,
                    },
                    action: *action,
                });
            }
        }
        x = x.saturating_add(width);
    }
    targets
}

fn centered_targets(area: Rect, segments: &[(&str, Option<UiClickAction>)]) -> Vec<UiHitTarget> {
    let total_width = segments.iter().fold(0_u16, |total, (text, _)| {
        total.saturating_add(UnicodeWidthStr::width(*text).min(u16::MAX as usize) as u16)
    });
    if total_width > area.width || area.height == 0 {
        return Vec::new();
    }

    let mut targets = Vec::new();
    let mut x = area
        .x
        .saturating_add((area.width.saturating_sub(total_width)) / 2);
    for (text, action) in segments {
        let width = UnicodeWidthStr::width(*text).min(u16::MAX as usize) as u16;
        if let Some(action) = action {
            if width > 0 {
                targets.push(UiHitTarget {
                    area: Rect::new(x, area.y, width, 1),
                    action: *action,
                });
            }
        }
        x = x.saturating_add(width);
    }
    targets
}

fn card(
    title: &str,
    value: &str,
    caption1: Option<&str>,
    caption2: Option<&str>,
) -> Paragraph<'static> {
    card_with_captions(title, value, &[caption1, caption2])
}

#[allow(clippy::too_many_arguments)]
fn render_today_card(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    panel: &UsagePanel,
    title: &str,
    value: &str,
    caption1: Option<&str>,
    caption2: Option<&str>,
) {
    let today_hit_rate = panel
        .snapshot
        .as_deref()
        .and_then(|snapshot| snapshot.days_for_zone(state.usage_zone).last())
        .map(|day| {
            cache_hit_rate_label(
                day.prompt_tokens(),
                day.cache_read_tokens,
                state.formatter(),
            )
        });
    frame.render_widget(
        card_with_captions(
            title,
            value,
            &[today_hit_rate.as_deref(), caption1, caption2],
        ),
        area,
    );
}

fn today_card_title(formatter: DisplayFormatter<'_>, now: NaiveDateTime) -> String {
    format!(
        "TODAY_{}",
        formatter.format_session_datetime(now).replace(' ', "_")
    )
}

fn card_with_captions(title: &str, value: &str, captions: &[Option<&str>]) -> Paragraph<'static> {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 2,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(Color::Gray),
        ));

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        value.to_string(),
        Style::default().add_modifier(Modifier::BOLD),
    )));
    for caption in captions.iter().flatten() {
        if !caption.trim().is_empty() {
            lines.push(Line::from(Span::styled(
                caption.to_string(),
                Style::default().fg(Color::Gray),
            )));
        }
    }
    lines.push(Line::from(""));

    Paragraph::new(Text::from(lines))
        .block(block)
        .alignment(Alignment::Left)
        .wrap(Wrap { trim: true })
}

/// Rows `text` takes when it is word-wrapped to `width` columns the way
/// `Paragraph` with `Wrap { trim: true }` draws it: a run of spaces between
/// two words on a line keeps its width (the padded `Plan:     name` lines of
/// the cards), the spaces where a line breaks are dropped, and a word longer
/// than a row is split.
fn wrapped_line_count(text: &str, width: u16) -> u16 {
    let width = usize::from(width.max(1));
    let mut total = 0_u16;

    for logical_line in text.split('\n') {
        let mut line_width = 0_usize;
        let mut line_count = 0_u16;
        let mut chars = logical_line.chars().peekable();
        while chars.peek().is_some() {
            let mut gap = 0_usize;
            while let Some(c) = chars.peek().copied().filter(|c| c.is_whitespace()) {
                gap = gap.saturating_add(UnicodeWidthChar::width(c).unwrap_or(0));
                chars.next();
            }
            let mut word_width = 0_usize;
            while let Some(c) = chars.peek().copied().filter(|c| !c.is_whitespace()) {
                word_width = word_width.saturating_add(UnicodeWidthChar::width(c).unwrap_or(0));
                chars.next();
            }
            if word_width == 0 {
                continue;
            }
            if line_width == 0 {
                if word_width > width {
                    line_count = line_count.saturating_add(word_width.div_ceil(width) as u16);
                } else {
                    line_width = word_width;
                }
                continue;
            }

            if word_width > width || line_width.saturating_add(gap + word_width) > width {
                line_count = line_count.saturating_add(1);
                if word_width > width {
                    line_count = line_count.saturating_add(word_width.div_ceil(width) as u16);
                    line_width = 0;
                } else {
                    line_width = word_width;
                }
            } else {
                line_width = line_width.saturating_add(gap + word_width);
            }
        }
        if line_width > 0 || line_count == 0 {
            line_count = line_count.saturating_add(1);
        }
        total = total.saturating_add(line_count);
    }

    total.max(1)
}

fn reset_credit_expiration_label(
    expires_at: i64,
    formatter: DisplayFormatter<'_>,
) -> Option<String> {
    let ms = crate::providers::codex::rpc::normalize_epoch_millis(expires_at);
    let dt = Local.timestamp_millis_opt(ms).single()?;
    Some(formatter.format_reset_datetime(dt.naive_local()))
}

fn reset_summary_text(state: &AppState) -> Option<String> {
    reset_summary_for_limits(state.limits.as_ref()?, state.formatter())
}

fn reset_summary_for_limits(
    limits: &crate::providers::codex::rpc::AccountRateLimits,
    formatter: DisplayFormatter<'_>,
) -> Option<String> {
    let available = limits.reset_credits_available?;
    let mut text = format!("{} available", formatter.format_count(available));
    let earliest_expiry = limits
        .reset_credits
        .as_deref()
        .and_then(|credits| credits.iter().filter_map(|credit| credit.expires_at).min());
    if let Some(expiry) =
        earliest_expiry.and_then(|expires_at| reset_credit_expiration_label(expires_at, formatter))
    {
        text.push_str(" | earliest expires ");
        text.push_str(&expiry);
    }
    Some(text)
}

fn reset_summary_display_text(text: &str) -> String {
    format!("LIMIT RESETS: {text}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResetSummaryLayout {
    summary_area: Rect,
    button_area: Option<Rect>,
    height: u16,
}

fn reset_summary_layout(area: Rect, text: &str, button_width: Option<u16>) -> ResetSummaryLayout {
    if area.width == 0 || area.height == 0 {
        return ResetSummaryLayout {
            summary_area: Rect::new(area.x, area.y, 0, 0),
            button_area: None,
            height: 0,
        };
    }

    let display_text = reset_summary_display_text(text);
    let display_width =
        u16::try_from(UnicodeWidthStr::width(display_text.as_str())).unwrap_or(u16::MAX);
    let wrapped_height = wrapped_line_count(&display_text, area.width);
    let button_width = button_width.filter(|width| *width > 0);
    let button_fits_same_line = button_width.is_some_and(|width| {
        wrapped_height == 1 && display_width.saturating_add(width) <= area.width
    });

    if button_fits_same_line {
        let width = button_width.unwrap_or_default();
        return ResetSummaryLayout {
            summary_area: Rect::new(area.x, area.y, display_width, 1),
            button_area: Some(Rect::new(
                area.x.saturating_add(display_width),
                area.y,
                width,
                1,
            )),
            height: 2,
        };
    }

    let button_area = button_width
        .filter(|_| wrapped_height < area.height)
        .map(|width| {
            Rect::new(
                area.x,
                area.y.saturating_add(wrapped_height),
                width.min(area.width),
                1,
            )
        });
    ResetSummaryLayout {
        summary_area: Rect::new(area.x, area.y, area.width, wrapped_height.min(area.height)),
        button_area,
        height: wrapped_height
            .saturating_add(u16::from(button_area.is_some()))
            .saturating_add(1),
    }
}

fn reset_summary_height(summary: Option<&str>, width: u16, button_width: Option<u16>) -> u16 {
    summary
        .map(|text| {
            reset_summary_layout(Rect::new(0, 0, width, u16::MAX), text, button_width).height
        })
        .unwrap_or(0)
}

/// Rows under the controls line, at least: the swatches and the spacer after
/// them, which the reset summary shares (its text, then a spacer row).
const CONTROLS_SECOND_ROW_HEIGHT: u16 = 2;

/// The controls line, and under it the reset summary with the color swatches
/// at the right of its first row (always two rows at least, with or without
/// a summary).
fn usage_controls_height(summary: Option<&str>, width: u16, button_width: Option<u16>) -> u16 {
    let row_width = width.saturating_sub(2);
    1_u16.saturating_add(
        reset_summary_height(
            summary,
            row_width.saturating_sub(theme_swatches_reserve(row_width)),
            button_width,
        )
        .max(CONTROLS_SECOND_ROW_HEIGHT),
    )
}

fn activity_controls_height(summary: Option<&str>, width: u16) -> u16 {
    1_u16.saturating_add(reset_summary_height(summary, width.saturating_sub(2), None))
}

#[derive(Debug, Clone)]
struct LimitResetButtonView {
    label: String,
    style: Style,
    tooltip: String,
    clickable: bool,
}

impl LimitResetButtonView {
    fn width(&self) -> u16 {
        u16::try_from(UnicodeWidthStr::width(self.label.as_str())).unwrap_or(u16::MAX)
    }
}

fn limit_reset_button_view(state: &AppState) -> LimitResetButtonView {
    match state.limit_reset_button_state() {
        LimitResetButtonState::Enabled => LimitResetButtonView {
            label: " RESET ".to_string(),
            style: Style::default()
                .fg(Color::Black)
                .bg(Color::White)
                .add_modifier(Modifier::BOLD),
            tooltip: "Use one reset credit for exhausted limit windows.".to_string(),
            clickable: true,
        },
        LimitResetButtonState::Disabled => LimitResetButtonView {
            label: " RESET ".to_string(),
            style: Style::default().fg(Color::DarkGray),
            tooltip: state.limit_reset_disabled_reason().to_string(),
            clickable: false,
        },
        LimitResetButtonState::Cooldown(remaining_secs) => {
            let minutes = remaining_secs.div_ceil(60);
            let time = if minutes >= 60 {
                "1h".to_string()
            } else {
                format!("{minutes}m")
            };
            LimitResetButtonView {
                label: format!(" RESET {time} "),
                style: Style::default().fg(Color::Gray),
                tooltip: state
                    .limit_reset_error
                    .as_deref()
                    .or(state.limit_reset_notice.as_deref())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Reset cooldown active for about {time}.")),
                clickable: false,
            }
        }
        LimitResetButtonState::InFlight => LimitResetButtonView {
            label: " RESET... ".to_string(),
            style: Style::default()
                .fg(state.accent_text_color())
                .add_modifier(Modifier::BOLD),
            tooltip: state
                .limit_reset_error
                .as_deref()
                .or(state.limit_reset_notice.as_deref())
                .unwrap_or("Reset request is in progress.")
                .to_string(),
            clickable: false,
        },
    }
}

fn reset_summary_line(text: &str) -> Line<'static> {
    Line::from(Span::styled(
        reset_summary_display_text(text),
        Style::default().fg(Color::White),
    ))
}

fn render_reset_summary(
    frame: &mut Frame<'_>,
    area: Rect,
    text: &str,
    button: Option<&LimitResetButtonView>,
) -> Option<Rect> {
    let layout = reset_summary_layout(area, text, button.map(LimitResetButtonView::width));
    frame.render_widget(
        Paragraph::new(reset_summary_line(text)).wrap(Wrap { trim: true }),
        layout.summary_area,
    );
    if let (Some(button), Some(button_area)) = (button, layout.button_area) {
        frame.render_widget(Clear, button_area);
        frame.render_widget(
            Paragraph::new(Span::styled(button.label.clone(), button.style)),
            button_area,
        );
    }
    layout.button_area
}

fn render_limit_resets(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let summary = reset_summary_text(state);
    let summary_height =
        reset_summary_height(summary.as_deref(), area.width.saturating_sub(2), None);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(summary_height), Constraint::Min(0)])
        .split(area);

    if let Some(text) = summary.as_deref() {
        let _ = render_reset_summary(frame, inset_header_area(chunks[0]), text, None);
    }
    render_limit_reset_details(frame, chunks[1], state);
}

fn reset_credit_date_time_label(timestamp: i64, formatter: DisplayFormatter<'_>) -> Option<String> {
    let ms = crate::providers::codex::rpc::normalize_epoch_millis(timestamp);
    let dt = Local.timestamp_millis_opt(ms).single()?;
    if dt.date_naive() == Local::now().date_naive() {
        Some(format!("today {}", formatter.format_time(dt.naive_local())))
    } else {
        Some(formatter.format_reset_datetime(dt.naive_local()))
    }
}

fn render_limit_reset_details(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 2,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(
            " Available reset credits ",
            Style::default().fg(Color::Gray),
        ));

    let text = if !state.limits_enabled {
        let message = state
            .limits_error
            .as_deref()
            .or(state.limits_notice.as_deref())
            .unwrap_or("Limits unavailable.");
        Text::from(Line::from(Span::styled(
            message.to_string(),
            Style::default().fg(Color::Gray),
        )))
    } else {
        match state.limits.as_ref() {
            None => Text::from(Line::from(Span::styled(
                "Loading reset credits...",
                Style::default().fg(Color::Gray),
            ))),
            Some(limits) => match limits.reset_credits.as_deref() {
                None => Text::from(vec![
                    Line::from("Codex returned the reset-credit count but no individual details."),
                    Line::from(Span::styled(
                        "Refresh later to check whether expiration dates become available.",
                        Style::default().fg(Color::Gray),
                    )),
                ]),
                Some([]) => Text::from(Line::from(Span::styled(
                    "No reset credits are currently available.",
                    Style::default().fg(Color::Gray),
                ))),
                Some(credits) => {
                    reset_credit_details_text(credits, state.formatter(), state.accent_text_color())
                }
            },
        }
    };

    frame.render_widget(
        Paragraph::new(text)
            .block(block)
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn reset_credit_details_text(
    credits: &[crate::providers::codex::rpc::RateLimitResetCredit],
    formatter: DisplayFormatter<'_>,
    accent_color: Color,
) -> Text<'static> {
    let mut lines = Vec::with_capacity(credits.len().saturating_mul(4));
    for (index, credit) in credits.iter().enumerate() {
        if index > 0 {
            lines.push(Line::from(""));
        }
        let title = credit
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("Reset credit {}", index + 1));
        lines.push(Line::from(Span::styled(
            title,
            Style::default().add_modifier(Modifier::BOLD),
        )));

        let status = credit.status.as_deref().unwrap_or("Unknown");
        let expires = credit
            .expires_at
            .and_then(|timestamp| reset_credit_date_time_label(timestamp, formatter))
            .map(|value| format!("expires {value}"))
            .unwrap_or_else(|| "expiration unavailable".to_string());
        let granted = credit
            .granted_at
            .and_then(|timestamp| reset_credit_date_time_label(timestamp, formatter))
            .map(|value| format!("granted {value}"));
        let reset_type = credit.reset_type.as_deref();
        let mut metadata = format!("{status} | {expires}");
        if let Some(granted) = granted {
            metadata.push_str(" | ");
            metadata.push_str(&granted);
        }
        if let Some(reset_type) = reset_type {
            metadata.push_str(" | ");
            metadata.push_str(reset_type);
        }
        lines.push(Line::from(Span::styled(
            metadata,
            Style::default().fg(accent_color),
        )));

        if let Some(description) = credit
            .description
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            lines.push(Line::from(Span::styled(
                description.to_string(),
                Style::default().fg(Color::Gray),
            )));
        }
    }
    Text::from(lines)
}

fn format_window_label(window_duration_mins: f64) -> Option<String> {
    if !window_duration_mins.is_finite() {
        return None;
    }
    let mins = window_duration_mins.max(0.0);
    if mins < 1.0 {
        return None;
    }
    if mins >= 60.0 {
        Some(format!("{}h", (mins / 60.0).round() as i64))
    } else {
        Some(format!("{}m", mins.round() as i64))
    }
}

fn percent_left_value(used_percent: Option<f64>) -> String {
    let Some(used) = used_percent else {
        return "--%".to_string();
    };
    if !used.is_finite() {
        return "--%".to_string();
    }
    let left = (100.0 - used).clamp(0.0, 100.0);
    format!("{}%", left.round() as i64)
}

fn resets_label(resets_at: Option<i64>, formatter: DisplayFormatter<'_>) -> Option<String> {
    let raw = resets_at?;
    let ms = crate::providers::codex::rpc::normalize_epoch_millis(raw);
    let dt = Local.timestamp_millis_opt(ms).single()?;
    let today = Local::now().date_naive();
    let day = dt.date_naive();
    let time = formatter.format_time(dt.naive_local());
    if day == today {
        Some(format!("resets {time}"))
    } else {
        Some(format!(
            "resets {time}, {}",
            formatter.format_reset_date(day)
        ))
    }
}

fn reset_compact_label(resets_at: Option<i64>, formatter: DisplayFormatter<'_>) -> Option<String> {
    let raw = resets_at?;
    let ms = crate::providers::codex::rpc::normalize_epoch_millis(raw);
    let dt = Local.timestamp_millis_opt(ms).single()?;
    let today = Local::now().date_naive();
    if dt.date_naive() == today {
        Some(formatter.format_time(dt.naive_local()))
    } else {
        Some(formatter.format_reset_date(dt.date_naive()))
    }
}

fn format_limit_compact_line(
    label_with_colon: &str,
    window: Option<&crate::providers::codex::rpc::RateLimitWindow>,
    compact: bool,
    formatter: DisplayFormatter<'_>,
    used_and_left: bool,
) -> String {
    // Match requested alignment:
    // Weekly:   1% / 99% (resets 09:47, 10 Feb)
    // 5h limit: 30% / 70% (resets 20:43)
    // Model:    88% (resets 09:47, 10 Feb)
    const LABEL_W: usize = 10;
    let label = format!("{label_with_colon:<LABEL_W$}");
    let Some(w) = window else {
        return format!("{label}--");
    };
    let pct = if used_and_left {
        match w.used_percent.filter(|value| value.is_finite()) {
            Some(value) => {
                let used = value.clamp(0.0, 100.0).round();
                format!("{used:.0}% / {:.0}%", 100.0 - used)
            }
            None => "--% / --%".to_string(),
        }
    } else {
        percent_left_value(w.used_percent)
    };
    if compact {
        let label = label_with_colon
            .trim_end_matches(':')
            .strip_suffix(" limit")
            .unwrap_or(label_with_colon.trim_end_matches(':'));
        let reset = reset_compact_label(w.resets_at, formatter)
            .map(|value| format!(" | {value}"))
            .unwrap_or_default();
        return format!("{label}: {pct}{reset}");
    }
    let resets = resets_label(w.resets_at, formatter)
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();
    format!("{label}{pct}{resets}")
}

fn format_rolling_limit_lines(
    short_window: Option<&crate::providers::codex::rpc::RateLimitWindow>,
    weekly_window: Option<&crate::providers::codex::rpc::RateLimitWindow>,
    compact: bool,
    formatter: DisplayFormatter<'_>,
) -> (String, String) {
    let short_label = short_window
        .and_then(|w| w.window_duration_mins)
        .and_then(format_window_label)
        .map(|w| format!("{w} limit:"))
        .unwrap_or_else(|| "5h limit:".to_string());
    let weekly_label = if compact { "7d:" } else { "Weekly:" };

    // The weekly limit comes first (the card's value slot) and the short
    // window under it, for Codex and Claude alike. Newer Codex responses
    // often have no short window at all.
    let weekly = format_limit_compact_line(weekly_label, weekly_window, compact, formatter, true);
    let short = format_limit_compact_line(&short_label, short_window, compact, formatter, true);
    (weekly, short)
}

/// `credits_line` replaces the credits line built from `l.credits`.
fn format_limits_compact_card_lines(
    l: &crate::providers::codex::rpc::AccountRateLimits,
    compact: bool,
    formatter: DisplayFormatter<'_>,
    credits_line: Option<String>,
) -> (String, Option<String>, Option<String>, Option<String>) {
    let (short_window, weekly_window) = rolling_windows_for_limits(l);
    let (rolling_first, rolling_second) =
        format_rolling_limit_lines(short_window, weekly_window, compact, formatter);
    if let Some((monthly, used)) = format_individual_limit_compact_lines(l, compact, formatter) {
        // Without any rolling window (usage credits only) those lines would
        // both read "--".
        let rolling = short_window.is_some() || weekly_window.is_some();
        return (
            monthly,
            Some(used),
            rolling.then_some(rolling_first),
            rolling.then_some(rolling_second),
        );
    }

    if let Some(extra) = format_extra_bucket_compact_line(l, compact, formatter) {
        let credits = credits_line.clone().unwrap_or_else(|| {
            format_credits_compact_line(l, formatter).unwrap_or_else(|| "Credits:  --".to_string())
        });
        (
            rolling_first,
            Some(rolling_second),
            Some(extra),
            Some(credits),
        )
    } else {
        let credits = credits_line.clone().unwrap_or_else(|| {
            format_credits_compact_line(l, formatter).unwrap_or_else(|| "Credits:  --".to_string())
        });
        (rolling_first, Some(rolling_second), Some(credits), None)
    }
}

const WEEKLY_WINDOW_MINUTES: f64 = 6.0 * 24.0 * 60.0;

fn is_weekly_rolling_window(window: &crate::providers::codex::rpc::RateLimitWindow) -> bool {
    window
        .window_duration_mins
        .is_some_and(|minutes| minutes.is_finite() && minutes >= WEEKLY_WINDOW_MINUTES)
}

fn classify_rolling_windows<'a>(
    primary: Option<&'a crate::providers::codex::rpc::RateLimitWindow>,
    secondary: Option<&'a crate::providers::codex::rpc::RateLimitWindow>,
) -> (
    Option<&'a crate::providers::codex::rpc::RateLimitWindow>,
    Option<&'a crate::providers::codex::rpc::RateLimitWindow>,
) {
    let primary_is_weekly = primary.is_some_and(is_weekly_rolling_window);
    let secondary_is_weekly = secondary.is_some_and(is_weekly_rolling_window);

    if primary_is_weekly {
        return (secondary.filter(|_| !secondary_is_weekly), primary);
    }
    if secondary_is_weekly {
        return (primary.filter(|_| !primary_is_weekly), secondary);
    }

    // Older responses use primary/secondary position to mean short/weekly and
    // do not always include a usable duration. Preserve that shape unchanged.
    (primary, secondary)
}

fn rolling_windows_for_limits(
    l: &crate::providers::codex::rpc::AccountRateLimits,
) -> (
    Option<&crate::providers::codex::rpc::RateLimitWindow>,
    Option<&crate::providers::codex::rpc::RateLimitWindow>,
) {
    if l.primary.is_some() || l.secondary.is_some() {
        return classify_rolling_windows(l.primary.as_ref(), l.secondary.as_ref());
    }
    l.buckets
        .iter()
        .find(|bucket| bucket.primary.is_some() || bucket.secondary.is_some())
        .map(|bucket| classify_rolling_windows(bucket.primary.as_ref(), bucket.secondary.as_ref()))
        .unwrap_or((None, None))
}

/// Status for the current reset-anchored daily allowance within a weekly window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WeeklyPaceBand {
    /// fill < 50% of today's daily allowance
    Normal,
    /// fill >= 50% of today's daily allowance
    Yellow,
    /// fill >= 70% of today's daily allowance
    Orange,
    /// fill >= 90% of today's daily allowance
    Red,
}

const PACE_THRESHOLD_EPSILON: f64 = 1e-9;

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| {
            let secs = duration.as_secs();
            if secs > i64::MAX as u64 {
                i64::MAX
            } else {
                secs as i64
            }
        })
        .unwrap_or(0)
}

fn weekly_window_bounds_secs(
    window: &crate::providers::codex::rpc::RateLimitWindow,
) -> Option<(i64, i64, f64)> {
    let window_mins = window
        .window_duration_mins
        .filter(|value| value.is_finite() && *value > 0.0)?;
    let resets_at = window.resets_at?;
    let reset_ms = crate::providers::codex::rpc::normalize_epoch_millis(resets_at);
    let reset_secs = reset_ms.div_euclid(1000);
    // Prefer integer minutes when the API sends whole minutes (typical 10080).
    let window_secs = if window_mins.fract().abs() < f64::EPSILON {
        (window_mins as i64).saturating_mul(60).max(1)
    } else {
        (window_mins * 60.0).round().max(1.0) as i64
    };
    let start_secs = reset_secs.saturating_sub(window_secs);
    Some((start_secs, reset_secs, window_mins))
}

#[derive(Debug, Clone, Copy)]
struct WeeklyDailyPace {
    day_index: u64,
    total_days: u64,
    daily_limit_percent: f64,
    used_today_percent: f64,
    safe_today_percent: f64,
}

/// Estimate the current day's usage against one daily share of the weekly limit.
///
/// Unused shares from completed 24-hour periods remain available today. For
/// example, on day 3, using one daily share leaves 200% of today's share safe.
fn weekly_daily_pace(
    window: &crate::providers::codex::rpc::RateLimitWindow,
    now_unix_secs: i64,
) -> Option<WeeklyDailyPace> {
    let used_percent = window
        .used_percent
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0.0, 100.0))?;
    let (start_secs, reset_secs, window_mins) = weekly_window_bounds_secs(window)?;
    let total_days = (window_mins / (24.0 * 60.0)).ceil().max(1.0) as u64;
    let daily_limit_percent = 100.0 / total_days as f64;
    let now_clamped = now_unix_secs.clamp(start_secs, reset_secs);
    let elapsed_days = now_clamped
        .saturating_sub(start_secs)
        .div_euclid(24 * 60 * 60) as u64;
    let completed_days = elapsed_days.min(total_days.saturating_sub(1));
    let day_index = completed_days.saturating_add(1);
    let used_today_percent = used_percent - completed_days as f64 * daily_limit_percent;
    let safe_today_percent =
        ((daily_limit_percent - used_today_percent) / daily_limit_percent) * 100.0;

    Some(WeeklyDailyPace {
        day_index,
        total_days,
        daily_limit_percent,
        used_today_percent,
        safe_today_percent,
    })
}

/// Map weekly window + clock to a display band.
///
/// `fill%` is the current day's consumed share of its 100% daily allowance.
fn weekly_pace_band(
    window: &crate::providers::codex::rpc::RateLimitWindow,
    now_unix_secs: i64,
) -> WeeklyPaceBand {
    weekly_daily_pace(window, now_unix_secs)
        .map(weekly_daily_pace_band)
        .unwrap_or(WeeklyPaceBand::Normal)
}

fn weekly_daily_pace_band(pace: WeeklyDailyPace) -> WeeklyPaceBand {
    let daily_used_percent = (100.0 - pace.safe_today_percent).clamp(0.0, 100.0);
    let fill = daily_used_percent + PACE_THRESHOLD_EPSILON;
    if fill >= 90.0 {
        WeeklyPaceBand::Red
    } else if fill >= 70.0 {
        WeeklyPaceBand::Orange
    } else if fill >= 50.0 {
        WeeklyPaceBand::Yellow
    } else {
        WeeklyPaceBand::Normal
    }
}

fn weekly_daily_cap_percent(pace: WeeklyDailyPace) -> f64 {
    (pace.day_index as f64 * pace.daily_limit_percent).clamp(0.0, 100.0)
}

fn weekly_gauge_pacing(
    window: &crate::providers::codex::rpc::RateLimitWindow,
    now_unix_secs: i64,
) -> (Option<WeeklyPaceBand>, Option<f64>) {
    weekly_daily_pace(window, now_unix_secs)
        .map(|pace| {
            (
                Some(weekly_daily_pace_band(pace)),
                Some(weekly_daily_cap_percent(pace)),
            )
        })
        .unwrap_or((None, None))
}

fn style_weekly_limit_line(plain: &str, band: WeeklyPaceBand, emphasize: bool) -> Line<'static> {
    let style = match band {
        WeeklyPaceBand::Normal => {
            let mut style = Style::default().fg(Color::White);
            if emphasize {
                style = style.add_modifier(Modifier::BOLD);
            }
            style
        }
        WeeklyPaceBand::Yellow => Style::default().fg(Color::Yellow),
        WeeklyPaceBand::Orange => Style::default().fg(Color::White).bg(WEEKLY_PACE_ORANGE_BG),
        WeeklyPaceBand::Red => Style::default().fg(Color::White).bg(Color::Red),
    };
    Line::from(Span::styled(plain.to_string(), style))
}

fn weekly_pace_gauge_color(band: WeeklyPaceBand) -> Color {
    match band {
        WeeklyPaceBand::Normal => Color::White,
        WeeklyPaceBand::Yellow => Color::Yellow,
        WeeklyPaceBand::Orange => WEEKLY_PACE_ORANGE_BG,
        WeeklyPaceBand::Red => Color::Red,
    }
}

fn limits_line_for_slot(
    text: &str,
    weekly_plain: Option<&str>,
    band: WeeklyPaceBand,
    is_value: bool,
) -> Line<'static> {
    if weekly_plain == Some(text) {
        return style_weekly_limit_line(text, band, is_value);
    }
    if is_value {
        Line::from(Span::styled(
            text.to_string(),
            Style::default().add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled(
            text.to_string(),
            Style::default().fg(Color::Gray),
        ))
    }
}

#[derive(Debug, Clone)]
struct WeeklyPaceHover {
    mouse: (u16, u16),
    text: String,
}

/// Card chrome for `card_with_captions` (border 1 + pad top 1 / left 2).
const CARD_CONTENT_TOP: u16 = 2;
const CARD_CONTENT_LEFT: u16 = 3;
const CARD_CONTENT_RIGHT_PAD: u16 = 2;

fn card_content_line_rect(card_area: Rect, line_index: usize) -> Option<Rect> {
    if card_area.width < 6 || card_area.height < 4 {
        return None;
    }
    let y = card_area
        .y
        .saturating_add(CARD_CONTENT_TOP)
        .saturating_add(line_index as u16);
    let bottom = card_area
        .y
        .saturating_add(card_area.height)
        .saturating_sub(1);
    if y >= bottom {
        return None;
    }
    let x = card_area.x.saturating_add(CARD_CONTENT_LEFT);
    let width = card_area
        .width
        .saturating_sub(CARD_CONTENT_LEFT)
        .saturating_sub(CARD_CONTENT_RIGHT_PAD)
        .max(1);
    Some(Rect::new(x, y, width, 1))
}

const LIMIT_GAUGE_TRAILING_PAD: u16 = 1;

fn limit_gauge_line_rect(card_area: Rect, line_index: usize) -> Option<Rect> {
    let content = card_content_line_rect(card_area, line_index)?;
    let width = content.width.saturating_sub(LIMIT_GAUGE_TRAILING_PAD);
    (width > 0).then(|| Rect::new(content.x, content.y, width, content.height))
}

fn weekly_line_hit_rect(card_area: Rect, line_index: usize) -> Option<Rect> {
    card_content_line_rect(card_area, line_index)
}

fn gauge_divider_positions<const SEGMENTS: usize>(width: u16) -> Option<[u16; SEGMENTS]> {
    if SEGMENTS == 0 || usize::from(width) < SEGMENTS {
        return None;
    }

    let mut positions = [0_u16; SEGMENTS];
    for (segment, position) in positions.iter_mut().enumerate() {
        // Rounded cumulative fractions distribute remainder cells symmetrically.
        let numerator = ((segment + 1) as u32) * u32::from(width);
        *position = ((numerator + (SEGMENTS as u32 / 2)) / SEGMENTS as u32) as u16 - 1;
    }
    Some(positions)
}

fn gauge_filled_width(used_percent: Option<f64>, width: u16) -> u16 {
    let Some(used_percent) = used_percent.filter(|value| value.is_finite()) else {
        return 0;
    };
    ((used_percent.clamp(0.0, 100.0) * f64::from(width)) / 100.0).round() as u16
}

fn render_segmented_usage_gauge<const SEGMENTS: usize>(
    buffer: &mut Buffer,
    area: Rect,
    used_percent: Option<f64>,
    status_band: Option<WeeklyPaceBand>,
    marker_percent: Option<f64>,
) {
    if area.height == 0 {
        return;
    }
    let Some(dividers) = gauge_divider_positions::<SEGMENTS>(area.width) else {
        return;
    };

    let filled_width = gauge_filled_width(used_percent, area.width);
    let marker_width = marker_percent
        .filter(|value| value.is_finite())
        .map(|value| gauge_filled_width(Some(value), area.width));
    let marker =
        marker_width.map(|width| width.saturating_sub(1).min(area.width.saturating_sub(1)));
    let fill_color = status_band
        .map(weekly_pace_gauge_color)
        .unwrap_or(Color::White);
    let empty_divider_style = Style::default().fg(Color::DarkGray);
    let mut next_divider = 0_usize;

    for offset in 0..area.width {
        let is_divider = next_divider < dividers.len() && offset == dividers[next_divider];
        if is_divider {
            next_divider += 1;
        }
        let cell = &mut buffer[(area.x.saturating_add(offset), area.y)];
        cell.reset();
        if is_divider || marker == Some(offset) {
            if offset < filled_width {
                // Use a left-seven-eighths block for filled boundaries. It renders as
                // the colored portion with a narrow dark edge more consistently in
                // macOS Terminal than an inverted right-one-eighth block.
                cell.set_symbol(LIMIT_GAUGE_FILLED_DIVIDER)
                    .set_style(Style::default().fg(fill_color).bg(Color::Black));
            } else if marker == Some(offset) {
                cell.set_symbol(LIMIT_GAUGE_DIVIDER);
                cell.set_style(Style::default().fg(fill_color));
            } else {
                cell.set_symbol(LIMIT_GAUGE_DIVIDER);
                cell.set_style(empty_divider_style);
            }
        } else if offset < filled_width {
            cell.set_symbol(LIMIT_GAUGE_FILL)
                .set_style(Style::default().fg(fill_color));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum LimitUsageGauge {
    Weekly {
        used_percent: Option<f64>,
        status_band: Option<WeeklyPaceBand>,
        marker_percent: Option<f64>,
    },
    Monthly {
        used_percent: Option<f64>,
    },
}

fn limit_usage_gauge(
    limits: Option<&crate::providers::codex::rpc::AccountRateLimits>,
    now_unix_secs: i64,
) -> LimitUsageGauge {
    let Some(limits) = limits else {
        return LimitUsageGauge::Weekly {
            used_percent: None,
            status_band: None,
            marker_percent: None,
        };
    };
    let (_, top_level_weekly_window) =
        classify_rolling_windows(limits.primary.as_ref(), limits.secondary.as_ref());
    if let Some(window) = top_level_weekly_window
        .filter(|window| window.used_percent.is_some_and(|value| value.is_finite()))
    {
        let (status_band, marker_percent) = weekly_gauge_pacing(window, now_unix_secs);
        return LimitUsageGauge::Weekly {
            used_percent: window.used_percent,
            status_band,
            marker_percent,
        };
    }
    if let Some(monthly) = limits.individual_limit.as_ref() {
        let used_percent = monthly
            .remaining_percent
            .filter(|value| value.is_finite())
            .map(|remaining| 100.0 - remaining);
        return LimitUsageGauge::Monthly { used_percent };
    }

    let (short_window, weekly_window) = rolling_windows_for_limits(limits);
    let usable_weekly_window =
        weekly_window.filter(|window| window.used_percent.is_some_and(|value| value.is_finite()));
    if let Some(window) = usable_weekly_window {
        let (status_band, marker_percent) = weekly_gauge_pacing(window, now_unix_secs);
        return LimitUsageGauge::Weekly {
            used_percent: window.used_percent,
            status_band,
            marker_percent,
        };
    }
    let has_usable_short_window = short_window
        .is_some_and(|window| window.used_percent.is_some_and(|value| value.is_finite()));
    if !has_usable_short_window {
        if let Some(monthly) = individual_limit_for_limits(limits) {
            let used_percent = monthly
                .remaining_percent
                .filter(|value| value.is_finite())
                .map(|remaining| 100.0 - remaining);
            return LimitUsageGauge::Monthly { used_percent };
        }
    }
    LimitUsageGauge::Weekly {
        used_percent: None,
        status_band: None,
        marker_percent: None,
    }
}

fn render_limit_usage_gauge(buffer: &mut Buffer, area: Rect, gauge: LimitUsageGauge) {
    match gauge {
        LimitUsageGauge::Weekly {
            used_percent,
            status_band,
            marker_percent,
        } => {
            render_segmented_usage_gauge::<WEEKLY_GAUGE_DAYS>(
                buffer,
                area,
                used_percent,
                status_band,
                marker_percent,
            );
        }
        LimitUsageGauge::Monthly { used_percent } => {
            render_segmented_usage_gauge::<1>(buffer, area, used_percent, None, None);
        }
    }
}

fn rect_contains(area: Rect, point: (u16, u16)) -> bool {
    point.0 >= area.x
        && point.0 < area.x.saturating_add(area.width)
        && point.1 >= area.y
        && point.1 < area.y.saturating_add(area.height)
}

/// Human-friendly hover text for weekly pace, available for every pace band.
///
/// Uses the reset-anchored daily allowance and carryover calculation.
fn format_weekly_pace_tooltip(
    window: &crate::providers::codex::rpc::RateLimitWindow,
    band: WeeklyPaceBand,
    now_unix_secs: i64,
) -> Option<String> {
    let pace = weekly_daily_pace(window, now_unix_secs)?;
    let (start_secs, reset_secs, _) = weekly_window_bounds_secs(window)?;
    let now_clamped = now_unix_secs.clamp(start_secs, reset_secs);
    let daily_used_percent = (pace.used_today_percent / pace.daily_limit_percent * 100.0).max(0.0);
    let advice = match band {
        WeeklyPaceBand::Normal => "Unused capacity carries into today.",
        WeeklyPaceBand::Yellow => "Keep usage steady until the weekly limit resets.",
        WeeklyPaceBand::Orange => "Reduce usage until the weekly limit resets.",
        WeeklyPaceBand::Red => "The weekly limit may end before it resets.",
    };
    Some(format!(
        "Daily usage for Day {}/{} | Daily budget: {:.1}%\nUsed: {:.1}% | Safe left: {:.0}%\nReset in: {}\n{advice}",
        pace.day_index,
        pace.total_days,
        pace.daily_limit_percent,
        daily_used_percent,
        pace.safe_today_percent,
        format_account_duration(reset_secs.saturating_sub(now_clamped) as u64)
    ))
}

/// What a LIMITS card shows. Claude Code limits are converted to the Codex
/// App Server shape (`claude_limits_as_codex`), so both harnesses share the
/// card's lines, weekly pacing colors, and gauge.
enum LimitsCardInput {
    Limits {
        limits: Box<crate::providers::codex::rpc::AccountRateLimits>,
        /// Replaces the credits line (Claude: extra usage).
        credits_line: Option<String>,
        /// A note under the limits (Claude: an old snapshot or a failed
        /// refresh).
        note: Option<String>,
    },
    Message {
        head: String,
        detail: Vec<String>,
    },
    Loading,
}

impl LimitsCardInput {
    fn limits(&self) -> Option<&crate::providers::codex::rpc::AccountRateLimits> {
        match self {
            Self::Limits { limits, .. } => Some(limits.as_ref()),
            Self::Message { .. } | Self::Loading => None,
        }
    }
}

fn codex_limits_card_input(state: &AppState) -> LimitsCardInput {
    if !state.limits_enabled {
        let msg = state
            .limits_error
            .as_deref()
            .or(state.limits_notice.as_deref())
            .unwrap_or("Limits unavailable.");
        return LimitsCardInput::Message {
            head: "Unavailable".to_string(),
            detail: vec![msg.to_string()],
        };
    }
    match state.limits.as_ref() {
        Some(limits) => LimitsCardInput::Limits {
            limits: Box::new(limits.clone()),
            credits_line: None,
            note: None,
        },
        None => LimitsCardInput::Loading,
    }
}

/// The LIMITS card of Antigravity: the quota `agy` hands to its status line
/// (`llmon agy-statusline`), drawn like the other cards, with the plan where
/// the credits are.
fn antigravity_limits_card_input(state: &AppState, now: i64) -> LimitsCardInput {
    let Some(limits) = state.antigravity_limits.as_ref() else {
        if let Some(error) = state.antigravity_limits_error.as_deref() {
            return LimitsCardInput::Message {
                head: "Unavailable".to_string(),
                detail: vec![error.to_string()],
            };
        }
        return LimitsCardInput::Message {
            head: "Not set up".to_string(),
            detail: vec![
                "Set the agy statusLine command to:".to_string(),
                "llmon agy-statusline".to_string(),
            ],
        };
    };
    // `agy` runs the command only while it is in use: an old reading says so.
    let age = now.saturating_sub(limits.captured_at).max(0);
    let note = (age > crate::providers::claude::limits::usage_cmd::STALE_SNAPSHOT_SECS)
        .then(|| format!("Status line {} ago", format_reset_countdown(age)))
        .or_else(|| state.antigravity_limits_error.clone());
    let plan = limits.plan.as_deref().unwrap_or("--");
    LimitsCardInput::Limits {
        limits: Box::new(claude_limits_as_codex(limits)),
        credits_line: Some(format!("{:<10}{}", "Plan:", plan)),
        note,
    }
}

/// The LIMITS card of a harness whose account limits llmon cannot read.
fn no_limits_card_input(harness: Harness) -> LimitsCardInput {
    let name = match harness {
        Harness::Antigravity => "Antigravity",
        Harness::Grok => "Grok",
        Harness::Codex => "Codex",
        Harness::Claude => "Claude Code",
    };
    LimitsCardInput::Message {
        head: "Not available".to_string(),
        detail: vec![format!("{name} limits are not read")],
    }
}

fn claude_limits_card_input(state: &AppState, now: i64) -> LimitsCardInput {
    let message = |head: &str, detail: &[&str]| LimitsCardInput::Message {
        head: head.to_string(),
        detail: detail.iter().map(|line| line.to_string()).collect(),
    };
    if state.claude_limits_mode == crate::app::ClaudeLimitsMode::Off {
        return message("Disabled", &["--claude-limits off"]);
    }
    let Some(limits) = state.claude_limits.as_ref() else {
        if let Some(error) = state.claude_limits_error.as_deref() {
            return message("Unavailable", &[error]);
        }
        if state.claude_limits_notice.is_some() {
            let mut detail = vec![
                "Set the Claude Code statusLine command to:".to_string(),
                "llmon statusline".to_string(),
            ];
            if let Some(error) = state.claude_limits_poll_error.as_deref() {
                detail.push(format!("claude /usage failed: {error}"));
            }
            return LimitsCardInput::Message {
                head: "Not set up".to_string(),
                detail,
            };
        }
        return LimitsCardInput::Loading;
    };
    use crate::providers::claude::limits::{usage_cmd, LimitsSourceKind};
    let age = now.saturating_sub(limits.captured_at).max(0);
    // Where an old reading came from, and why the fallback could not renew it.
    let origin = match limits.source {
        LimitsSourceKind::StatusLine if age > usage_cmd::STALE_SNAPSHOT_SECS => {
            Some(format!("Status line {} ago", format_reset_countdown(age)))
        }
        LimitsSourceKind::UsageCommand => Some(format!(
            "Via claude /usage, {} ago",
            format_reset_countdown(age)
        )),
        _ => None,
    };
    let note = state.claude_limits_error.clone().or_else(|| {
        match (origin, state.claude_limits_poll_error.as_deref()) {
            (Some(origin), Some(error)) => Some(format!("{origin}; poll failed: {error}")),
            (Some(origin), None) => Some(origin),
            (None, Some(error)) => Some(format!("claude /usage failed: {error}")),
            (None, None) => None,
        }
    });
    LimitsCardInput::Limits {
        limits: Box::new(claude_limits_as_codex(limits)),
        credits_line: Some(claude_extra_usage_line(
            limits.extra_usage.as_ref(),
            state.formatter(),
        )),
        note,
    }
}

/// The weekly pacing helpers take the Codex window type; Claude windows carry
/// the same fields (percent, window minutes, reset in Unix seconds).
fn pacing_window(
    window: &crate::providers::claude::limits::RateLimitWindow,
) -> crate::providers::codex::rpc::RateLimitWindow {
    crate::providers::codex::rpc::RateLimitWindow {
        used_percent: window.used_percent,
        window_duration_mins: window.window_duration_mins,
        resets_at: window.resets_at,
    }
}

/// Claude Code limits in the Codex App Server shape: the 5-hour window as
/// `primary`, the 7-day window as `secondary`, and the per-model and spend
/// windows as named buckets.
///
/// An account with usage credits and no 5-hour or weekly meters has only a
/// monthly spend limit, which is what Codex calls an individual limit: the
/// card shows it as the monthly line, the credits spent, and the monthly gauge.
fn claude_limits_as_codex(
    limits: &crate::providers::claude::limits::AccountRateLimits,
) -> crate::providers::codex::rpc::AccountRateLimits {
    let bucket = |name: &str, window: &crate::providers::claude::limits::RateLimitWindow| {
        crate::providers::codex::rpc::RateLimitSnapshot {
            limit_id: Some(name.to_string()),
            limit_name: Some(name.to_string()),
            individual_limit: None,
            primary: Some(pacing_window(window)),
            secondary: None,
            credits: None,
        }
    };
    let buckets = limits
        .buckets
        .iter()
        .filter_map(|snapshot| {
            let window = snapshot.primary.as_ref()?;
            Some(bucket(
                snapshot.limit_name.as_deref().unwrap_or("Model"),
                window,
            ))
        })
        .chain(
            limits
                .spend_limit
                .as_ref()
                .map(|window| bucket("Spend", window)),
        )
        .collect();
    let individual_limit = (!limits.has_windows())
        .then(|| {
            limits
                .extra_usage
                .as_ref()
                .filter(|extra| extra.has_figures())
        })
        .flatten()
        .map(|extra| {
            let used_percent = extra
                .used_percent
                .or_else(|| match (extra.used_amount, extra.limit_amount) {
                    (Some(used), Some(limit)) if limit > 0.0 => Some(used / limit * 100.0),
                    _ => None,
                })
                .filter(|value| value.is_finite());
            let amount = |value: f64| format!("{value:.2}");
            crate::providers::codex::rpc::SpendControlLimitSnapshot {
                limit: extra
                    .limit_amount
                    .map(|limit| match extra.currency.as_deref() {
                        Some(currency) => format!("{} {currency}", amount(limit)),
                        None => amount(limit),
                    }),
                remaining_percent: used_percent.map(|used| (100.0 - used).clamp(0.0, 100.0)),
                resets_at: extra.resets_at,
                used: extra.used_amount.map(amount),
            }
        });
    crate::providers::codex::rpc::AccountRateLimits {
        limit_id: Some("claude".to_string()),
        limit_name: None,
        individual_limit,
        primary: limits.primary.as_ref().map(pacing_window),
        secondary: limits.secondary.as_ref().map(pacing_window),
        credits: None,
        buckets,
        reset_credits_available: None,
        reset_credits: None,
    }
}

/// The extra usage line in the place of the Codex credits line.
fn claude_extra_usage_line(
    extra: Option<&crate::providers::claude::limits::ExtraUsage>,
    formatter: DisplayFormatter<'_>,
) -> String {
    const LABEL_W: usize = 10;
    let value = match extra {
        None => "--".to_string(),
        Some(extra) if !extra.enabled => "off".to_string(),
        Some(extra) => {
            let amount = |value: Option<f64>| {
                value
                    .map(|value| formatter.format_two_decimals(value))
                    .unwrap_or_else(|| "--".to_string())
            };
            let mut text = amount(extra.used_amount);
            if extra.limit_amount.is_some() {
                text.push_str(&format!(" / {}", amount(extra.limit_amount)));
            }
            if let Some(currency) = extra.currency.as_deref() {
                text.push_str(&format!(" {currency}"));
            }
            text
        }
    };
    format!("{:<LABEL_W$}{value}", "Extra:")
}

/// Compact time until a reset or since a capture: `45m`, `2h05m`, `6d23h`.
fn format_reset_countdown(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h{:02}m", secs / 3_600, (secs % 3_600) / 60)
    } else {
        format!("{}d{}h", secs / 86_400, (secs % 86_400) / 3_600)
    }
}

fn limits_card_paragraph(
    input: &LimitsCardInput,
    title: &str,
    compact: bool,
    content_width: u16,
    formatter: DisplayFormatter<'_>,
) -> (Paragraph<'static>, Option<usize>, usize, Option<String>) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .padding(Padding {
            left: 2,
            right: 1,
            top: 1,
            bottom: 0,
        })
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(Color::Gray),
        ));

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut weekly_line_index: Option<usize> = None;
    let mut content_line_index = 0_usize;
    let mut tooltip: Option<String> = None;

    match input {
        LimitsCardInput::Message { head, detail } => {
            lines.push(Line::from(Span::styled(
                head.clone(),
                Style::default().add_modifier(Modifier::BOLD),
            )));
            for text in detail {
                lines.push(Line::from(Span::styled(
                    text.clone(),
                    Style::default().fg(Color::Gray),
                )));
            }
        }
        LimitsCardInput::Limits { limits, .. } => {
            let now = now_unix_secs();
            let (value, captions) = limits_card_lines(input, compact, formatter);
            let (_, weekly_window) = rolling_windows_for_limits(limits);
            let weekly_label = if compact { "7d:" } else { "Weekly:" };
            let weekly_plain = weekly_window.map(|window| {
                format_limit_compact_line(weekly_label, Some(window), compact, formatter, true)
            });
            let band = weekly_window
                .map(|window| weekly_pace_band(window, now))
                .unwrap_or(WeeklyPaceBand::Normal);
            if let Some(window) = weekly_window {
                tooltip = format_weekly_pace_tooltip(window, band, now);
            }

            let mut push_line = |text: &str, is_value: bool| {
                if weekly_plain.as_deref() == Some(text) {
                    weekly_line_index = Some(content_line_index);
                }
                lines.push(limits_line_for_slot(
                    text,
                    weekly_plain.as_deref(),
                    band,
                    is_value,
                ));
                content_line_index = content_line_index
                    .saturating_add(usize::from(wrapped_line_count(text, content_width)));
            };

            push_line(&value, true);
            for caption in &captions {
                if caption.trim().is_empty() {
                    continue;
                }
                push_line(caption, false);
            }
        }
        LimitsCardInput::Loading => {
            lines.push(Line::from(Span::styled(
                "Loading...".to_string(),
                Style::default().add_modifier(Modifier::BOLD),
            )));
        }
    }
    let gauge_line_index = content_line_index;
    lines.push(Line::from(""));

    let paragraph = Paragraph::new(Text::from(lines))
        .block(block)
        .alignment(Alignment::Left)
        .wrap(Wrap { trim: true });
    (paragraph, weekly_line_index, gauge_line_index, tooltip)
}

fn render_panel_limits_card(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    panel: &UsagePanel,
    compact: bool,
) -> Option<WeeklyPaceHover> {
    let title = match panel.label {
        // The longest name gives way to its short form before it is cut.
        Some("ANTIGRAVITY") if area.width < 24 => "AGY LIMITS".to_string(),
        Some(label) => format!("{label} LIMITS"),
        None => "LIMITS".to_string(),
    };
    let input = match panel.harness {
        Harness::Codex => codex_limits_card_input(state),
        Harness::Claude => claude_limits_card_input(state, now_unix_secs()),
        Harness::Antigravity => antigravity_limits_card_input(state, now_unix_secs()),
        Harness::Grok => no_limits_card_input(panel.harness),
    };
    render_limits_card(frame, area, state, &input, &title, compact)
}

fn render_limits_card(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    input: &LimitsCardInput,
    title: &str,
    compact: bool,
) -> Option<WeeklyPaceHover> {
    let content_width = area.width.saturating_sub(5).max(1);
    let (paragraph, weekly_line_index, gauge_line_index, tooltip) =
        limits_card_paragraph(input, title, compact, content_width, state.formatter());
    frame.render_widget(paragraph, area);

    // A message or a loading card has no gauge: it would be drawn over its
    // first line.
    if input.limits().is_some() {
        let gauge = limit_usage_gauge(input.limits(), now_unix_secs());
        if let Some(gauge_area) = limit_gauge_line_rect(area, gauge_line_index) {
            render_limit_usage_gauge(frame.buffer_mut(), gauge_area, gauge);
        }
    }

    let mouse = state.mouse_position?;
    let line_index = weekly_line_index?;
    let text = tooltip?;
    let hit = weekly_line_hit_rect(area, line_index)?;
    if !rect_contains(hit, mouse) {
        return None;
    }
    Some(WeeklyPaceHover { mouse, text })
}

fn individual_limit_for_limits(
    limits: &crate::providers::codex::rpc::AccountRateLimits,
) -> Option<&crate::providers::codex::rpc::SpendControlLimitSnapshot> {
    limits.individual_limit.as_ref().or_else(|| {
        limits
            .buckets
            .iter()
            .find_map(|bucket| bucket.individual_limit.as_ref())
    })
}

fn format_individual_limit_compact_lines(
    l: &crate::providers::codex::rpc::AccountRateLimits,
    compact: bool,
    formatter: DisplayFormatter<'_>,
) -> Option<(String, String)> {
    let individual_limit = individual_limit_for_limits(l)?;

    const LABEL_W: usize = 10;
    let remaining = individual_limit
        .remaining_percent
        .filter(|v| v.is_finite())
        .map(|v| format!("{}%", v.round() as i64))
        .unwrap_or_else(|| "--%".to_string());
    // A monthly period that starts over at midnight (the credits of a Claude
    // account) is told by its date alone.
    let whole_day = individual_limit
        .resets_at
        .and_then(|reset| Local.timestamp_opt(reset, 0).single())
        .filter(|reset| reset.time() == chrono::NaiveTime::MIN)
        .map(|reset| formatter.format_reset_date(reset.date_naive()));
    let resets = match (compact, whole_day) {
        (true, Some(day)) => format!(" | {day}"),
        (false, Some(day)) => format!(" (resets {day})"),
        (true, None) => reset_compact_label(individual_limit.resets_at, formatter)
            .map(|value| format!(" | {value}"))
            .unwrap_or_default(),
        (false, None) => resets_label(individual_limit.resets_at, formatter)
            .map(|value| format!(" ({value})"))
            .unwrap_or_default(),
    };
    let monthly = format!("{:<LABEL_W$}{remaining}{resets}", "Monthly:");

    let used = individual_limit
        .used
        .as_deref()
        .map(|raw| format_credit_amount(raw, formatter))
        .unwrap_or_else(|| "--".to_string());
    let limit = individual_limit
        .limit
        .as_deref()
        .map(|raw| format_credit_amount(raw, formatter))
        .unwrap_or_else(|| "--".to_string());
    let used_line = format!("{:<LABEL_W$}{used}/{limit} used", "Credits:");
    Some((monthly, used_line))
}

fn format_extra_bucket_compact_line(
    l: &crate::providers::codex::rpc::AccountRateLimits,
    compact: bool,
    formatter: DisplayFormatter<'_>,
) -> Option<String> {
    let active_id = l.limit_id.as_deref();
    let active_name = l.limit_name.as_deref();
    let bucket = l.buckets.iter().find(|bucket| {
        let same_id = active_id.is_some() && bucket.limit_id.as_deref() == active_id;
        let same_name = active_id.is_none()
            && active_name.is_some()
            && bucket.limit_name.as_deref() == active_name;
        !same_id && !same_name
    })?;
    let window = bucket.primary.as_ref().or(bucket.secondary.as_ref())?;
    let label = compact_bucket_label(bucket);
    Some(format_limit_compact_line(
        &label,
        Some(window),
        compact,
        formatter,
        false,
    ))
}

fn compact_bucket_label(bucket: &crate::providers::codex::rpc::RateLimitSnapshot) -> String {
    let raw = bucket
        .limit_name
        .as_deref()
        .or(bucket.limit_id.as_deref())
        .unwrap_or("Other")
        .trim();
    let raw = raw.strip_prefix("GPT-").unwrap_or(raw);
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return "Other:".to_string();
    }
    format!("{}:", truncate_middle(cleaned, 9))
}

/// A credit amount from the server as text: a whole count (`1000`), an amount
/// with decimals (`81.94`), either one followed by a currency code
/// (`800.00 USD`). Anything else is shown as it came.
fn format_credit_amount(raw: &str, formatter: DisplayFormatter<'_>) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    let (number_text, code) = match cleaned.split_once(' ') {
        Some((number, code)) if code.chars().all(|c| c.is_ascii_alphabetic()) => {
            (number, Some(code))
        }
        _ => (cleaned, None),
    };
    let Some(number) = number_text.parse::<f64>().ok().filter(|v| v.is_finite()) else {
        return truncate_middle(cleaned, 12);
    };
    let text = if number_text.contains('.') {
        formatter.format_two_decimals(number)
    } else {
        format_count(number.round() as i64, formatter)
    };
    match code {
        Some(code) => format!("{text} {code}"),
        None => text,
    }
}

fn format_credits_compact_line(
    l: &crate::providers::codex::rpc::AccountRateLimits,
    formatter: DisplayFormatter<'_>,
) -> Option<String> {
    const LABEL_W: usize = 10;
    let credits = l.credits.as_ref()?;
    if !credits.has_credits {
        return None;
    }
    if credits.unlimited {
        return Some(format!("{:<LABEL_W$}Unlimited", "Credits:"));
    }
    let raw = credits.balance.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    let n = cleaned.parse::<f64>().ok().filter(|v| v.is_finite());
    let amount = n
        .map(|v| format!("{} credits", formatter.format_count(v.round() as i64)))
        .unwrap_or_else(|| format!("{cleaned} credits"));
    Some(format!("{:<LABEL_W$}{amount}", "Credits:"))
}

fn truncate_middle(value: &str, max: usize) -> String {
    let cleaned: String = value.chars().filter(|c| !c.is_control()).collect();
    if cleaned.chars().count() <= max {
        return cleaned;
    }
    if max <= 3 {
        return "...".to_string();
    }
    let keep = (max - 3) / 2;
    let mut start = String::with_capacity(keep);
    let mut end = String::with_capacity(keep);

    for ch in cleaned.chars().take(keep) {
        start.push(ch);
    }
    for ch in cleaned
        .chars()
        .rev()
        .take(keep)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        end.push(ch);
    }
    format!("{start}...{end}")
}

fn centered_rect(width: u16, height: u16, r: Rect) -> Rect {
    let x = r.x + (r.width.saturating_sub(width)) / 2;
    let y = r.y + (r.height.saturating_sub(height)) / 2;
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn apply_margin(area: Rect, margin: Margin) -> Rect {
    let x = area.x.saturating_add(margin.horizontal);
    let y = area.y.saturating_add(margin.vertical);
    let width = area
        .width
        .saturating_sub(margin.horizontal.saturating_mul(2));
    let height = area
        .height
        .saturating_sub(margin.vertical.saturating_mul(2));
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn preferred_vertical_bar_width(area_width: u16) -> u16 {
    match area_width {
        0..=47 => 1,
        48..=119 => 2,
        _ => 3,
    }
}

fn vertical_bar_capacity(area_width: u16) -> usize {
    let bar_width = preferred_vertical_bar_width(area_width);
    let slot_width = bar_width.saturating_add(1);
    usize::from(
        area_width
            .saturating_add(1)
            .checked_div(slot_width)
            .unwrap_or(1)
            .max(1),
    )
}

fn compute_bar_layout(area: Rect, bars: u16) -> (u16, u16) {
    if bars == 0 {
        return (1, 1);
    }

    // Prefer a gap of 1, but fall back to 0 if bars would be too cramped.
    let mut gap = 1u16;
    let mut width = area
        .width
        .saturating_sub(gap.saturating_mul(bars.saturating_sub(1)))
        / bars;
    if width == 0 {
        gap = 0;
        width = area.width / bars;
    }
    if width == 0 {
        width = 1;
    }
    (width, gap)
}

fn inset_with_border_and_padding(area: Rect, padding: Padding) -> Rect {
    // Account for a 1-cell border on all sides.
    let inner = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    };
    Rect {
        x: inner.x.saturating_add(padding.left),
        y: inner.y.saturating_add(padding.top),
        width: inner
            .width
            .saturating_sub(padding.left.saturating_add(padding.right)),
        height: inner
            .height
            .saturating_sub(padding.top.saturating_add(padding.bottom)),
    }
}

// counts-line helper removed (values are rendered inside bars now)

#[cfg(test)]
mod tests {
    use super::*;

    /// Unique temp directory names for synthetic logs of parallel tests.
    static SYNTHETIC_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// Renders the whole frame and returns it as text, one line per row.
    fn render_screen_text(state: &mut AppState, width: u16, height: u16) -> String {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal.draw(|frame| render(frame, state)).expect("draw");
        let buffer = terminal.backend().buffer();
        let mut out = String::with_capacity(usize::from(width + 1) * usize::from(height));
        for y in 0..height {
            for x in 0..width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    /// Usage snapshot from synthetic Codex logs: one session per day for the
    /// last `days` days, with token counts that vary by day.
    /// A snapshot without usage, for tests that fill in single fields.
    pub(crate) fn empty_usage_snapshot() -> crate::usage::LocalUsageSnapshot {
        let totals = crate::usage::UsageTotalsTokens {
            last7_days_tokens: 0,
            last30_days_tokens: 0,
            average_daily_tokens: 0,
            cache_hit_rate_percent: 0.0,
            peak_day: None,
            peak_day_tokens: 0,
        };
        crate::usage::LocalUsageSnapshot {
            days: Vec::new(),
            totals: totals.clone(),
            top_models: Vec::new(),
            utc_days: Vec::new(),
            utc_totals: totals,
            utc_top_models: Vec::new(),
            activity_first_weekday: Weekday::Mon,
            project_activity: Vec::new(),
            project_usage: Vec::new(),
            export: None,
            parts: None,
            model_daily: Vec::new(),
            utc_model_daily: Vec::new(),
            project_model_daily: Vec::new(),
            utc_project_model_daily: Vec::new(),
            matched_session_files: 0,
            scan_total_files: 0,
            scan_indexed_files: 0,
            scan_pending_files: 0,
            scan_processed_bytes: 0,
        }
    }

    fn synthetic_codex_snapshot(days: i64) -> crate::usage::LocalUsageSnapshot {
        synthetic_codex_snapshot_with(days, false)
    }

    /// `export` keeps what the snapshot is built from, as distributed mode does.
    fn synthetic_codex_snapshot_with(days: i64, export: bool) -> crate::usage::LocalUsageSnapshot {
        let root = std::env::temp_dir().join(format!(
            "llmon-ui-codex-{}-{}",
            std::process::id(),
            SYNTHETIC_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).expect("create sessions");
        let now = Utc::now();
        for day in 0..days {
            let start = now - chrono::Duration::days(day) - chrono::Duration::minutes(30);
            let path = sessions.join(format!("session-{day}.jsonl"));
            let base = 1_000 * (1 + (day * 7919) % 97);
            let lines = [
                serde_json::json!({
                    "type": "session_meta",
                    "timestamp": start.to_rfc3339(),
                    "payload": {"id": format!("s{day}"), "timestamp": start.to_rfc3339(),
                        "cwd": format!("/work/project-{}", day % 3)}
                }),
                serde_json::json!({
                    "type": "turn_context",
                    "timestamp": start.to_rfc3339(),
                    "payload": {"model": if day % 4 == 0 { "gpt-test-mini" } else { "gpt-test" }}
                }),
                serde_json::json!({
                    "type": "event_msg",
                    "timestamp": (start + chrono::Duration::seconds(40)).to_rfc3339(),
                    "payload": {"type": "agent_message", "message": "ok"}
                }),
                serde_json::json!({
                    "type": "event_msg",
                    "timestamp": (start + chrono::Duration::seconds(60)).to_rfc3339(),
                    "payload": {"type": "token_count", "info": {"total_token_usage": {
                        "input_tokens": base * 10,
                        "cached_input_tokens": base * 7,
                        "output_tokens": base
                    }}}
                }),
            ];
            let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
            std::fs::write(&path, body).expect("write session");
        }
        let snapshot = crate::usage::compute_snapshot_with(
            crate::harness::Harness::Codex,
            30,
            &root,
            None,
            crate::usage::ScanLimits::default(),
            None,
            &crate::usage::SyncOptions { export },
        )
        .expect("synthetic snapshot");
        let _ = std::fs::remove_dir_all(root);
        snapshot
    }

    /// Usage snapshot from synthetic Claude Code transcripts: one session
    /// per day for the last `days` days.
    fn synthetic_claude_snapshot(days: i64) -> crate::usage::LocalUsageSnapshot {
        let root = std::env::temp_dir().join(format!(
            "llmon-ui-claude-{}-{}",
            std::process::id(),
            SYNTHETIC_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let projects = root.join("projects").join("-work-app");
        std::fs::create_dir_all(&projects).expect("create projects");
        let now = Utc::now();
        for day in 0..days {
            let start = now - chrono::Duration::days(day) - chrono::Duration::minutes(20);
            let base = 100 * (1 + (day * 104_729) % 89);
            let model = if day % 3 == 0 {
                "claude-sonnet-5"
            } else {
                "claude-opus-5-5"
            };
            let lines = [
                serde_json::json!({
                    "type": "user", "timestamp": start.to_rfc3339(), "cwd": "/work/app",
                    "sessionId": format!("s{day}"), "promptId": format!("p{day}"),
                    "message": {"role": "user", "content": "synthetic prompt"}
                }),
                serde_json::json!({
                    "type": "assistant",
                    "timestamp": (start + chrono::Duration::seconds(30)).to_rfc3339(),
                    "cwd": "/work/app", "requestId": format!("r{day}"),
                    "message": {"id": format!("m{day}"), "model": model, "role": "assistant",
                        "content": [], "usage": {
                            "input_tokens": base, "cache_creation_input_tokens": base * 20,
                            "cache_read_input_tokens": base * 300, "output_tokens": base * 5}}
                }),
            ];
            let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
            std::fs::write(projects.join(format!("s{day}.jsonl")), body).expect("write transcript");
        }
        let snapshot = crate::usage::compute_snapshot(
            crate::harness::Harness::Claude,
            30,
            &root,
            None,
            crate::usage::ScanLimits::default(),
            None,
        )
        .expect("synthetic snapshot");
        let _ = std::fs::remove_dir_all(root);
        snapshot
    }

    /// Claude limits as the OAuth source reports them, with a per-model weekly
    /// limit and extra usage.
    /// Codex limits like the App Server reports them: a 5-hour and a weekly
    /// window, a named model bucket, credits, and reset credits.
    fn synthetic_codex_limits() -> crate::providers::codex::rpc::AccountRateLimits {
        use crate::providers::codex::rpc::{
            AccountRateLimits, CreditsSnapshot, RateLimitSnapshot, RateLimitWindow,
        };
        let now = now_unix_secs();
        AccountRateLimits {
            limit_id: Some("codex".to_string()),
            limit_name: None,
            individual_limit: None,
            primary: Some(RateLimitWindow {
                used_percent: Some(30.0),
                window_duration_mins: Some(300.0),
                resets_at: Some(now + 3 * 3_600),
            }),
            secondary: Some(RateLimitWindow {
                used_percent: Some(55.0),
                window_duration_mins: Some(10_080.0),
                resets_at: Some(now + 3 * 86_400),
            }),
            credits: Some(CreditsSnapshot {
                has_credits: true,
                unlimited: false,
                balance: Some("1000".to_string()),
            }),
            buckets: vec![RateLimitSnapshot {
                limit_id: Some("codex_spark".to_string()),
                limit_name: Some("GPT-5.3-Codex-Spark".to_string()),
                individual_limit: None,
                primary: None,
                secondary: Some(RateLimitWindow {
                    used_percent: Some(12.0),
                    window_duration_mins: Some(10_080.0),
                    resets_at: Some(now + 3 * 86_400),
                }),
                credits: None,
            }],
            reset_credits_available: Some(1),
            reset_credits: None,
        }
    }

    fn synthetic_claude_limits() -> crate::providers::claude::limits::AccountRateLimits {
        use crate::providers::claude::limits::{
            AccountRateLimits, ExtraUsage, LimitsSourceKind, RateLimitSnapshot, RateLimitWindow,
            FIVE_HOUR_WINDOW_MINS, SEVEN_DAY_WINDOW_MINS,
        };
        let now = now_unix_secs();
        let mut limits = AccountRateLimits::empty(LimitsSourceKind::OAuth, now - 90);
        limits.primary = Some(RateLimitWindow {
            used_percent: Some(42.0),
            window_duration_mins: Some(FIVE_HOUR_WINDOW_MINS),
            resets_at: Some(now + 2 * 3_600 + 600),
        });
        limits.secondary = Some(RateLimitWindow {
            used_percent: Some(55.0),
            window_duration_mins: Some(SEVEN_DAY_WINDOW_MINS),
            resets_at: Some(now + 3 * 86_400),
        });
        limits.buckets.push(RateLimitSnapshot {
            limit_name: Some("Opus 5.5".to_string()),
            primary: Some(RateLimitWindow {
                used_percent: Some(61.0),
                window_duration_mins: Some(SEVEN_DAY_WINDOW_MINS),
                resets_at: Some(now + 3 * 86_400),
            }),
        });
        limits.extra_usage = Some(ExtraUsage {
            enabled: true,
            used_amount: Some(3.2),
            limit_amount: Some(50.0),
            currency: Some("USD".to_string()),
            used_percent: Some(6.4),
            resets_at: None,
        });
        limits
    }

    /// Writes USAGE screen renderings to `$LLMON_RENDER_DUMP_DIR` for manual
    /// layout checks: `LLMON_RENDER_DUMP_DIR=/tmp/x cargo test render_dump -- --ignored`.
    #[test]
    #[ignore]
    fn render_dump_usage_screens() {
        let Ok(dir) = std::env::var("LLMON_RENDER_DUMP_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create dump dir");
        let codex = Arc::new(synthetic_codex_snapshot(45));
        let claude = Arc::new(synthetic_claude_snapshot(12));
        for view in [
            HarnessView::Combined,
            HarnessView::Codex,
            HarnessView::Claude,
        ] {
            for (width, height) in [(200_u16, 50_u16), (120, 40), (90, 32)] {
                for orientation in [ChartOrientation::Horizontal, ChartOrientation::Vertical] {
                    let mut state = AppState::for_tests();
                    state.harness_view = view;
                    state.codex_usage = Some(codex.clone());
                    state.claude_usage = Some(claude.clone());
                    state.claude_limits = Some(synthetic_claude_limits());
                    state.limits = Some(synthetic_codex_limits());
                    state.orientation = orientation;
                    let text = render_screen_text(&mut state, width, height);
                    let name = format!("usage-{view:?}-{width}x{height}-{orientation:?}.txt")
                        .to_lowercase();
                    std::fs::write(dir.join(name), text).expect("write dump");
                }
                // The synthetic Codex models get prices from overrides.
                let mut overrides = crate::pricing::PricingOverrides::default();
                for (model, input) in [("gpt-test", 2.0), ("gpt-test-mini", 0.5)] {
                    overrides.codex.insert(
                        model.to_string(),
                        crate::pricing::PriceOverride {
                            input,
                            output: input * 6.0,
                            cache_read: None,
                            cache_write_5m: None,
                            cache_write_1h: None,
                        },
                    );
                }
                for screen in [
                    ActiveScreen::Models,
                    ActiveScreen::Cost,
                    ActiveScreen::Activity,
                ] {
                    let mut state = AppState::for_tests();
                    state.active_screen = screen;
                    state.harness_view = view;
                    state.codex_usage = Some(codex.clone());
                    state.claude_usage = Some(claude.clone());
                    state.limits = Some(synthetic_codex_limits());
                    state.claude_limits = Some(synthetic_claude_limits());
                    state.pricing = crate::pricing::Pricing::new(&overrides);
                    let text = render_screen_text(&mut state, width, height);
                    let name = format!("{screen:?}-{view:?}-{width}x{height}.txt").to_lowercase();
                    std::fs::write(dir.join(name), text).expect("write dump");
                }
            }
        }
    }

    #[test]
    fn claude_limits_card_uses_the_codex_card_lines() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let now = now_unix_secs();
        let lines = |state: &AppState| {
            let (value, captions) =
                limits_card_lines(&claude_limits_card_input(state, now), false, formatter);
            std::iter::once(value).chain(captions).collect::<Vec<_>>()
        };

        let mut state = AppState::for_tests();
        assert_eq!(lines(&state), vec!["Loading...".to_string()]);
        state.claude_limits_notice = Some("Not set up".to_string());
        assert_eq!(lines(&state)[0], "Not set up");
        assert_eq!(
            lines(&state).last().map(String::as_str),
            Some("llmon statusline")
        );
        state.claude_limits_mode = crate::app::ClaudeLimitsMode::Off;
        assert_eq!(lines(&state)[0], "Disabled");

        // Like the Codex card: weekly and 5h used / remaining, the model
        // bucket, and extra usage in place of credits.
        state.claude_limits_mode = crate::app::ClaudeLimitsMode::OAuth;
        state.claude_limits = Some(synthetic_claude_limits());
        let texts = lines(&state);
        assert!(texts[0].starts_with("Weekly:   55% / 45% "), "{texts:?}");
        assert!(texts[1].starts_with("5h limit: 42% / 58% "), "{texts:?}");
        assert!(texts[2].starts_with("Opus 5.5:"), "{texts:?}");
        assert_eq!(texts[3], "Extra:    3.20 / 50.00 USD");
        assert_eq!(texts.len(), 4, "a fresh snapshot has no note");

        // An old status-line snapshot is noted under the limits.
        let mut stale = synthetic_claude_limits();
        stale.source = crate::providers::claude::limits::LimitsSourceKind::StatusLine;
        stale.captured_at = now - 20 * 60;
        state.claude_limits = Some(stale);
        assert_eq!(
            lines(&state).last().map(String::as_str),
            Some("Status line 20m ago")
        );

        // The fallback's failure is told next to it.
        state.claude_limits_poll_error = Some("claude was not found".to_string());
        assert_eq!(
            lines(&state).last().map(String::as_str),
            Some("Status line 20m ago; poll failed: claude was not found")
        );

        // A reading from `claude /usage` says so, and how old it is.
        state.claude_limits_poll_error = None;
        let mut polled = synthetic_claude_limits();
        polled.source = crate::providers::claude::limits::LimitsSourceKind::UsageCommand;
        polled.captured_at = now - 4 * 60;
        state.claude_limits = Some(polled);
        assert_eq!(
            lines(&state).last().map(String::as_str),
            Some("Via claude /usage, 4m ago")
        );
        state.claude_limits_poll_error = Some("timed out".to_string());
        assert_eq!(
            lines(&state).last().map(String::as_str),
            Some("Via claude /usage, 4m ago; poll failed: timed out")
        );

        // With nothing to show yet, the failure joins the setup hint.
        state.claude_limits = None;
        state.claude_limits_notice = Some("Not set up".to_string());
        assert_eq!(
            lines(&state).last().map(String::as_str),
            Some("claude /usage failed: timed out")
        );
    }

    #[test]
    fn antigravity_limits_card_shows_the_quota_buckets_and_the_plan() {
        use crate::providers::claude::limits::{
            AccountRateLimits, LimitsSourceKind, RateLimitSnapshot, RateLimitWindow,
        };
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let now = now_unix_secs();
        let lines = |state: &AppState| {
            let (value, captions) =
                limits_card_lines(&antigravity_limits_card_input(state, now), false, formatter);
            std::iter::once(value).chain(captions).collect::<Vec<_>>()
        };

        // Before the status line has run, the card says how to set it up.
        let mut state = AppState::for_tests();
        let texts = lines(&state);
        assert_eq!(texts[0], "Not set up");
        assert_eq!(
            texts.last().map(String::as_str),
            Some("llmon agy-statusline")
        );
        state.antigravity_limits_error = Some("unreadable".to_string());
        assert_eq!(lines(&state), vec!["Unavailable", "unreadable"]);
        state.antigravity_limits_error = None;

        // The 5h and weekly buckets are the two windows, with the plan where
        // the credits are; a third-party bucket in use is the extra line.
        let window = |used: f64, minutes: f64, reset_in: i64| RateLimitWindow {
            used_percent: Some(used),
            window_duration_mins: Some(minutes),
            resets_at: Some(now + reset_in),
        };
        let mut limits = AccountRateLimits::empty(LimitsSourceKind::StatusLine, now - 30);
        limits.plan = Some("Google AI Pro".to_string());
        limits.primary = Some(window(75.0, 300.0, 1_107));
        limits.secondary = Some(window(46.0, 10_080.0, 536_265));
        limits.buckets.push(RateLimitSnapshot {
            limit_name: Some("3P wk".to_string()),
            primary: Some(window(20.0, 10_080.0, 400_000)),
        });
        state.antigravity_limits = Some(limits.clone());
        let texts = lines(&state);
        assert!(texts[0].starts_with("Weekly:   46% / 54% "), "{texts:?}");
        assert!(texts[1].starts_with("5h limit: 75% / 25% "), "{texts:?}");
        assert!(texts[2].starts_with("3P wk:"), "{texts:?}");
        assert_eq!(texts[3], "Plan:     Google AI Pro");
        assert_eq!(texts.len(), 4, "a fresh reading has no note: {texts:?}");

        // A reading that agy has not refreshed for a while is noted.
        limits.captured_at = now - 2 * 3_600;
        state.antigravity_limits = Some(limits);
        assert_eq!(
            lines(&state).last().map(String::as_str),
            Some("Status line 2h00m ago")
        );
    }

    #[test]
    fn claude_limits_card_of_a_credits_only_account_shows_the_monthly_credits() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let now = now_unix_secs();
        let lines = |state: &AppState, compact: bool| {
            let (value, captions) =
                limits_card_lines(&claude_limits_card_input(state, now), compact, formatter);
            std::iter::once(value).chain(captions).collect::<Vec<_>>()
        };
        let first_of_next_month = {
            let today = Local::now().date_naive();
            let (year, month) = if today.month() == 12 {
                (today.year() + 1, 1)
            } else {
                (today.year(), today.month() + 1)
            };
            Local
                .with_ymd_and_hms(year, month, 1, 0, 0, 0)
                .single()
                .expect("local midnight")
        };
        let mut credits = crate::providers::claude::limits::AccountRateLimits::empty(
            crate::providers::claude::limits::LimitsSourceKind::UsageCommand,
            now - 120,
        );
        credits.extra_usage = Some(crate::providers::claude::limits::ExtraUsage {
            enabled: true,
            used_amount: Some(81.94),
            limit_amount: Some(800.0),
            currency: Some("USD".to_string()),
            used_percent: Some(10.24),
            resets_at: Some(first_of_next_month.timestamp()),
        });
        let mut state = AppState::for_tests();
        state.claude_limits_mode = crate::app::ClaudeLimitsMode::StatusLine;
        state.claude_limits = Some(credits);
        let day = formatter.format_reset_date(first_of_next_month.date_naive());

        // The Codex monthly card: 90% left, the credits, no "Weekly: --" and
        // "5h limit: --" lines, and the reset as a date.
        let texts = lines(&state, false);
        assert_eq!(
            texts[0],
            format!("Monthly:  90% (resets {day})"),
            "{texts:?}"
        );
        assert_eq!(texts[1], "Credits:  81.94/800.00 USD used");
        assert_eq!(texts[2], "Via claude /usage, 2m ago");
        assert_eq!(texts.len(), 3, "{texts:?}");
        let compact = lines(&state, true);
        assert_eq!(compact[0], format!("Monthly:  90% | {day}"), "{compact:?}");

        // Without the percentage it is worked out from the amounts.
        if let Some(extra) = state
            .claude_limits
            .as_mut()
            .and_then(|limits| limits.extra_usage.as_mut())
        {
            extra.used_percent = None;
            extra.resets_at = None;
        }
        let texts = lines(&state, false);
        assert_eq!(texts[0], "Monthly:  90%", "{texts:?}");

        // A plan with windows keeps its own card; the extra usage line stays.
        state.claude_limits = Some(synthetic_claude_limits());
        let texts = lines(&state, false);
        assert!(texts[0].starts_with("Weekly:"), "{texts:?}");
    }

    #[test]
    fn codex_and_claude_views_line_up() {
        for screen in [ActiveScreen::Usage, ActiveScreen::Activity] {
            let mut rows = Vec::new();
            for view in [HarnessView::Codex, HarnessView::Claude] {
                let mut state = AppState::for_tests();
                state.active_screen = screen;
                state.harness_view = view;
                state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(20)));
                state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
                // Codex reset credits add a row under the controls.
                state.limits = Some(synthetic_codex_limits());
                state.claude_limits = Some(synthetic_claude_limits());
                let text = render_screen_text(&mut state, 120, 40);
                let card_row = text
                    .lines()
                    .position(|line| line.contains("\u{250c} LIMITS"))
                    .expect("limits card");
                rows.push(card_row);
            }
            assert_eq!(rows[0], rows[1], "{screen:?}");
        }
    }

    fn zero_day(day: &str, total: i64) -> UsageDay {
        UsageDay {
            day: day.to_string(),
            input_tokens: total,
            cache_write_tokens: 0,
            cache_read_tokens: 0,
            output_tokens: 0,
            total_tokens: total,
            agent_time_ms: 0,
            agent_runs: 0,
        }
    }

    #[test]
    fn aligned_usage_days_pad_both_lists_to_the_same_dates() {
        let left = vec![zero_day("2026-09-28", 1), zero_day("2026-09-29", 2)];
        let right = vec![zero_day("2026-09-29", 3), zero_day("2026-10-01", 4)];
        let (left, right) = aligned_usage_days(&left, &right);
        let days = |list: &[UsageDay]| list.iter().map(|day| day.day.clone()).collect::<Vec<_>>();
        let expected = vec!["2026-09-28", "2026-09-29", "2026-09-30", "2026-10-01"];
        assert_eq!(days(&left), expected);
        assert_eq!(days(&right), expected);
        let totals =
            |list: &[UsageDay]| list.iter().map(|day| day.total_tokens).collect::<Vec<_>>();
        assert_eq!(totals(&left), vec![1, 2, 0, 0]);
        assert_eq!(totals(&right), vec![0, 3, 0, 4]);
    }

    #[test]
    fn combined_view_shows_both_card_groups_and_aligned_chart_days() {
        let mut state = AppState::for_tests();
        state.harness_view = HarnessView::Combined;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(20)));
        state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
        state.claude_limits = Some(synthetic_claude_limits());
        let text = render_screen_text(&mut state, 200, 50);
        let lines: Vec<&str> = text.lines().collect();
        let codex_row = lines
            .iter()
            .position(|line| line.contains("CODEX LIMITS"))
            .expect("codex cards");
        let claude_row = lines
            .iter()
            .position(|line| line.contains("CLAUDE LIMITS"))
            .expect("claude cards");
        assert!(codex_row < claude_row, "Codex cards come first");
        let chart_row = lines
            .iter()
            .position(|line| line.contains("CODEX :: Usage by day"))
            .expect("codex chart");
        assert!(lines[chart_row].contains("CLAUDE :: Usage by day"));

        // Every chart row shows the same date on the left (Codex) and the
        // right (Claude), including days before the first Claude session.
        let weekdays = ["Mon ", "Tue ", "Wed ", "Thu ", "Fri ", "Sat ", "Sun "];
        let mut aligned_rows = 0;
        for line in &lines[chart_row..] {
            let labels: Vec<&str> = weekdays
                .iter()
                .flat_map(|weekday| line.match_indices(weekday).map(|(index, _)| index))
                .filter_map(|index| line.get(index..index + 9))
                .collect();
            if labels.len() == 2 {
                assert_eq!(labels[0], labels[1], "{line}");
                aligned_rows += 1;
            }
        }
        assert!(aligned_rows >= 15, "{aligned_rows} aligned rows");
    }

    #[test]
    fn combined_card_groups_split_at_the_chart_divider() {
        // An odd width leaves a gap column between the halves; the cards and
        // the charts share it.
        for width in [200_u16, 161] {
            let mut state = AppState::for_tests();
            state.harness_view = HarnessView::Combined;
            state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(20)));
            state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
            let text = render_screen_text(&mut state, width, 50);
            let row_with = |needle: &str| -> Vec<char> {
                text.lines()
                    .find(|line| line.contains(needle))
                    .unwrap_or_else(|| panic!("row with {needle}"))
                    .chars()
                    .collect()
            };
            let right_corner = |row: &[char], nth: usize| {
                row.iter()
                    .enumerate()
                    .filter(|(_, symbol)| **symbol == '\u{2510}')
                    .nth(nth)
                    .map(|(column, _)| column)
            };
            let divider = right_corner(&row_with("CODEX :: Usage by day"), 0);
            assert!(divider.is_some());
            for cards in ["CODEX LIMITS", "CLAUDE LIMITS"] {
                assert_eq!(
                    right_corner(&row_with(cards), 2),
                    divider,
                    "{cards} at width {width}"
                );
            }
        }
    }

    #[test]
    fn combined_charts_use_their_harness_colors_and_mark_the_selected_one() {
        let mut state = AppState::for_tests();
        state.harness_view = HarnessView::Combined;
        state.usage_focus = Harness::Claude;
        state.harness_themes.claude = AccentTheme::Magenta;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(20)));
        state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
        let backend = ratatui::backend::TestBackend::new(200, 50);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render(frame, &mut state))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let row_text = |y: u16| -> String { (0..200).map(|x| buffer[(x, y)].symbol()).collect() };
        let chart_y = (0..50)
            .find(|y| row_text(*y).contains("CODEX :: Usage by day"))
            .expect("chart row");
        let corners: Vec<u16> = (0..200)
            .filter(|x| buffer[(*x, chart_y)].symbol() == "\u{250c}")
            .collect();
        let [codex_x, claude_x] = corners[..] else {
            panic!("two chart corners: {corners:?}");
        };
        assert_eq!(buffer[(codex_x, chart_y)].fg, Color::Reset);
        assert_eq!(buffer[(claude_x, chart_y)].fg, Color::LightMagenta);

        let codex_colors = state.harness_themes.codex.colors();
        let magenta = AccentTheme::Magenta.colors();
        let mut bar_cells = [0_usize; 2];
        for y in chart_y + 1..50 {
            for x in 0..200 {
                let cell = &buffer[(x, y)];
                if !matches!(cell.symbol(), "\u{2588}" | "\u{2591}") {
                    continue;
                }
                let (side, (normal, bright)) = if x < claude_x {
                    (0, codex_colors)
                } else {
                    (1, magenta)
                };
                assert!(cell.fg == normal || cell.fg == bright, "({x}, {y})");
                bar_cells[side] += 1;
            }
        }
        assert!(bar_cells[0] > 0 && bar_cells[1] > 0, "{bar_cells:?}");

        for harness in [Harness::Codex, Harness::Claude] {
            assert!(state
                .ui_hit_targets
                .iter()
                .any(|target| target.action == UiClickAction::SetUsageFocus(harness)));
        }
    }

    #[test]
    fn selected_harness_cards_share_its_outline_color() {
        let mut state = AppState::for_tests();
        state.harness_view = HarnessView::Combined;
        state.usage_focus = Harness::Claude;
        state.harness_themes.claude = AccentTheme::Magenta;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(20)));
        state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
        let backend = ratatui::backend::TestBackend::new(200, 50);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render(frame, &mut state))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let row_symbols = |y: u16| -> Vec<String> {
            (0..200)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect()
        };
        // The card's top-left corner and the first letter of its title.
        let corner_and_title = |title: &str| {
            let y = (0..50)
                .find(|y| row_symbols(*y).concat().contains(title))
                .unwrap_or_else(|| panic!("row with {title}"));
            let cells = row_symbols(y);
            let corner = cells
                .iter()
                .position(|symbol| symbol == symbols::line::TOP_LEFT)
                .expect("card corner");
            let first = title.chars().next().expect("title").to_string();
            let title_x = (corner..cells.len())
                .find(|x| cells[*x] == first && cells[*x..].concat().starts_with(title))
                .expect("title column");
            let fg = |x: usize| buffer[(u16::try_from(x).expect("column"), y)].fg;
            (fg(corner), fg(title_x))
        };

        let (claude_corner, claude_title) = corner_and_title("CLAUDE LIMITS");
        assert_eq!(claude_corner, Color::LightMagenta);
        assert_ne!(claude_title, Color::LightMagenta, "titles keep their color");
        let (codex_corner, _) = corner_and_title("CODEX LIMITS");
        assert_eq!(codex_corner, Color::Reset);

        let focus_targets = state
            .ui_hit_targets
            .iter()
            .filter(|target| matches!(target.action, UiClickAction::SetUsageFocus(_)))
            .count();
        assert_eq!(focus_targets, 4, "both charts and both card groups");
    }

    #[test]
    fn activity_follows_the_harness_view() {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Activity;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(20)));
        state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(8)));

        // Combined: both harnesses' projects, without the card rows.
        state.harness_view = HarnessView::Combined;
        let text = render_screen_text(&mut state, 160, 60);
        assert!(
            text.contains("[app]") && text.contains("[project-0]"),
            "{text}"
        );
        assert!(!text.contains("TODAY_"), "{text}");

        state.harness_view = HarnessView::Claude;
        let text = render_screen_text(&mut state, 160, 60);
        assert!(
            text.contains("[app]") && !text.contains("[project-0]"),
            "{text}"
        );
        assert!(text.contains("TODAY_"), "{text}");
    }

    #[test]
    fn cost_projects_show_a_selected_row() {
        let mut overrides = crate::pricing::PricingOverrides::default();
        for model in ["gpt-test", "gpt-test-mini"] {
            overrides.codex.insert(
                model.to_string(),
                crate::pricing::PriceOverride {
                    input: 2.0,
                    output: 10.0,
                    cache_read: None,
                    cache_write_5m: None,
                    cache_write_1h: None,
                },
            );
        }
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Cost;
        state.pricing = crate::pricing::Pricing::new(&overrides);
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(20)));
        state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
        // Three Codex projects and one Claude project.
        let text = render_screen_text(&mut state, 200, 50);
        assert!(text.contains("BY PROJECT 1/4"), "{text}");

        // A selection past the end is clamped to the last row.
        state.cost_projects.select(Some(9));
        let backend = ratatui::backend::TestBackend::new(200, 50);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render(frame, &mut state))
            .expect("draw");
        assert_eq!(state.cost_projects.selected(), Some(3));
        let buffer = terminal.backend().buffer();
        let row = (0..50)
            .find(|y| {
                (0..200)
                    .map(|x| buffer[(x, *y)].symbol())
                    .collect::<String>()
                    .contains("BY PROJECT 4/4")
            })
            .expect("project list title");
        // Rows of the list are highlighted only on the selected one.
        let highlighted: Vec<u16> = (row + 1..row + 5)
            .filter(|y| {
                (0..200).any(|x| {
                    buffer[(x, *y)].bg == state.accent_text_color()
                        && buffer[(x, *y)].fg == Color::Black
                })
            })
            .collect();
        assert_eq!(highlighted, vec![row + 4]);
        let rows: Vec<usize> = state
            .ui_hit_targets
            .iter()
            .filter_map(|target| match target.action {
                UiClickAction::SelectCostProject(index) => Some(index),
                _ => None,
            })
            .collect();
        assert_eq!(rows, vec![0, 1, 2, 3]);
    }

    /// Another machine's sync file with one Codex project used today.
    fn peer_file(name: &str, id: &str, cwd: &str, tokens: i64) -> Arc<crate::sync::SyncFile> {
        let now_ms = Utc::now().timestamp_millis();
        let day =
            |zone| crate::usage::cache_day_key_for_timestamp_ms(now_ms, zone).expect("day key");
        let breakdown = crate::usage::TokenBreakdown {
            input: tokens,
            ..Default::default()
        };
        let group = crate::usage::ExportGroup {
            cwd: Some(cwd.to_string()),
            daily: [UsageZone::Local, UsageZone::Utc]
                .into_iter()
                .map(|zone| {
                    (
                        day(zone),
                        crate::usage::DailyTotals {
                            tokens: breakdown,
                            agent_ms: 60_000,
                            agent_runs: 1,
                        },
                    )
                })
                .collect(),
            models: [UsageZone::Local, UsageZone::Utc]
                .into_iter()
                .map(|zone| {
                    (
                        day(zone),
                        std::collections::BTreeMap::from([("peer-model".to_string(), breakdown)]),
                    )
                })
                .collect(),
        };
        Arc::new(crate::sync::SyncFile {
            format: crate::sync::SYNC_FORMAT.to_string(),
            version: crate::sync::SYNC_VERSION,
            machine: crate::sync::MachineInfo {
                id: id.to_string(),
                name: name.to_string(),
                os: "Linux".to_string(),
                llmon: "0.5.4".to_string(),
                utc_offset_minutes: chrono::Local::now().offset().local_minus_utc() / 60,
            },
            generated_at: 1,
            usage: std::collections::BTreeMap::from([("codex".to_string(), vec![group])]),
            sessions: std::collections::BTreeMap::new(),
        })
    }

    fn sync_state_with_peer() -> crate::app::SyncState {
        let (tx, _rx) = tokio::sync::watch::channel(None);
        let settings = crate::sync::SyncSettings {
            dir: std::path::PathBuf::from("/share"),
            machine: crate::sync::MachineInfo {
                id: "00000000000000000000000000000000".to_string(),
                name: "this-pc".to_string(),
                os: "Linux".to_string(),
                llmon: "0.5.4".to_string(),
                utc_offset_minutes: 0,
            },
            share_titles: false,
            ignore: Vec::new(),
            key: None,
        };
        let mut sync = crate::app::SyncState::new(settings, tx, 1);
        sync.peers = vec![peer_file(
            "pc-b",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "/peer/only-project",
            5_000_000,
        )];
        sync
    }

    /// A HISTORY catalog with one project that has `checkout` and one session.
    fn catalog_with_project(checkout: &str) -> crate::read::scan::Catalog {
        let session = crate::read::scan::SessionSummary {
            harness: Harness::Codex,
            file_path: std::path::PathBuf::from("/logs/session.jsonl"),
            session_id: "session".to_string(),
            cwd: checkout.to_string(),
            title: "a session".to_string(),
            started_at_raw: None,
            started_at_label: "2026-09-01 10:00".to_string(),
            started_at_sort_key_ms: 1_000,
            git_branch: None,
            git_commit: None,
            repo_url: None,
            model_provider: None,
            client_version: None,
            model: None,
            subagent_files: Vec::new(),
            remote: None,
        };
        crate::read::scan::Catalog {
            sessions_dir: std::path::PathBuf::from("/logs"),
            projects: vec![crate::read::scan::ProjectRecord {
                stable_id: format!("path:{checkout}"),
                logical_name: "project".to_string(),
                display_path: checkout.to_string(),
                checkouts: vec![checkout.to_string()],
                sessions: vec![session],
                owner_session_count: 1,
                confidence: 100,
                source_flags: crate::read::catalog::SOURCE_OWNER,
                missing: false,
            }],
            files_scanned: 0,
            files_skipped: 0,
        }
    }

    /// The rows of the MODELS block in the project detail, from its heading
    /// to the blank line after it.
    fn project_models_block(text: &str) -> Vec<String> {
        let mut block = Vec::new();
        let mut inside = false;
        for line in text.lines() {
            // The detail pane is the text after the border between the panes.
            let cell = line.rsplit("\u{2502}\u{2502}").next().unwrap_or("");
            let cell = cell
                .trim_matches(|c: char| c == '\u{2502}' || c == ' ')
                .to_string();
            if cell.starts_with("MODELS") {
                inside = true;
            }
            if inside {
                if cell.is_empty() || cell.starts_with("CHECKOUTS") {
                    break;
                }
                block.push(cell);
            }
        }
        block
    }

    #[test]
    fn history_project_detail_lists_the_projects_models() {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Read;
        state.harness_view = HarnessView::Codex;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot_with(10, true)));
        let mut detail_of = |checkout: &str| -> String {
            state.read_browser =
                crate::read::tui::BrowserState::new(catalog_with_project(checkout));
            render_screen_text(&mut state, 160, 45)
        };

        // The synthetic sessions of /work/project-0 used both models.
        let text = detail_of("/work/project-0");
        let block = project_models_block(&text);
        assert_eq!(block[0], "MODELS", "{text}");
        let row = |name: &str| block.iter().find(|row| row.starts_with(name)).cloned();
        assert!(row("gpt-test-mini").is_some(), "{block:?}");
        assert!(
            row("gpt-test ").is_some_and(|row| row.ends_with('%')),
            "{block:?}"
        );
        let shares: f64 = block[1..]
            .iter()
            .filter_map(|row| {
                row.trim_end_matches('%')
                    .rsplit(' ')
                    .next()?
                    .parse::<f64>()
                    .ok()
            })
            .sum();
        assert!((shares - 100.0).abs() < 0.2, "{shares} {block:?}");

        // A project that no log mentions has no models.
        let text = detail_of("/work/other");
        assert_eq!(
            project_models_block(&text),
            vec!["MODELS  --".to_string()],
            "{text}"
        );
    }

    #[test]
    fn history_project_models_follow_the_machine_scope() {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Read;
        state.harness_view = HarnessView::Codex;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot_with(10, true)));
        let mut sync = sync_state_with_peer();
        // The machine has a session in the project, so its scope lists it.
        let mut peer = (*sync.peers[0]).clone();
        peer.sessions.insert(
            "codex".to_string(),
            vec![crate::sync::ExportSession {
                id: "peer-session".to_string(),
                cwd: "/peer/only-project".to_string(),
                started_at: Some("2026-09-02T10:00:00Z".to_string()),
                started_ms: 2_000,
                model: None,
                provider: None,
                client_version: None,
                branch: None,
                commit: None,
                repo: None,
                title: None,
                subagents: 0,
                tokens: Some(5_000_000),
            }],
        );
        sync.apply_scan(crate::sync::PeerScan {
            peers: vec![Arc::new(peer)],
            problems: Vec::new(),
        });
        state.sync = Some(sync);
        crate::app::refresh_merged_usage(&mut state);
        state.read_browser =
            crate::read::tui::BrowserState::new(catalog_with_project("/peer/only-project"));

        // Another machine's project: its model shows under ALL PCS and under
        // that machine, and not under THIS PC.
        let peer_key = crate::sync::PeerKey::of("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        for (scope, expected) in [
            (MachineScope::All, true),
            (MachineScope::Peer(peer_key), true),
            (MachineScope::ThisPc, false),
        ] {
            state.machine_scope = scope;
            let text = render_screen_text(&mut state, 160, 45);
            let block = project_models_block(&text);
            assert_eq!(
                block.iter().any(|row| row.starts_with("peer-model")),
                expected,
                "{scope:?} {block:?}\n{text}"
            );
        }
    }

    #[test]
    fn one_other_machine_can_be_selected() {
        use crate::sync::PeerKey;
        const ID_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        const ID_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Usage;
        state.harness_view = HarnessView::Codex;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot_with(20, true)));
        let local_total = state
            .codex_usage
            .as_ref()
            .expect("snapshot")
            .totals
            .last30_days_tokens;
        let mut sync = sync_state_with_peer();
        sync.peers
            .push(peer_file("pc-a", ID_A, "/peer/a-project", 2_000_000));
        state.sync = Some(sync);
        crate::app::refresh_merged_usage(&mut state);
        let (key_a, key_b) = (PeerKey::of(ID_A), PeerKey::of(ID_B));

        let total = |state: &AppState| {
            state
                .usage_snapshot(Harness::Codex)
                .expect("snapshot")
                .totals
                .last30_days_tokens
        };
        state.machine_scope = MachineScope::All;
        assert_eq!(total(&state), local_total + 7_000_000);
        state.machine_scope = MachineScope::ThisPc;
        assert_eq!(total(&state), local_total);
        // One machine alone: none of this machine's usage, and only its models.
        state.machine_scope = MachineScope::Peer(key_b);
        assert_eq!(total(&state), 5_000_000);
        let models: Vec<String> = state
            .usage_snapshot(Harness::Codex)
            .expect("snapshot")
            .model_daily
            .iter()
            .map(|series| series.model.clone())
            .collect();
        assert_eq!(models, vec!["peer-model".to_string()]);
        state.machine_scope = MachineScope::Peer(key_a);
        assert_eq!(total(&state), 2_000_000);
        // A harness this machine has no snapshot of yet shows nothing, not
        // this machine's usage.
        assert!(state.usage_snapshot(Harness::Claude).is_none());

        // `m` goes round: all, this PC, each machine by name, all again.
        state.machine_scope = MachineScope::All;
        let mut seen = Vec::new();
        for _ in 0..4 {
            state.cycle_machine_scope();
            seen.push(state.machine_scope);
        }
        assert_eq!(
            seen,
            vec![
                MachineScope::ThisPc,
                MachineScope::Peer(key_a),
                MachineScope::Peer(key_b),
                MachineScope::All
            ]
        );

        // The header offers each machine, and the footer names the one shown.
        state.machine_scope = MachineScope::Peer(key_b);
        let text = render_screen_text(&mut state, 200, 45);
        for label in ["ALL PCS (3)", "THIS PC", "pc-a", "pc-b"] {
            assert!(text.contains(label), "{label} in\n{text}");
        }
        assert!(text.contains("PCs [m]: pc-b"), "{text}");
        let scopes: Vec<MachineScope> = state
            .ui_hit_targets
            .iter()
            .filter_map(|target| match target.action {
                UiClickAction::SetMachineScope(scope) => Some(scope),
                _ => None,
            })
            .collect();
        assert_eq!(
            scopes,
            vec![
                MachineScope::All,
                MachineScope::ThisPc,
                MachineScope::Peer(key_a),
                MachineScope::Peer(key_b)
            ]
        );
    }

    #[test]
    fn top_models_cover_the_selected_range() {
        let snapshot = synthetic_codex_snapshot(10);
        let in_range =
            |range| top_models_in_range(&snapshot, Harness::Codex, UsageZone::Local, range);

        let today = in_range(DayRange::Today);
        // The newest synthetic session is half an hour old, so it is today's
        // unless the test runs just after midnight.
        assert!(today.len() <= 1, "{today:?}");
        if let Some(model) = today.first() {
            assert_eq!(model.model, "gpt-test-mini");
            assert_eq!(model.share_percent, 100.0);
        }

        let tokens = |models: &[crate::usage::LocalUsageModel]| -> i64 {
            models.iter().map(|model| model.tokens).sum()
        };
        let (week, month, all) = (
            in_range(DayRange::Last7Days),
            in_range(DayRange::Last30Days),
            in_range(DayRange::AllTime),
        );
        let names: Vec<&str> = week.iter().map(|model| model.model.as_str()).collect();
        assert!(
            names.contains(&"gpt-test") && names.contains(&"gpt-test-mini"),
            "{names:?}"
        );
        assert!(tokens(&today) <= tokens(&week), "{today:?} {week:?}");
        assert!(tokens(&week) <= tokens(&month), "{week:?} {month:?}");
        let pairs = |models: &[crate::usage::LocalUsageModel]| -> Vec<(String, i64)> {
            models
                .iter()
                .map(|model| (model.model.clone(), model.tokens))
                .collect()
        };
        assert_eq!(
            pairs(&month),
            pairs(&all),
            "ten days of logs fit both ranges"
        );
        assert!(week.windows(2).all(|pair| pair[0].tokens >= pair[1].tokens));
        let share: f64 = week.iter().map(|model| model.share_percent).sum();
        assert!((share - 100.0).abs() < 0.2, "{share}");

        // Days are counted in the zone of the chart.
        assert!(
            !top_models_in_range(&snapshot, Harness::Codex, UsageZone::Utc, DayRange::AllTime)
                .is_empty()
        );
    }

    #[test]
    fn the_models_strip_has_a_range_switch() {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Usage;
        state.harness_view = HarnessView::Codex;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(10)));
        let actions = |state: &AppState| -> Vec<DayRange> {
            state
                .ui_hit_targets
                .iter()
                .filter_map(|target| match target.action {
                    UiClickAction::SetTopModelsRange(range) => Some(range),
                    _ => None,
                })
                .collect()
        };

        // Room for every range: one click target for each.
        state.top_models_range = DayRange::Last7Days;
        let text = render_screen_text(&mut state, 160, 45);
        assert!(!text.contains("TOP_MODELS"), "{text}");
        let strip = text
            .lines()
            .find(|line| line.contains("MODELS") && line.contains("TODAY"))
            .unwrap_or_else(|| panic!("no switch in\n{text}"));
        for label in ["TODAY", "7D", "30D", "ALL"] {
            assert!(strip.contains(label), "{strip}");
        }
        assert_eq!(
            actions(&state),
            vec![
                DayRange::Today,
                DayRange::Last7Days,
                DayRange::Last30Days,
                DayRange::AllTime
            ]
        );

        // A narrow strip shows the current range, and a click selects the next.
        state.top_models_range = DayRange::Today;
        state.ui_hit_targets.clear();
        let text = render_screen_text(&mut state, 80, 40);
        let strip = text
            .lines()
            .find(|line| line.contains("MODELS") && line.contains("TODAY"))
            .unwrap_or_else(|| panic!("no switch in\n{text}"));
        assert!(!strip.contains("30D"), "{strip}");
        assert_eq!(actions(&state), vec![DayRange::Last7Days]);
    }

    #[test]
    fn distributed_mode_shows_all_pcs_or_this_pc() {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Usage;
        state.harness_view = HarnessView::Codex;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot_with(20, true)));
        let local_total = state
            .codex_usage
            .as_ref()
            .expect("snapshot")
            .totals
            .last30_days_tokens;
        state.sync = Some(sync_state_with_peer());
        crate::app::refresh_merged_usage(&mut state);

        let total = |state: &AppState| {
            state
                .usage_snapshot(Harness::Codex)
                .expect("snapshot")
                .totals
                .last30_days_tokens
        };
        state.machine_scope = MachineScope::All;
        assert_eq!(total(&state), local_total + 5_000_000);
        state.machine_scope = MachineScope::ThisPc;
        assert_eq!(total(&state), local_total);

        // The header says whose usage it is and offers the switch.
        state.machine_scope = MachineScope::All;
        let text = render_screen_text(&mut state, 160, 45);
        assert!(
            text.contains("ALL PCS (2)") && text.contains("THIS PC"),
            "{text}"
        );
        assert!(text.contains("PCs [m]: all"), "{text}");
        let scopes: Vec<MachineScope> = state
            .ui_hit_targets
            .iter()
            .filter_map(|target| match target.action {
                UiClickAction::SetMachineScope(scope) => Some(scope),
                _ => None,
            })
            .collect();
        assert_eq!(
            scopes,
            vec![
                MachineScope::All,
                MachineScope::ThisPc,
                MachineScope::Peer(crate::sync::PeerKey::of("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"))
            ],
            "one pill for each other machine"
        );

        // COST lists the other machine's project; THIS PC leaves it out.
        state.active_screen = ActiveScreen::Cost;
        state.pricing = {
            let mut overrides = crate::pricing::PricingOverrides::default();
            overrides.codex.insert(
                "peer-model".to_string(),
                crate::pricing::PriceOverride {
                    input: 1.0,
                    output: 1.0,
                    cache_read: None,
                    cache_write_5m: None,
                    cache_write_1h: None,
                },
            );
            crate::pricing::Pricing::new(&overrides)
        };
        let all = render_screen_text(&mut state, 160, 45);
        assert!(all.contains("/peer/only-project"), "{all}");
        // Each machine's share, with how old its data is.
        assert!(all.contains("BY MACHINE"), "{all}");
        assert!(all.contains("this-pc (this PC)"), "{all}");
        assert!(
            all.lines().any(|line| line.contains("pc-b")
                && line.contains("ago")
                && line.contains("Linux")),
            "{all}"
        );
        state.machine_scope = MachineScope::ThisPc;
        let this = render_screen_text(&mut state, 160, 45);
        assert!(!this.contains("/peer/only-project"), "{this}");
        assert!(!this.contains("BY MACHINE"), "{this}");

        // Without distributed mode there are no pills and no hint.
        let mut plain = AppState::for_tests();
        plain.codex_usage = Some(Arc::new(synthetic_codex_snapshot(5)));
        let plain_text = render_screen_text(&mut plain, 160, 45);
        assert!(!plain_text.contains("ALL PCS") && !plain_text.contains("PCs [m]"));
    }

    /// A session of `harness` in `cwd`, for the history tests.
    fn history_session(
        harness: Harness,
        id: &str,
        cwd: &str,
        ms: i64,
    ) -> crate::read::scan::SessionSummary {
        crate::read::scan::SessionSummary {
            harness,
            file_path: std::path::PathBuf::from(format!("/logs/{id}.jsonl")),
            session_id: id.to_string(),
            cwd: cwd.to_string(),
            title: format!("title of {id}"),
            started_at_raw: None,
            started_at_label: "2026-09-01 10:00".to_string(),
            started_at_sort_key_ms: ms,
            git_branch: None,
            git_commit: None,
            repo_url: None,
            model_provider: None,
            client_version: None,
            model: None,
            subagent_files: Vec::new(),
            remote: None,
        }
    }

    fn history_project(
        cwd: &str,
        sessions: Vec<crate::read::scan::SessionSummary>,
    ) -> crate::read::scan::ProjectRecord {
        crate::read::scan::ProjectRecord {
            stable_id: format!("path:{cwd}"),
            logical_name: cwd.rsplit('/').next().unwrap_or(cwd).to_string(),
            display_path: cwd.to_string(),
            checkouts: vec![cwd.to_string()],
            owner_session_count: sessions.len(),
            sessions,
            confidence: 100,
            source_flags: crate::read::catalog::SOURCE_OWNER,
            missing: false,
        }
    }

    /// The history screen over one project that several harnesses worked in
    /// and one that only Grok did.
    fn history_state_with_mixed_projects() -> AppState {
        let mixed = history_project(
            "/work/mixed",
            vec![
                history_session(Harness::Codex, "cx", "/work/mixed", 4_000),
                history_session(Harness::Claude, "cl", "/work/mixed", 3_000),
                history_session(Harness::Antigravity, "ag", "/work/mixed", 2_000),
            ],
        );
        let solo = history_project(
            "/work/solo",
            vec![history_session(Harness::Grok, "gk", "/work/solo", 1_000)],
        );
        let catalog = crate::read::scan::Catalog {
            sessions_dir: std::path::PathBuf::from("/logs"),
            projects: vec![mixed, solo],
            files_scanned: 4,
            files_skipped: 0,
        };
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Read;
        state.read_browser = crate::read::tui::BrowserState::new(catalog);
        state.harness_themes.codex = AccentTheme::Cyan;
        state.harness_themes.claude = AccentTheme::Magenta;
        state.harness_themes.antigravity = AccentTheme::Green;
        state.harness_themes.grok = AccentTheme::Yellow;
        state
    }

    /// Foreground color of the first cell of `word` on the first row of the
    /// screen that has it at or after column `from_column` (and the row).
    fn word_color(
        state: &mut AppState,
        width: u16,
        height: u16,
        line_has: &str,
        word: &str,
    ) -> Option<ratatui::style::Color> {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal.draw(|frame| render(frame, state)).expect("draw");
        let buffer = terminal.backend().buffer();
        for y in 0..height {
            let row: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
            if !row.contains(line_has) {
                continue;
            }
            // The frame's border characters are wider than a byte: count chars.
            if let Some(offset) = row.rfind(word) {
                let x = row[..offset].chars().count();
                return Some(buffer[(u16::try_from(x).ok()?, y)].fg);
            }
        }
        None
    }

    #[test]
    fn history_names_the_harnesses_of_each_project_in_the_list_and_the_detail() {
        let mut state = history_state_with_mixed_projects();
        let text = render_screen_text(&mut state, 160, 40);
        // The project list is the left half of a line, the detail the right.
        let row = |needle: &str| {
            text.lines()
                .find(|line| line.contains(needle))
                .and_then(|line| line.split("\u{2502}\u{2502}").next())
                .unwrap_or_else(|| panic!("no row with {needle}: {text}"))
                .to_string()
        };
        // Each project row ends with the tags of the harnesses that worked in it.
        let mixed = row("/work/mixed");
        assert!(mixed.contains("CODEX CLAUDE AGY"), "{mixed}");
        assert!(!mixed.contains("GROK"), "{mixed}");
        let solo = row("/work/solo");
        assert!(solo.contains("GROK"), "{solo}");
        assert!(!solo.contains("CODEX") && !solo.contains("AGY"), "{solo}");
        // The detail says which harnesses and how many sessions each.
        assert!(
            text.contains("HARNESSES  CODEX 1  CLAUDE 1  AGY 1"),
            "{text}"
        );
        // Every recent session names its harness.
        for line in [
            "CODEX   2026-09-01 10:00  title of cx",
            "CLAUDE  2026-09-01 10:00  title of cl",
            "AGY     2026-09-01 10:00  title of ag",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
    }

    #[test]
    fn history_tags_use_the_harness_theme_colors_and_the_highlight_on_the_selected_row() {
        let mut state = history_state_with_mixed_projects();
        let theme = |harness: Harness| state.harness_themes.get(harness).text_color();
        let (codex, claude, antigravity, grok) = (
            theme(Harness::Codex),
            theme(Harness::Claude),
            theme(Harness::Antigravity),
            theme(Harness::Grok),
        );
        assert!(
            [codex, claude, antigravity, grok]
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                == 4,
            "the test needs four different colors"
        );
        // The unselected project's tag is in its harness's color.
        assert_eq!(
            word_color(&mut state, 160, 40, "/work/solo", "GROK"),
            Some(grok)
        );
        // In the detail, each harness is in its own color.
        assert_eq!(
            word_color(&mut state, 160, 40, "HARNESSES", "CLAUDE"),
            Some(claude)
        );
        assert_eq!(
            word_color(&mut state, 160, 40, "HARNESSES", "AGY"),
            Some(antigravity)
        );
        // The selected project's row keeps the highlight's colors.
        assert_eq!(
            word_color(&mut state, 160, 40, "/work/mixed", "CODEX"),
            Some(ratatui::style::Color::Black)
        );
        // Changing a harness's theme changes its tag.
        state.harness_themes.grok = AccentTheme::Red;
        assert_eq!(
            word_color(&mut state, 160, 40, "/work/solo", "GROK"),
            Some(state.harness_themes.grok.text_color())
        );
    }

    #[test]
    fn history_tags_are_two_letters_in_a_narrow_list_and_absent_for_one_harness() {
        let mut state = history_state_with_mixed_projects();
        // A narrow screen: the list is too narrow for the full names.
        let narrow = render_screen_text(&mut state, 96, 40);
        let mixed = narrow
            .lines()
            .find(|line| line.contains("/work/mixed"))
            .and_then(|line| line.split("\u{2502}\u{2502}").next())
            .expect("mixed row");
        assert!(mixed.contains("CX CL AG"), "{narrow}");
        assert!(!mixed.contains("CODEX"), "{mixed}");

        // A view of one harness would only repeat it: no tags, no HARNESSES.
        state.harness_view = HarnessView::single(Harness::Codex);
        let one = render_screen_text(&mut state, 160, 40);
        let mixed = one
            .lines()
            .find(|line| line.contains("/work/mixed"))
            .and_then(|line| line.split("\u{2502}\u{2502}").next())
            .expect("mixed row");
        assert!(!mixed.contains("CODEX") && !mixed.contains("CX"), "{mixed}");
        assert!(!one.contains("HARNESSES"), "{one}");
        assert!(!one.contains("/work/solo"), "{one}");
    }

    #[test]
    fn history_lists_sessions_of_other_machines_with_their_machine() {
        use crate::read::scan::{Catalog, ProjectRecord, SessionSummary};
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

        let local = SessionSummary {
            harness: Harness::Codex,
            file_path: std::path::PathBuf::from("/logs/local.jsonl"),
            session_id: "local-session".to_string(),
            cwd: "/work/app".to_string(),
            title: "local title".to_string(),
            started_at_raw: None,
            started_at_label: "2026-09-01 10:00".to_string(),
            started_at_sort_key_ms: 1_000,
            git_branch: None,
            git_commit: None,
            repo_url: None,
            model_provider: None,
            client_version: None,
            model: None,
            subagent_files: Vec::new(),
            remote: None,
        };
        let catalog = Catalog {
            sessions_dir: std::path::PathBuf::from("/logs"),
            projects: vec![ProjectRecord {
                stable_id: "path:/work/app".to_string(),
                logical_name: "app".to_string(),
                display_path: "/work/app".to_string(),
                checkouts: vec!["/work/app".to_string()],
                sessions: vec![local],
                owner_session_count: 1,
                confidence: 100,
                source_flags: crate::read::catalog::SOURCE_OWNER,
                missing: false,
            }],
            files_scanned: 1,
            files_skipped: 0,
        };
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Read;
        state.read_browser = crate::read::tui::BrowserState::new(catalog);
        let mut sync = sync_state_with_peer();
        let session = |id: &str, started_ms: i64| crate::sync::ExportSession {
            id: id.to_string(),
            cwd: "/work/app".to_string(),
            started_at: Some("2026-09-02T10:00:00Z".to_string()),
            started_ms,
            model: Some("claude-opus-5-5".to_string()),
            provider: None,
            client_version: None,
            branch: Some("feature".to_string()),
            commit: None,
            repo: None,
            title: None,
            subagents: 1,
            tokens: Some(4_321),
        };
        let mut peer = (*sync.peers[0]).clone();
        peer.sessions.insert(
            "claude".to_string(),
            vec![
                session("remote-session-1", 3_000),
                session("remote-session-2", 2_000),
            ],
        );
        let key = peer.machine.key();
        sync.apply_scan(crate::sync::PeerScan {
            peers: vec![Arc::new(peer)],
            problems: Vec::new(),
        });
        state.sync = Some(sync);
        let press = |state: &mut AppState, code: KeyCode| {
            let _ = crate::read::tui::handle_event(
                &mut state.read_browser,
                Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            );
        };

        // The project list carries the pills and the machines of the project.
        let projects = render_screen_text(&mut state, 160, 45);
        assert!(projects.contains("ALL PCS (2)"), "{projects}");
        assert!(
            projects.contains("MACHINES  pc-b, this-pc (this PC)"),
            "{projects}"
        );
        assert!(
            projects.contains("OTHER_MACHINES  2 sessions / 8,642 tokens"),
            "{projects}"
        );

        // The sessions of all machines, newest first, each with its machine.
        press(&mut state, KeyCode::Enter);
        let sessions = render_screen_text(&mut state, 160, 45);
        let has_row = |machine_columns: &str, title: &str| {
            sessions
                .lines()
                .any(|line| line.contains(machine_columns) && line.contains(title))
        };
        assert!(has_row("CLAUDE  pc-b", "Session remote-s"), "{sessions}");
        assert!(has_row("CODEX   this-pc", "local title"), "{sessions}");
        // The first (newest) session is remote: its detail says where it is.
        assert!(sessions.contains("MACHINE  pc-b (Linux)"), "{sessions}");
        assert!(
            sessions.contains("RESUME  on pc-b: claude --resume remote-session-1"),
            "{sessions}"
        );
        assert!(sessions.contains("PROJECT  /work/app"), "{sessions}");
        assert!(sessions.contains("TOKENS  4,321"), "{sessions}");
        assert!(sessions.contains("The log is on pc-b"), "{sessions}");
        assert!(
            !sessions.contains("/logs/"),
            "no log path of a remote session: {sessions}"
        );

        // A local session is marked as this machine's.
        press(&mut state, KeyCode::Down);
        press(&mut state, KeyCode::Down);
        let local_detail = render_screen_text(&mut state, 160, 45);
        assert!(
            local_detail.contains("MACHINE  this-pc (this PC)"),
            "{local_detail}"
        );
        assert!(
            local_detail.contains("PATH  /logs/local.jsonl"),
            "{local_detail}"
        );

        // THIS PC lists only this machine's sessions, with no machine names
        // on rows that do not need one.
        state.machine_scope = MachineScope::ThisPc;
        let this = render_screen_text(&mut state, 160, 45);
        assert!(!this.contains("remote-s"), "{this}");
        assert!(this.contains("local title"), "{this}");

        // One other machine alone lists its sessions and none of this one's.
        state.machine_scope = MachineScope::Peer(key);
        let only = render_screen_text(&mut state, 160, 45);
        assert!(only.contains("remote-s"), "{only}");
        assert!(!only.contains("local title"), "{only}");
    }

    #[test]
    fn usage_help_popup_fits_every_line() {
        let mut state = AppState::for_tests();
        state.show_help = true;
        let text = render_screen_text(&mut state, 120, 40);
        assert!(text.contains("x    - select Codex/Claude"), "{text}");
        assert!(text.contains("q    - quit (confirm)"), "{text}");
    }

    #[test]
    fn token_heading_labels_sit_over_their_columns() {
        // Wide charts show the full labels, narrow ones the short labels.
        for (width, height, label) in [(200_u16, 50_u16, "NON-CACHED"), (120, 40, "NC")] {
            let mut state = AppState::for_tests();
            state.harness_view = HarnessView::Combined;
            state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(20)));
            state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
            let text = render_screen_text(&mut state, width, height);
            let rows: Vec<Vec<char>> = text.lines().map(|line| line.chars().collect()).collect();
            let heading_y = rows
                .iter()
                .position(|row| {
                    row.iter()
                        .collect::<String>()
                        .contains("CODEX :: Usage by day")
                })
                .expect("chart heading");
            let heading = &rows[heading_y];
            assert!(heading.iter().collect::<String>().contains(label));
            let divider = heading
                .iter()
                .position(|symbol| *symbol == '\u{2510}')
                .expect("codex chart corner");
            for (from, to) in [(0, divider), (divider + 1, heading.len())] {
                // Value separators are " / "; date labels have bare slashes.
                let separators = |row: &[char]| -> Vec<usize> {
                    (from + 1..to - 1)
                        .filter(|x| row[*x] == '/' && row[x - 1] == ' ' && row[x + 1] == ' ')
                        .collect()
                };
                let data = rows[heading_y + 1..]
                    .iter()
                    .find(|row| !separators(row).is_empty())
                    .expect("a row with token columns");
                // Every value separator has a heading separator above it.
                for x in separators(data) {
                    assert_eq!(heading[x], '/', "column {x} at width {width}");
                }
                // The last label ends where the last value ends.
                let last = |row: &[char]| {
                    (from..to)
                        .rev()
                        .find(|x| row[*x].is_ascii_alphanumeric())
                        .expect("text")
                };
                assert_eq!(last(heading), last(data), "width {width}");
            }
        }
    }

    #[test]
    fn left_title_shortens_before_the_token_heading() {
        let area = Rect::new(0, 0, 60, 10);
        let full = "CODEX :: Usage by day :: < 1-10 / 20";
        let essential = "CODEX :: Usage by day";
        assert_eq!(fitted_left_title(full, essential, area, None), full);
        assert_eq!(fitted_left_title(full, essential, area, Some(50)), full);
        assert_eq!(
            fitted_left_title(full, essential, area, Some(30)),
            essential
        );
        assert_eq!(
            fitted_left_title(full, essential, area, Some(12)),
            // " CODEX :: " ends at column 10, one border cell before the heading.
            "CODEX ::"
        );
    }

    #[test]
    fn reset_countdown_is_compact() {
        assert_eq!(format_reset_countdown(-5), "0m");
        assert_eq!(format_reset_countdown(45 * 60), "45m");
        assert_eq!(format_reset_countdown(2 * 3_600 + 5 * 60), "2h05m");
        assert_eq!(format_reset_countdown(6 * 86_400 + 23 * 3_600), "6d23h");
    }

    #[test]
    fn viewport_bounds_move_from_newest_to_older_periods() {
        assert_eq!(viewport_bounds(30, 10, 0), (20, 30));
        assert_eq!(viewport_bounds(30, 10, 1), (19, 29));
        assert_eq!(viewport_bounds(30, 10, 99), (0, 10));
        assert_eq!(viewport_bounds(5, 10, 3), (0, 5));
        assert_eq!(viewport_bounds(0, 10, 0), (0, 0));
    }

    #[test]
    fn right_aligned_control_targets_follow_rendered_segments() {
        let targets = right_aligned_targets(
            Rect::new(10, 3, 30, 1),
            &[
                ("VIEW ", None),
                (
                    " TOKENS ",
                    Some(UiClickAction::SetMetric(UsageMetric::Tokens)),
                ),
                (" TIME ", Some(UiClickAction::SetMetric(UsageMetric::Time))),
            ],
        );

        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].area, Rect::new(26, 3, 8, 1));
        assert_eq!(targets[1].area, Rect::new(34, 3, 6, 1));
    }

    #[test]
    fn inset_header_control_row_moves_content_and_targets_together() {
        let row = inset_header_area(Rect::new(10, 3, 30, 1));
        assert_eq!(row, Rect::new(11, 3, 28, 1));
        let targets = right_aligned_targets(
            row,
            &[
                (
                    " TOKENS ",
                    Some(UiClickAction::SetMetric(UsageMetric::Tokens)),
                ),
                (" TIME ", Some(UiClickAction::SetMetric(UsageMetric::Time))),
            ],
        );
        assert_eq!(targets[0].area, Rect::new(25, 3, 8, 1));
        assert_eq!(targets[1].area, Rect::new(33, 3, 6, 1));
        for width in 0..=2 {
            let area = inset_header_area(Rect::new(10, 3, width, 1));
            assert_eq!(area.x, 10 + u16::from(width > 0));
            assert_eq!(area.width, 0);
        }
    }

    #[test]
    fn right_aligned_control_targets_are_disabled_when_clipped() {
        let targets = right_aligned_targets(
            Rect::new(0, 0, 4, 1),
            &[(
                " TOKENS ",
                Some(UiClickAction::SetMetric(UsageMetric::Tokens)),
            )],
        );
        assert!(targets.is_empty());
    }

    #[test]
    fn navigation_tabs_are_clickable_on_the_outer_border() {
        let (title, targets) = navigation_title(
            Rect::new(4, 2, 80, 20),
            ActiveScreen::Activity,
            HarnessPage::First,
        );

        assert_eq!(title.width(), 58);
        let expected = [
            (26, 7, ActiveScreen::Usage),
            (33, 8, ActiveScreen::Models),
            (41, 6, ActiveScreen::Cost),
            (47, 9, ActiveScreen::ApiStat),
            (56, 10, ActiveScreen::Activity),
            (66, 8, ActiveScreen::LimitResets),
            (74, 9, ActiveScreen::Read),
        ];
        assert_eq!(targets.len(), expected.len());
        for (target, (x, width, screen)) in targets.iter().zip(expected) {
            assert_eq!(target.area, Rect::new(x, 2, width, 1));
            assert_eq!(target.action, UiClickAction::SetScreen(screen));
        }
    }

    #[test]
    fn api_stats_outer_title_matches_usage() {
        assert_eq!(
            app_title(),
            format!(" llmon :: {} ", env!("CARGO_PKG_VERSION"))
        );
        let (navigation, targets) = navigation_title(
            Rect::new(0, 0, 80, 24),
            ActiveScreen::ApiStat,
            HarnessPage::First,
        );
        assert_eq!(navigation.width(), 58);
        assert_eq!(targets.len(), 7);
    }

    #[test]
    fn api_stat_controls_reserve_the_same_reset_summary_row_as_usage() {
        let summary = "1 available | earliest expires Aug 13, 02:39";

        assert_eq!(
            api_stat_controls_height(Some(summary), 100),
            usage_controls_height(Some(summary), 100, Some(7))
        );
    }

    #[test]
    fn today_card_title_includes_the_current_date_and_time() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(DisplayStyle::Classic, &system_locale);
        let now = NaiveDate::from_ymd_opt(2026, 7, 22)
            .unwrap()
            .and_hms_opt(14, 35, 0)
            .unwrap();

        assert_eq!(today_card_title(formatter, now), "TODAY_2026-07-22_14:35");

        for style in [DisplayStyle::SystemCompact, DisplayStyle::SystemFull] {
            let formatter = DisplayFormatter::new(style, &system_locale);
            assert_eq!(today_card_title(formatter, now), "TODAY_07/22/2026_14:35");
        }
    }

    #[test]
    fn api_stats_summary_respects_display_style() {
        let system_locale = crate::locale::SystemLocale::default();
        let classic = DisplayFormatter::new(DisplayStyle::Classic, &system_locale);
        let compact = DisplayFormatter::new(DisplayStyle::SystemCompact, &system_locale);
        let full = DisplayFormatter::new(DisplayStyle::SystemFull, &system_locale);

        assert_eq!(
            format_optional_account_tokens(Some(8_206_591_409), classic),
            "8,206,591,409"
        );
        assert_eq!(
            format_optional_account_tokens(Some(8_206_591_409), compact),
            "8.21B"
        );
        assert_eq!(
            format_optional_account_tokens(Some(8_206_591_409), full),
            "8 206 591 409"
        );
        assert_eq!(format_account_duration(42_168), "11h 42m 48s");
    }

    #[test]
    fn api_stats_grouping_sums_reported_days_by_local_period() {
        let buckets = vec![
            crate::providers::codex::rpc::DailyUsageBucket {
                start_date: "2026-07-31".to_string(),
                tokens: 10,
            },
            crate::providers::codex::rpc::DailyUsageBucket {
                start_date: "2026-08-01".to_string(),
                tokens: 20,
            },
            crate::providers::codex::rpc::DailyUsageBucket {
                start_date: "2026-08-03".to_string(),
                tokens: 30,
            },
        ];

        let days = aggregate_api_stat_points(&buckets, ApiStatGrouping::Day, Weekday::Mon);
        assert_eq!(days.len(), 3);
        let weeks = aggregate_api_stat_points(&buckets, ApiStatGrouping::Week, Weekday::Mon);
        assert_eq!(weeks.len(), 2);
        assert_eq!(weeks[0].start.to_string(), "2026-07-27");
        assert_eq!(weeks[0].end.to_string(), "2026-08-02");
        assert_eq!(weeks[0].tokens, 30);
        assert_eq!(weeks[0].active_days, 2);
        assert_eq!(weeks[1].tokens, 30);

        let months = aggregate_api_stat_points(&buckets, ApiStatGrouping::Month, Weekday::Mon);
        assert_eq!(months.len(), 2);
        assert_eq!(months[0].start.to_string(), "2026-07-01");
        assert_eq!(months[0].end.to_string(), "2026-07-31");
        assert_eq!(months[0].tokens, 10);
        assert_eq!(months[1].tokens, 50);
    }

    #[test]
    fn api_stats_week_grouping_is_always_iso_monday() {
        let buckets = vec![crate::providers::codex::rpc::DailyUsageBucket {
            start_date: "2026-08-02".to_string(),
            tokens: 42,
        }];
        let monday = aggregate_api_stat_points(&buckets, ApiStatGrouping::Week, Weekday::Mon);
        let sunday = aggregate_api_stat_points(&buckets, ApiStatGrouping::Week, Weekday::Sun);
        assert_eq!(monday[0].start.to_string(), "2026-07-27");
        assert_eq!(sunday[0].start.to_string(), "2026-07-27");
    }

    #[test]
    fn api_stats_week_label_keeps_both_months() {
        let locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(DisplayStyle::Classic, &locale);
        let point = ApiStatPoint {
            start: NaiveDate::from_ymd_opt(2026, 3, 30).unwrap(),
            end: NaiveDate::from_ymd_opt(2026, 4, 5).unwrap(),
            tokens: 42,
            active_days: 1,
        };

        assert_eq!(
            format_api_stat_point_label(&point, ApiStatGrouping::Week, formatter),
            "W14 (Mar 30-Apr 5)"
        );
    }

    #[test]
    fn usage_week_grouping_uses_iso_week_number_and_range() {
        let days = vec![
            UsageDay {
                day: "2026-04-05".to_string(),
                input_tokens: 8,
                cache_write_tokens: 0,
                cache_read_tokens: 2,
                output_tokens: 2,
                total_tokens: 12,
                agent_time_ms: 100,
                agent_runs: 1,
            },
            UsageDay {
                day: "2026-04-06".to_string(),
                input_tokens: 17,
                cache_write_tokens: 0,
                cache_read_tokens: 3,
                output_tokens: 4,
                total_tokens: 24,
                agent_time_ms: 200,
                agent_runs: 2,
            },
        ];
        let grouped = aggregate_usage_days(&days, ChartRange::Week);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].day, "2026-03-30");
        assert_eq!(grouped[1].day, "2026-04-06");

        let locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(DisplayStyle::Classic, &locale);
        let label = format_usage_period_label(
            NaiveDate::from_ymd_opt(2026, 3, 30).unwrap(),
            ChartRange::Week,
            formatter,
            false,
        );
        assert_eq!(label, "W14 (Mar 30-Apr 5)");
    }

    #[test]
    fn chart_scrollbar_reserves_only_the_requested_edge() {
        let area = Rect::new(10, 20, 40, 12);
        assert_eq!(
            reserve_chart_scrollbar(area, ChartScrollbarAxis::Vertical, true),
            (Rect::new(10, 20, 38, 12), Some(Rect::new(49, 20, 1, 12)))
        );
        assert_eq!(
            reserve_chart_scrollbar(area, ChartScrollbarAxis::Horizontal, true),
            (Rect::new(10, 20, 40, 10), Some(Rect::new(10, 31, 40, 1)))
        );
        assert_eq!(
            reserve_chart_scrollbar(area, ChartScrollbarAxis::Vertical, false),
            (area, None)
        );
    }

    #[test]
    fn scrollbar_thumbs_use_inverted_spaces() {
        let (horizontal_char, horizontal_style) = chart_scrollbar_cell(true);
        assert_eq!(horizontal_char, ' ');
        assert_eq!(horizontal_style.bg, Some(Color::White));

        let (vertical_char, vertical_style) = chart_scrollbar_cell(true);
        assert_eq!(vertical_char, ' ');
        assert_eq!(vertical_style.bg, Some(Color::White));

        let (track_char, track_style) = chart_scrollbar_cell(false);
        assert_eq!(track_char, '.');
        assert_eq!(track_style.fg, Some(Color::DarkGray));
    }

    #[test]
    fn vertical_bar_capacity_prefers_wider_columns() {
        assert_eq!(preferred_vertical_bar_width(40), 1);
        assert_eq!(preferred_vertical_bar_width(80), 2);
        assert_eq!(preferred_vertical_bar_width(160), 3);
        assert_eq!(vertical_bar_capacity(40), 20);
        assert_eq!(vertical_bar_capacity(80), 27);
        assert_eq!(vertical_bar_capacity(160), 40);
        assert_eq!(compute_bar_layout(Rect::new(0, 0, 160, 10), 40), (3, 1));
    }

    #[test]
    fn the_second_page_shows_its_two_harnesses_and_hides_account_screens() {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Usage;
        state.set_harness_page(HarnessPage::Second);
        let text = render_screen_text(&mut state, 160, 44);
        assert!(text.contains("COMBINED"), "{text}");
        assert!(text.contains("ANTIGRAVITY LIMITS"), "{text}");
        assert!(text.contains("GROK LIMITS"), "{text}");
        assert!(text.contains("GROK :: Usage by day"), "{text}");
        assert!(!text.contains("CODEX LIMITS"), "{text}");
        assert!(!text.contains("APISTAT"), "{text}");
        // The limits cards say so, with their text visible.
        assert!(text.contains("Not available"), "{text}");

        // The page pills are clickable, and the harness pills follow the page.
        assert!(state.ui_hit_targets.iter().any(|target| matches!(
            target.action,
            UiClickAction::SetHarnessPage(HarnessPage::First)
        )));
        assert!(state.ui_hit_targets.iter().any(|target| matches!(
            target.action,
            UiClickAction::SetHarnessView(HarnessView::Grok)
        )));
        assert!(!state.ui_hit_targets.iter().any(|target| matches!(
            target.action,
            UiClickAction::SetHarnessView(HarnessView::Codex)
        )));

        state.set_harness_page(HarnessPage::First);
        let text = render_screen_text(&mut state, 160, 44);
        assert!(text.contains("CODEX LIMITS"), "{text}");
        assert!(text.contains("APISTAT"), "{text}");
    }

    /// The rows where cards and charts start: the page switch must not move them.
    fn usage_layout_rows(text: &str) -> Vec<usize> {
        text.lines()
            .enumerate()
            .filter(|(_, line)| {
                let card_top = line.contains("LIMI") && line.contains('\u{250c}');
                (card_top && !line.contains("llmon ::")) || line.contains("Usage by day")
            })
            .map(|(row, _)| row)
            .collect()
    }

    #[test]
    fn the_cards_are_at_the_same_level_on_both_pages() {
        for (width, height) in [(120, 40), (150, 44), (200, 50)] {
            for view in [
                HarnessView::Combined,
                HarnessView::Codex,
                HarnessView::Claude,
            ] {
                let mut state = AppState::for_tests();
                state.active_screen = ActiveScreen::Usage;
                // Codex has a limit reset line; the other tools have no limits.
                state.limits = Some(synthetic_codex_limits());
                state.claude_limits = Some(synthetic_claude_limits());
                state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(45)));
                state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(12)));
                state.antigravity_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
                state.grok_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
                state.harness_view = view;
                let first = render_screen_text(&mut state, width, height);
                state.set_harness_page(HarnessPage::Second);
                let second = render_screen_text(&mut state, width, height);
                let first_rows = usage_layout_rows(&first);
                assert!(first_rows.len() >= 2, "{view:?} {width}x{height}\n{first}");
                assert_eq!(
                    first_rows,
                    usage_layout_rows(&second),
                    "{view:?} {width}x{height}\n{first}\n{second}"
                );
            }
        }
    }

    #[test]
    fn the_other_screens_do_not_move_when_the_page_changes() {
        // COST is left out: its tables follow the priced models, which differ.
        for screen in [ActiveScreen::Models, ActiveScreen::Activity] {
            for view in [HarnessView::Combined, HarnessView::Codex] {
                let mut state = AppState::for_tests();
                state.active_screen = screen;
                // The same usage on every harness, so only the page differs.
                for slot in 0..4 {
                    let snapshot = Some(Arc::new(synthetic_claude_snapshot(12)));
                    match slot {
                        0 => state.codex_usage = snapshot,
                        1 => state.claude_usage = snapshot,
                        2 => state.antigravity_usage = snapshot,
                        _ => state.grok_usage = snapshot,
                    }
                }
                state.harness_view = view;
                let rows = |text: &str| -> Vec<usize> {
                    text.lines()
                        .enumerate()
                        .filter(|(_, line)| line.contains('\u{250c}') && !line.contains("llmon ::"))
                        .map(|(row, _)| row)
                        .collect()
                };
                let first = render_screen_text(&mut state, 150, 46);
                state.set_harness_page(HarnessPage::Second);
                let second = render_screen_text(&mut state, 150, 46);
                assert_eq!(
                    rows(&first),
                    rows(&second),
                    "{screen:?} {view:?}\n{first}\n{second}"
                );
            }
        }
    }

    /// A state with usage for all four harnesses, on the ALL page.
    fn all_page_state() -> AppState {
        let mut state = AppState::for_tests();
        state.active_screen = ActiveScreen::Usage;
        state.codex_usage = Some(Arc::new(synthetic_codex_snapshot(45)));
        state.claude_usage = Some(Arc::new(synthetic_claude_snapshot(12)));
        state.antigravity_usage = Some(Arc::new(synthetic_claude_snapshot(8)));
        state.grok_usage = Some(Arc::new(synthetic_claude_snapshot(9)));
        state.limits = Some(synthetic_codex_limits());
        state.claude_limits = Some(synthetic_claude_limits());
        state.set_harness_page(HarnessPage::All);
        state
    }

    fn rows_with(text: &str, needle: &str) -> Vec<usize> {
        text.lines()
            .enumerate()
            .filter(|(_, line)| line.contains(needle))
            .map(|(row, _)| row)
            .collect()
    }

    #[test]
    fn the_all_page_is_a_two_by_two_grid_of_the_four_harnesses() {
        let mut state = all_page_state();
        let text = render_screen_text(&mut state, 200, 62);

        // Cards: Codex and Antigravity on one line, Claude and Grok on the
        // next, the left one first.
        let codex = rows_with(&text, "CODEX LIMITS");
        let antigravity = rows_with(&text, "ANTIGRAVITY LIMITS");
        let claude = rows_with(&text, "CLAUDE LIMITS");
        let grok = rows_with(&text, "GROK LIMITS");
        assert_eq!(codex.len(), 1, "{text}");
        assert_eq!(codex, antigravity, "{text}");
        assert_eq!(claude, grok, "{text}");
        assert!(codex[0] < claude[0], "{text}");
        let line = text.lines().nth(codex[0]).expect("row");
        assert!(
            line.find("CODEX LIMITS") < line.find("ANTIGRAVITY LIMITS"),
            "{line}"
        );
        // Three cards each: limits, today, and the cache hit rate; nothing of
        // the six-card row is left.
        assert_eq!(rows_with(&text, "CACHE_HIT_RATE").len(), 2, "{text}");
        for gone in ["LAST_7_DAYS", "LAST_30_DAYS", "PEAK_DAY"] {
            assert!(!text.contains(gone), "{gone} on the ALL page\n{text}");
        }
        assert_eq!(
            text.matches("TODAY_").count(),
            4,
            "one today card per harness\n{text}"
        );

        // Charts: the same two rows, under the cards, as tall as each other.
        let top_charts = rows_with(&text, "CODEX :: Usage by day");
        let bottom_charts = rows_with(&text, "CLAUDE :: Usage by day");
        assert_eq!(top_charts, rows_with(&text, "ANTIGRAVITY :: Usage by day"));
        assert_eq!(bottom_charts, rows_with(&text, "GROK :: Usage by day"));
        assert!(claude[0] < top_charts[0] && top_charts[0] < bottom_charts[0]);
        let strips = rows_with(&text, "MODELS   ");
        assert_eq!(strips.len(), 2, "{text}");
        assert_eq!(
            strips[0] - top_charts[0],
            strips[1] - bottom_charts[0],
            "the charts are as tall as each other\n{text}"
        );
    }

    #[test]
    fn the_models_line_is_inside_the_chart_and_does_not_scroll_with_it() {
        let inside = |text: &str, strips: &[usize]| {
            let lines: Vec<&str> = text.lines().collect();
            for row in strips {
                // Between the chart's own borders, and the bottom border is
                // the next line: it is the last row of the chart.
                assert!(
                    lines[*row].starts_with("\u{2502} \u{2502}"),
                    "{}",
                    lines[*row]
                );
                assert!(lines[row + 1].contains('\u{2514}'), "{}", lines[row + 1]);
            }
        };
        for (view, expected) in [(HarnessView::Combined, 2), (HarnessView::Codex, 1)] {
            let mut state = all_page_state();
            state.harness_view = view;
            let text = render_screen_text(&mut state, 200, 62);
            let strips = rows_with(&text, "MODELS   ");
            assert_eq!(strips.len(), expected, "{view:?}\n{text}");
            inside(&text, &strips);

            // Scrolled back in time, the periods change and the line stays.
            state.usage_period_offset = 3;
            let scrolled = render_screen_text(&mut state, 200, 62);
            assert_ne!(text, scrolled, "{view:?}: the periods scroll");
            assert_eq!(rows_with(&scrolled, "MODELS   "), strips, "{view:?}");
            for row in &strips {
                assert_eq!(
                    text.lines().nth(*row),
                    scrolled.lines().nth(*row),
                    "{view:?}"
                );
            }
            inside(&scrolled, &strips);
        }
    }

    #[test]
    fn the_color_swatches_are_at_the_right_on_the_row_of_the_limit_resets() {
        let swatch_targets = |state: &AppState| -> Vec<UiHitTarget> {
            state
                .ui_hit_targets
                .iter()
                .filter(|target| {
                    matches!(
                        target.action,
                        UiClickAction::SetAccentTheme(_) | UiClickAction::ToggleBarFillMode
                    )
                })
                .cloned()
                .collect()
        };
        for view in [
            HarnessView::Combined,
            HarnessView::Codex,
            HarnessView::Antigravity,
        ] {
            let mut state = all_page_state();
            state.harness_view = view;
            let text = render_screen_text(&mut state, 200, 62);
            let controls = rows_with(&text, "WORKSPACE");
            let resets = rows_with(&text, "LIMIT RESETS");
            // Only Codex has limit resets: the other single views have the row
            // for the swatches alone.
            let has_resets = view != HarnessView::Antigravity;
            assert_eq!(
                (controls.len(), resets.len()),
                (1, usize::from(has_resets)),
                "{view:?}\n{text}"
            );
            // The row under the controls, the one of the limit resets.
            let row_index = controls[0] + 1;
            if has_resets {
                assert_eq!(resets[0], row_index, "{view:?}");
            }

            // The fill toggle and one swatch per theme, on that row, at the
            // right end of the controls line.
            let targets = swatch_targets(&state);
            assert_eq!(
                targets.len(),
                crate::app::AccentTheme::ALL.len() + 1,
                "{view:?}"
            );
            let row = u16::try_from(row_index).expect("row");
            assert!(
                targets.iter().all(|target| target.area.y == row),
                "{view:?}"
            );
            let right_edge = targets
                .iter()
                .map(|target| target.area.x + target.area.width)
                .max()
                .expect("targets");
            let controls_line = text.lines().nth(controls[0]).expect("controls");
            let controls_end = controls_line.trim_end_matches(['\u{2502}', ' ']);
            let end_column = u16::try_from(controls_end.chars().count()).expect("width");
            // (The last pill has a space after its text.)
            assert_eq!(
                right_edge,
                end_column + 1,
                "{view:?}: flush with the controls"
            );
            // The limit resets text does not reach them, and the MODELS lines
            // do not end with swatches any more.
            if has_resets {
                let resets_line = text.lines().nth(resets[0]).expect("resets");
                let resets_end = resets_line
                    .find("RESET")
                    .map(|at| resets_line[..at].chars().count() + "RESET".len())
                    .expect("button");
                let first_target = targets.iter().map(|target| target.area.x).min().expect("x");
                assert!(usize::from(first_target) > resets_end, "{view:?}");
            }
            for strip in rows_with(&text, "MODELS   ") {
                let line = text.lines().nth(strip).expect("strip");
                assert!(!line.trim_end().ends_with(" #"), "{line}");
            }
        }

        // Without a limit reset summary the row is still there for them.
        let mut state = all_page_state();
        state.limits = None;
        let text = render_screen_text(&mut state, 200, 62);
        let controls = rows_with(&text, "WORKSPACE");
        assert!(rows_with(&text, "LIMIT RESETS").is_empty());
        let targets = swatch_targets(&state);
        assert_eq!(targets.len(), crate::app::AccentTheme::ALL.len() + 1);
        assert!(targets
            .iter()
            .all(|target| usize::from(target.area.y) == controls[0] + 1));

        // A narrow terminal has no room for them and keeps the summary whole.
        let mut state = all_page_state();
        let _ = render_screen_text(&mut state, 70, 62);
        assert!(swatch_targets(&state).is_empty());
    }

    #[test]
    fn the_all_page_has_its_pill_and_one_view_per_harness() {
        let mut state = all_page_state();
        let text = render_screen_text(&mut state, 200, 62);
        let header = text.lines().nth(2).expect("header");
        for label in ["ALL", "COMBINED", "CODEX", "CLAUDE", "ANTIGRAVITY", "GROK"] {
            assert!(header.contains(label), "{label}: {header}");
        }
        for view in [
            HarnessView::Combined,
            HarnessView::Codex,
            HarnessView::Claude,
            HarnessView::Antigravity,
            HarnessView::Grok,
        ] {
            assert!(
                state.ui_hit_targets.iter().any(|target| matches!(
                    target.action,
                    UiClickAction::SetHarnessView(clicked) if clicked == view
                )),
                "{view:?}"
            );
        }
        assert!(state.ui_hit_targets.iter().any(|target| matches!(
            target.action,
            UiClickAction::SetHarnessPage(HarnessPage::All)
        )));
        // APISTAT and LIMITS are there: Codex is on this page.
        assert!(text.lines().next().expect("title").contains("APISTAT"));
        // A click on a harness's cards or chart selects it.
        for harness in [
            Harness::Codex,
            Harness::Claude,
            Harness::Antigravity,
            Harness::Grok,
        ] {
            assert!(
                state.ui_hit_targets.iter().any(|target| matches!(
                    target.action,
                    UiClickAction::SetUsageFocus(clicked) if clicked == harness
                )),
                "{harness:?}"
            );
        }
    }

    #[test]
    fn every_screen_names_all_the_harness_pills_of_its_page() {
        for (page, last) in [
            (HarnessPage::All, "GROK"),
            (HarnessPage::First, "CLAUDE"),
            (HarnessPage::Second, "GROK"),
        ] {
            for screen in [
                ActiveScreen::Usage,
                ActiveScreen::Models,
                ActiveScreen::Cost,
                ActiveScreen::Activity,
                ActiveScreen::Read,
            ] {
                let mut state = all_page_state();
                state.set_harness_page(page);
                state.active_screen = screen;
                // Rendering must not fail, and no pill is cut off (HISTORY
                // keeps its own room for them).
                let text = render_screen_text(&mut state, 200, 50);
                let header = text.lines().nth(2).expect("header");
                assert!(header.contains(last), "{page:?} {screen:?}: {header}");
                let first = page.slice()[0];
                assert!(
                    header.contains(harness_pill_label(first)),
                    "{page:?} {screen:?}: {header}"
                );
            }
        }
    }

    #[test]
    fn a_single_harness_view_on_the_all_page_is_the_single_layout() {
        let mut state = all_page_state();
        state.harness_view = HarnessView::Grok;
        let text = render_screen_text(&mut state, 200, 50);
        assert!(
            text.contains("GROK LIMITS") || text.contains("LIMITS"),
            "{text}"
        );
        assert!(text.contains("LAST_7_DAYS"), "the six cards: {text}");
        assert!(!text.contains("CODEX LIMITS"), "{text}");
    }

    #[test]
    fn navigation_title_hides_tabs_before_they_touch_the_version() {
        let (title, targets) = navigation_title(
            Rect::new(0, 0, 52, 10),
            ActiveScreen::Usage,
            HarnessPage::First,
        );
        assert!(title.spans.is_empty());
        assert!(targets.is_empty());
    }

    #[test]
    fn quit_action_is_on_the_bottom_right_border() {
        let (title, targets) = quit_title(Rect::new(4, 2, 71, 20), true, true);

        assert_eq!(title.spans[0].content.as_ref(), " [x] ");
        assert_eq!(title.spans[1].style.fg, Some(Color::Black));
        assert_eq!(title.spans[1].style.bg, Some(Color::White));
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].area, Rect::new(62, 21, 5, 1));
        assert_eq!(
            targets[0].action,
            UiClickAction::PromptQuitConfirmationPreference
        );
        assert_eq!(targets[1].area, Rect::new(67, 21, 6, 1));
        assert_eq!(targets[1].action, UiClickAction::PromptQuit);
    }

    #[test]
    fn quit_confirmation_buttons_are_centered_and_separate() {
        let targets = centered_targets(
            Rect::new(10, 5, 33, 1),
            &[
                (" YES ", Some(UiClickAction::ConfirmQuit)),
                ("   ", None),
                (" NO ", Some(UiClickAction::CancelQuit)),
            ],
        );

        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].area, Rect::new(20, 5, 5, 1));
        assert_eq!(targets[1].area, Rect::new(28, 5, 4, 1));
    }

    #[test]
    fn usage_header_has_one_blank_row_above_and_below() {
        let chunks = usage_screen_layout(Rect::new(2, 1, 100, 20), 1);
        let header_line = header_line_area(chunks[0]);

        assert_eq!(chunks[0], Rect::new(2, 1, 100, 3));
        assert_eq!(header_line, Rect::new(3, 2, 98, 1));
        assert_eq!(header_line.y + header_line.height + 1, chunks[1].y);
    }

    #[test]
    fn control_group_labels_use_the_selected_accent_color() {
        let label = control_group_label("VIEW", Color::Magenta);
        assert_eq!(label.content.as_ref(), " VIEW ");
        assert_eq!(label.style.bg, Some(Color::Magenta));
        assert_eq!(label.style.fg, Some(Color::Black));
    }

    #[test]
    fn alternating_bars_use_the_selected_fill_mode() {
        let textured =
            alternating_bar_fill(0, Color::Red, Color::LightRed, BarFillMode::Semigraphic);
        assert_eq!(textured.glyph, TEXTURED_BAR_GLYPH);
        assert_eq!(textured.cell_style.fg, Some(Color::LightRed));
        assert_eq!(textured.cell_style.bg, None);
        assert_eq!(textured.value_style.fg, Some(Color::White));

        let solid = alternating_bar_fill(1, Color::Red, Color::LightRed, BarFillMode::Semigraphic);
        assert_eq!(solid.glyph, SOLID_BAR_GLYPH);
        assert_eq!(solid.cell_style.fg, Some(Color::LightRed));
        assert_eq!(solid.cell_style.bg, None);
        assert_eq!(solid.value_style.fg, Some(Color::White));
        assert_eq!(solid.value_style.bg, None);

        let background = alternating_bar_fill(
            0,
            Color::Red,
            Color::LightRed,
            BarFillMode::DualColorBackground,
        );
        assert_eq!(background.glyph, ' ');
        assert_eq!(background.cell_style.fg, None);
        assert_eq!(background.cell_style.bg, Some(Color::Red));
        assert_eq!(background.value_style.fg, Some(Color::Black));
        assert_eq!(background.value_style.bg, Some(Color::Red));
    }

    #[test]
    fn activity_project_controls_are_increment_count_decrement() {
        let targets = right_aligned_targets(
            Rect::new(0, 0, 17, 1),
            &[
                (" PROJECTS ", None),
                (" + ", Some(UiClickAction::IncreaseProjects)),
                ("10", None),
                (" -", Some(UiClickAction::DecreaseProjects)),
            ],
        );

        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].area, Rect::new(10, 0, 3, 1));
        assert_eq!(targets[0].action, UiClickAction::IncreaseProjects);
        assert_eq!(targets[1].area, Rect::new(15, 0, 2, 1));
        assert_eq!(targets[1].action, UiClickAction::DecreaseProjects);

        for value in ["7", "42", "1234"] {
            let spans = activity_project_control_spans(value.to_string());
            let rendered = spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>();
            assert_eq!(rendered, format!(" + {value} -"));
        }
    }

    #[test]
    fn token_chart_header_explains_the_slash_pair() {
        assert_eq!(
            token_heading_text(Harness::Codex, false),
            "TOKENS (INPUT / NON-CACHED / OUTPUT)"
        );
        assert_eq!(
            token_heading_text(Harness::Claude, true),
            "TOKENS (IN / CW / CR / OUT)"
        );
    }

    #[test]
    fn truncate_middle_is_unicode_safe_and_strips_control_chars() {
        let input = "ab\x1b[31mcd\x1b[0m-zu\u{0308}rich";
        let out = truncate_middle(input, 10);
        assert!(!out.chars().any(|c| c.is_control()));
        assert!(out.chars().count() <= 10);
    }

    #[test]
    fn truncate_middle_handles_small_limits() {
        assert_eq!(truncate_middle("hello", 0), "...");
        assert_eq!(truncate_middle("hello", 1), "...");
        assert_eq!(truncate_middle("hello", 2), "...");
        assert_eq!(truncate_middle("hello", 3), "...");
    }

    #[test]
    fn card_row_uses_the_tallest_measured_card() {
        let short = CardSpec::new("42".to_string(), vec!["One line".to_string()]);
        let tall = CardSpec::new(
            "Weekly limit".to_string(),
            vec!["LIMIT RESETS: 3 available | earliest expires 21 Jul".to_string()],
        );
        let width = 20;
        let expected = tall.required_height(width);

        assert_eq!(card_row_height(&[short, tall], width), expected);
    }

    #[test]
    fn limits_card_height_reserves_the_gauge_row() {
        let regular = CardSpec::new("value".to_string(), vec!["caption".to_string()]);
        let limits = CardSpec::limits("value".to_string(), vec!["caption".to_string()]);
        let regular_height = regular.required_height(40);
        let limits_height = limits.required_height(40);

        assert_eq!(
            limits_height,
            regular_height.saturating_add(LIMITS_CARD_RESERVED_ROWS)
        );
        assert_eq!(
            api_stat_card_row_height(&[("LIMITS", limits), ("LIFETIME", regular)], 40),
            limits_height
        );
    }

    #[test]
    fn short_usage_layout_preserves_measured_card_height() {
        let area = Rect::new(0, 0, 140, 18);
        let chunks = usage_layout(area, 2, 12);

        assert_eq!(chunks[0].height, 2);
        assert_eq!(chunks[1].height, 12);
        assert_eq!(chunks[2].height, 4);
    }

    #[test]
    fn card_format_density_uses_the_actual_card_width() {
        let six_columns = usage_card_layout(180);
        assert_eq!(six_columns.columns, 6);
        assert_eq!(six_columns.min_card_width, 28);
        assert!(uses_compact_limit_lines(six_columns.min_card_width));

        let three_columns = usage_card_layout(179);
        assert_eq!(three_columns.columns, 3);
        assert_eq!(three_columns.min_card_width, 59);
        assert!(!uses_compact_limit_lines(three_columns.min_card_width));
    }

    #[test]
    fn wrapped_line_count_matches_word_wrapping_and_long_words() {
        assert_eq!(wrapped_line_count("one two three", 7), 2);
        assert_eq!(wrapped_line_count("abcdefghijk", 10), 2);
        // Spaces inside a line keep their width, as the cards draw them: the
        // padded plan line is two rows in 19 columns, not one.
        assert_eq!(wrapped_line_count("Plan:     Google AI Pro", 19), 2);
        assert_eq!(wrapped_line_count("Plan:     Google AI Pro", 23), 1);
        assert_eq!(wrapped_line_count("a   b", 3), 2);
        assert_eq!(wrapped_line_count("", 5), 1);
        assert!(wrapped_line_count(footer_hint(ActiveScreen::Usage), 48) > 1);
    }

    #[test]
    fn reset_summary_uses_earliest_returned_expiration() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let limits = crate::providers::codex::rpc::AccountRateLimits {
            limit_id: None,
            limit_name: None,
            individual_limit: None,
            primary: None,
            secondary: None,
            credits: None,
            buckets: Vec::new(),
            reset_credits_available: Some(3),
            reset_credits: Some(vec![
                crate::providers::codex::rpc::RateLimitResetCredit {
                    id: Some("later".to_string()),
                    reset_type: Some("codexRateLimits".to_string()),
                    status: Some("available".to_string()),
                    granted_at: None,
                    expires_at: Some(1_784_434_782),
                    title: None,
                    description: None,
                },
                crate::providers::codex::rpc::RateLimitResetCredit {
                    id: Some("earlier".to_string()),
                    reset_type: Some("codexRateLimits".to_string()),
                    status: Some("available".to_string()),
                    granted_at: None,
                    expires_at: Some(1_784_334_782),
                    title: None,
                    description: None,
                },
            ]),
        };

        let summary = reset_summary_for_limits(&limits, formatter).expect("reset summary");
        assert!(summary.starts_with("3 available | earliest expires "));
        assert!(reset_summary_display_text(&summary)
            .starts_with("LIMIT RESETS: 3 available | earliest expires "));
        assert!(summary.contains(", "));
    }

    #[test]
    fn reset_summary_height_accounts_for_its_label() {
        let summary = "3 available | earliest expires 18 Jul";
        assert!(reset_summary_height(Some(summary), 24, None) > wrapped_line_count(summary, 24));
        // The controls, and under them the row of color swatches (the reset
        // summary shares it) and a spacer: three rows with or without one.
        assert_eq!(usage_controls_height(None, 80, Some(7)), 3);
        assert_eq!(usage_controls_height(Some("1 available"), 200, Some(7)), 3);
        assert_eq!(activity_controls_height(None, 80), 1);
        // Too narrow for the swatches, the summary has the whole row.
        assert_eq!(
            usage_controls_height(Some(summary), 24, Some(7)),
            1 + reset_summary_height(Some(summary), 22, Some(7))
        );
        // Wide enough, it wraps in what the swatches leave.
        let reserve = theme_swatches_reserve(98);
        assert!(reserve > 0);
        assert_eq!(
            usage_controls_height(Some(summary), 100, Some(7)),
            1 + reset_summary_height(Some(summary), 98 - reserve, Some(7))
        );
        assert_eq!(
            activity_controls_height(Some(summary), 24),
            1 + reset_summary_height(Some(summary), 22, None)
        );
        assert_eq!(
            api_stat_controls_height(Some(summary), 24),
            1 + reset_summary_height(Some(summary), 22, None)
        );
    }

    #[test]
    fn reset_summary_is_exact_and_entirely_white() {
        let summary = "1 available | earliest expires 21 Sep, 09:04";
        let line = reset_summary_line(summary);

        assert_eq!(line.spans.len(), 1);
        assert_eq!(
            line.spans[0].content.as_ref(),
            "LIMIT RESETS: 1 available | earliest expires 21 Sep, 09:04"
        );
        assert_eq!(line.spans[0].style.fg, Some(Color::White));
        assert_eq!(
            UnicodeWidthStr::width(line.spans[0].content.as_ref()),
            UnicodeWidthStr::width(reset_summary_display_text(summary).as_str())
        );
    }

    #[test]
    fn reset_button_is_immediately_after_the_summary_when_it_fits() {
        let area = inset_header_area(Rect::new(4, 6, 100, 4));
        let summary = "1 available | earliest expires 21 Sep, 09:04";
        let display_width = u16::try_from(UnicodeWidthStr::width(
            reset_summary_display_text(summary).as_str(),
        ))
        .expect("summary width");

        let layout = reset_summary_layout(area, summary, Some(7));

        assert_eq!(area, Rect::new(5, 6, 98, 4));
        assert_eq!(layout.summary_area, Rect::new(5, 6, display_width, 1));
        assert_eq!(
            layout.button_area,
            Some(Rect::new(5 + display_width, 6, 7, 1))
        );
        assert_eq!(layout.height, 2);
    }

    #[test]
    fn reset_button_wraps_below_a_narrow_summary() {
        let area = inset_header_area(Rect::new(4, 6, 24, 8));
        let summary = "1 available | earliest expires 21 Sep, 09:04";

        let layout = reset_summary_layout(area, summary, Some(7));

        assert_eq!(area, Rect::new(5, 6, 22, 8));
        assert!(layout.summary_area.height > 1);
        assert_eq!(
            layout.button_area,
            Some(Rect::new(5, 6 + layout.summary_area.height, 7, 1))
        );
        assert_eq!(layout.height, layout.summary_area.height + 2);
    }

    #[test]
    fn limits_card_uses_monthly_and_named_rolling_bucket() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let limits = crate::providers::codex::rpc::AccountRateLimits {
            limit_id: Some("codex".to_string()),
            limit_name: None,
            individual_limit: Some(crate::providers::codex::rpc::SpendControlLimitSnapshot {
                limit: Some("60000".to_string()),
                remaining_percent: Some(99.0),
                resets_at: None,
                used: Some("564".to_string()),
            }),
            primary: None,
            secondary: None,
            credits: None,
            buckets: vec![crate::providers::codex::rpc::RateLimitSnapshot {
                limit_id: Some("codex_bengalfox".to_string()),
                limit_name: Some("GPT-5.3-Codex-Spark-Preview".to_string()),
                individual_limit: None,
                primary: Some(crate::providers::codex::rpc::RateLimitWindow {
                    used_percent: Some(0.0),
                    window_duration_mins: Some(300.0),
                    resets_at: None,
                }),
                secondary: Some(crate::providers::codex::rpc::RateLimitWindow {
                    used_percent: Some(0.0),
                    window_duration_mins: Some(10080.0),
                    resets_at: None,
                }),
                credits: None,
            }],
            reset_credits_available: None,
            reset_credits: None,
        };

        let (value, caption1, caption2, caption3) =
            format_limits_compact_card_lines(&limits, false, formatter, None);
        assert_eq!(value, "Monthly:  99%");
        assert_eq!(caption1.as_deref(), Some("Credits:  564/60,000 used"));
        assert_eq!(caption2.as_deref(), Some("Weekly:   0% / 100%"));
        assert_eq!(caption3.as_deref(), Some("5h limit: 0% / 100%"));

        let (_, _, compact_primary, compact_secondary) =
            format_limits_compact_card_lines(&limits, true, formatter, None);
        assert_eq!(compact_primary.as_deref(), Some("7d: 0% / 100%"));
        assert_eq!(compact_secondary.as_deref(), Some("5h: 0% / 100%"));
    }

    #[test]
    fn limits_card_treats_weekly_primary_as_weekly() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let limits = crate::providers::codex::rpc::AccountRateLimits {
            limit_id: Some("codex".to_string()),
            limit_name: None,
            individual_limit: None,
            primary: Some(crate::providers::codex::rpc::RateLimitWindow {
                used_percent: Some(4.0),
                window_duration_mins: Some(10080.0),
                resets_at: None,
            }),
            secondary: None,
            credits: None,
            buckets: Vec::new(),
            reset_credits_available: None,
            reset_credits: None,
        };

        let (short_window, weekly_window) = rolling_windows_for_limits(&limits);
        assert!(short_window.is_none());
        assert_eq!(
            weekly_window.and_then(|window| window.window_duration_mins),
            Some(10080.0)
        );

        let (value, caption1, _, _) =
            format_limits_compact_card_lines(&limits, false, formatter, None);
        assert_eq!(value, "Weekly:   4% / 96%");
        assert_eq!(caption1.as_deref(), Some("5h limit: --"));

        let (compact_value, compact_caption1, _, _) =
            format_limits_compact_card_lines(&limits, true, formatter, None);
        assert_eq!(compact_value, "7d: 4% / 96%");
        assert_eq!(compact_caption1.as_deref(), Some("5h limit: --"));
    }

    #[test]
    fn weekly_limit_line_shows_complementary_used_and_remaining_percentages() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let cases = [
            (Some(35.0), "35% / 65%"),
            (Some(0.0), "0% / 100%"),
            (Some(100.0), "100% / 0%"),
            (Some(-12.0), "0% / 100%"),
            (Some(150.0), "100% / 0%"),
            (Some(34.5), "35% / 65%"),
            (None, "--% / --%"),
            (Some(f64::NAN), "--% / --%"),
        ];

        for (used_percent, pair) in cases {
            let window = crate::providers::codex::rpc::RateLimitWindow {
                used_percent,
                window_duration_mins: Some(10080.0),
                resets_at: None,
            };
            assert_eq!(
                format_limit_compact_line("Weekly:", Some(&window), false, formatter, true),
                format!("Weekly:   {pair}")
            );
            assert_eq!(
                format_limit_compact_line("7d:", Some(&window), true, formatter, true),
                format!("7d: {pair}")
            );
        }

        let short = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(35.0),
            window_duration_mins: Some(300.0),
            resets_at: None,
        };
        assert_eq!(
            format_limit_compact_line("5h limit:", Some(&short), false, formatter, false),
            "5h limit: 65%"
        );
        assert_eq!(
            format_limit_compact_line("5h limit:", Some(&short), true, formatter, false),
            "5h: 65%"
        );
    }

    fn local_unix_secs(date: NaiveDate, hour: u32, minute: u32) -> i64 {
        let naive = date
            .and_hms_opt(hour, minute, 0)
            .expect("valid local wall time");
        Local
            .from_local_datetime(&naive)
            .single()
            .or_else(|| Local.from_local_datetime(&naive).earliest())
            .expect("local datetime")
            .timestamp()
    }

    /// Build a 7-day weekly window starting at local midnight of `window_start_date`.
    fn weekly_window(
        used_percent: f64,
        window_start_date: NaiveDate,
        now_date: NaiveDate,
        now_hour: u32,
        now_minute: u32,
    ) -> (crate::providers::codex::rpc::RateLimitWindow, i64) {
        weekly_window_from_start(
            used_percent,
            window_start_date,
            0,
            0,
            now_date,
            now_hour,
            now_minute,
        )
    }

    fn weekly_window_from_start(
        used_percent: f64,
        window_start_date: NaiveDate,
        window_start_hour: u32,
        window_start_minute: u32,
        now_date: NaiveDate,
        now_hour: u32,
        now_minute: u32,
    ) -> (crate::providers::codex::rpc::RateLimitWindow, i64) {
        const WINDOW_DAYS: i64 = 7;
        let start_secs = local_unix_secs(window_start_date, window_start_hour, window_start_minute);
        let reset_secs = start_secs.saturating_add(WINDOW_DAYS.saturating_mul(24 * 3600));
        let now_secs = local_unix_secs(now_date, now_hour, now_minute);
        let window = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(used_percent),
            window_duration_mins: Some((WINDOW_DAYS * 24 * 60) as f64),
            resets_at: Some(reset_secs),
        };
        (window, now_secs)
    }

    #[test]
    fn weekly_pace_thresholds_match_daily_band_and_gauge_status() {
        const START_SECS: i64 = 1_800_000_000;
        const WINDOW_SECS: i64 = 7 * 24 * 60 * 60;
        let daily_budget = 100.0 / 7.0;
        for (share, expected) in [
            (49.99, WeeklyPaceBand::Normal),
            (50.0, WeeklyPaceBand::Yellow),
            (69.99, WeeklyPaceBand::Yellow),
            (70.0, WeeklyPaceBand::Orange),
            (89.99, WeeklyPaceBand::Orange),
            (90.0, WeeklyPaceBand::Red),
        ] {
            let window = crate::providers::codex::rpc::RateLimitWindow {
                used_percent: Some(daily_budget * share / 100.0),
                window_duration_mins: Some(7.0 * 24.0 * 60.0),
                resets_at: Some((START_SECS + WINDOW_SECS) * 1000),
            };
            let band = weekly_pace_band(&window, START_SECS);
            assert_eq!(band, expected, "daily share {share}%");
            let gauge = limit_usage_gauge(Some(&limits_with_weekly(window)), START_SECS);
            assert!(matches!(
                gauge,
                LimitUsageGauge::Weekly {
                    status_band: Some(gauge_band),
                    ..
                } if gauge_band == band
            ));
        }
    }

    fn limits_with_weekly(
        weekly: crate::providers::codex::rpc::RateLimitWindow,
    ) -> crate::providers::codex::rpc::AccountRateLimits {
        crate::providers::codex::rpc::AccountRateLimits {
            limit_id: Some("codex".to_string()),
            limit_name: None,
            individual_limit: None,
            primary: None,
            secondary: Some(weekly),
            credits: None,
            buckets: Vec::new(),
            reset_credits_available: None,
            reset_credits: None,
        }
    }

    #[test]
    fn weekly_daily_pace_carries_unused_completed_days_into_today() {
        let start = NaiveDate::from_ymd_opt(2026, 7, 20).expect("date");
        let day3 = NaiveDate::from_ymd_opt(2026, 7, 22).expect("date");
        let daily = 100.0 / 7.0;

        let (on_pace, now) = weekly_window(daily * 2.0, start, day3, 0, 0);
        let on_pace_details = weekly_daily_pace(&on_pace, now).expect("daily pace");
        assert!((on_pace_details.safe_today_percent - 100.0).abs() < 0.01);
        assert_eq!(weekly_pace_band(&on_pace, now), WeeklyPaceBand::Normal);

        let (half_used, now) = weekly_window(daily * 2.5, start, day3, 0, 0);
        let half_used_details = weekly_daily_pace(&half_used, now).expect("daily pace");
        assert!((half_used_details.safe_today_percent - 50.0).abs() < 0.01);
        assert_eq!(weekly_pace_band(&half_used, now), WeeklyPaceBand::Yellow);

        let (carryover, now) = weekly_window(daily, start, day3, 0, 0);
        let carryover_details = weekly_daily_pace(&carryover, now).expect("daily pace");
        assert!((carryover_details.safe_today_percent - 200.0).abs() < 0.01);
        assert_eq!(weekly_pace_band(&carryover, now), WeeklyPaceBand::Normal);
        let carryover_tooltip = format_weekly_pace_tooltip(&carryover, WeeklyPaceBand::Normal, now)
            .expect("carryover tooltip");
        assert!(carryover_tooltip.contains("Safe left: 200%"));
    }

    #[test]
    fn weekly_pace_band_uses_24_hour_days_from_reset_boundary() {
        let start = NaiveDate::from_ymd_opt(2026, 7, 20).expect("date");
        let day2 = NaiveDate::from_ymd_opt(2026, 7, 21).expect("date");
        let used = 8.0;

        // A local midnight does not start a new daily allowance when reset was 19:54.
        let (w, now) = weekly_window_from_start(used, start, 19, 54, day2, 0, 23);
        assert_eq!(weekly_pace_band(&w, now), WeeklyPaceBand::Yellow);
        let before_midnight_cap = weekly_gauge_pacing(&w, now).1.expect("daily cap");
        assert!((before_midnight_cap - 100.0 / 7.0).abs() < 0.01);

        // The allowance changes only after the reset-anchored 24 hours complete.
        let (w, now) = weekly_window_from_start(used, start, 19, 54, day2, 19, 54);
        assert_eq!(weekly_pace_band(&w, now), WeeklyPaceBand::Normal);
        let after_boundary_cap = weekly_gauge_pacing(&w, now).1.expect("daily cap");
        assert!((after_boundary_cap - 200.0 / 7.0).abs() < 0.01);
    }

    #[test]
    fn weekly_pace_band_uses_exact_reset_countdown() {
        let reset = local_unix_secs(NaiveDate::from_ymd_opt(2026, 9, 23).expect("date"), 19, 54);
        let now = local_unix_secs(NaiveDate::from_ymd_opt(2026, 9, 21).expect("date"), 0, 32);
        let window = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(66.0),
            window_duration_mins: Some(10_080.0),
            resets_at: Some(reset),
        };

        assert_eq!(weekly_pace_band(&window, now), WeeklyPaceBand::Yellow);
        let daily = weekly_daily_pace(&window, now).expect("daily pace");
        assert_eq!(daily.day_index, 5);
        assert!((daily.safe_today_percent - 38.0).abs() < 0.1);
    }

    #[test]
    fn weekly_pace_band_is_normal_without_resets_at_or_bad_used() {
        let now = local_unix_secs(NaiveDate::from_ymd_opt(2026, 7, 20).expect("date"), 12, 0);
        let missing_reset = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(50.0),
            window_duration_mins: Some(10080.0),
            resets_at: None,
        };
        assert_eq!(
            weekly_pace_band(&missing_reset, now),
            WeeklyPaceBand::Normal
        );

        let bad_used = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(f64::NAN),
            window_duration_mins: Some(10080.0),
            resets_at: Some(now + 3_600),
        };
        assert_eq!(weekly_pace_band(&bad_used, now), WeeklyPaceBand::Normal);
    }

    #[test]
    fn weekly_pace_tooltip_is_available_for_every_band() {
        let start = NaiveDate::from_ymd_opt(2026, 7, 20).expect("date");

        let (normal, now) = weekly_window(6.0, start, start, 1, 0);
        assert_eq!(weekly_pace_band(&normal, now), WeeklyPaceBand::Normal);
        let normal_text =
            format_weekly_pace_tooltip(&normal, WeeklyPaceBand::Normal, now).expect("normal");
        assert_eq!(normal_text.lines().count(), 4);
        assert!(normal_text.contains("Unused capacity carries into today."));

        let (yellow, now) = weekly_window(8.0, start, start, 1, 0);
        assert_eq!(weekly_pace_band(&yellow, now), WeeklyPaceBand::Yellow);
        let yellow_text =
            format_weekly_pace_tooltip(&yellow, WeeklyPaceBand::Yellow, now).expect("yellow");
        assert_eq!(yellow_text.lines().count(), 4);
        assert_eq!(
            yellow_text.lines().last(),
            Some("Keep usage steady until the weekly limit resets.")
        );

        let (orange, now) = weekly_window(10.0, start, start, 1, 0);
        assert_eq!(weekly_pace_band(&orange, now), WeeklyPaceBand::Orange);
        let orange_text =
            format_weekly_pace_tooltip(&orange, WeeklyPaceBand::Orange, now).expect("orange");
        assert_eq!(orange_text.lines().count(), 4);
        assert_eq!(
            orange_text.lines().last(),
            Some("Reduce usage until the weekly limit resets.")
        );

        let (red, now) = weekly_window(17.0, start, start, 1, 0);
        assert_eq!(weekly_pace_band(&red, now), WeeklyPaceBand::Red);
        let red_text = format_weekly_pace_tooltip(&red, WeeklyPaceBand::Red, now).expect("red");
        assert_eq!(red_text.lines().count(), 4);
        assert_eq!(
            red_text.lines().last(),
            Some("The weekly limit may end before it resets.")
        );
        assert!(red_text.contains("Safe left"));
    }

    #[test]
    fn weekly_pace_tooltip_matches_four_line_daily_copy() {
        let start = NaiveDate::from_ymd_opt(2026, 7, 20).expect("date");
        let (window, now) = weekly_window(5.0, start, start, 1, 52);
        let tooltip = format_weekly_pace_tooltip(&window, WeeklyPaceBand::Normal, now)
            .expect("normal tooltip");
        assert_eq!(
            tooltip,
            "Daily usage for Day 1/7 | Daily budget: 14.3%\nUsed: 35.0% | Safe left: 65%\nReset in: 6d 22h 8m\nUnused capacity carries into today."
        );
    }

    #[test]
    fn weekly_line_hit_rect_matches_card_chrome() {
        let card = Rect::new(10, 20, 40, 10);
        let hit = weekly_line_hit_rect(card, 1).expect("hit");
        assert_eq!(hit.x, 13); // + left border + pad
        assert_eq!(hit.y, 23); // + top border + pad + line 1
        assert_eq!(hit.height, 1);
        assert!(hit.width > 0);
        assert!(rect_contains(hit, (13, 23)));
        assert!(!rect_contains(hit, (13, 22)));
    }

    #[test]
    fn limit_gauge_reserves_two_cells_before_card_edge() {
        let card = Rect::new(10, 20, 40, 10);
        let gauge = limit_gauge_line_rect(card, 0).expect("gauge");
        assert_eq!(gauge.x, 13);
        assert_eq!(gauge.y, 22);
        assert_eq!(gauge.width, 34);
        let right_border_x = card.x + card.width - 1;
        assert_eq!(right_border_x - (gauge.x + gauge.width), 2);
    }

    #[test]
    fn today_cache_hit_rate_label_uses_daily_input_and_cached_tokens() {
        let locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(DisplayStyle::Classic, &locale);
        assert_eq!(
            cache_hit_rate_label(1_000, 375, formatter),
            "Hit Rate 37.5%"
        );
        assert_eq!(cache_hit_rate_label(0, 0, formatter), "Hit Rate 0.0%");
    }

    #[test]
    fn weekly_gauge_dividers_evenly_fill_the_content_width() {
        assert_eq!(
            gauge_divider_positions::<WEEKLY_GAUGE_DAYS>(28),
            Some([3, 7, 11, 15, 19, 23, 27])
        );
        assert_eq!(
            gauge_divider_positions::<WEEKLY_GAUGE_DAYS>(23),
            Some([2, 6, 9, 12, 15, 19, 22])
        );

        for width in 7..=80 {
            let positions =
                gauge_divider_positions::<WEEKLY_GAUGE_DAYS>(width).expect("visible gauge");
            let mut segment_widths = [0_u16; WEEKLY_GAUGE_DAYS];
            let mut start = 0_u16;
            for (index, end) in positions.into_iter().enumerate() {
                segment_widths[index] = end.saturating_add(1).saturating_sub(start);
                start = end.saturating_add(1);
            }
            assert_eq!(positions[WEEKLY_GAUGE_DAYS - 1], width - 1);
            assert_eq!(segment_widths, {
                let mut reversed = segment_widths;
                reversed.reverse();
                reversed
            });
            let shortest = segment_widths.iter().copied().min().expect("segment");
            let longest = segment_widths.iter().copied().max().expect("segment");
            assert!(longest - shortest <= 1);
        }
    }

    #[test]
    fn weekly_gauge_uses_one_status_color_for_every_filled_cell() {
        let area = Rect::new(0, 0, 28, 1);
        let marker_percent = 3.0 / 7.0 * 100.0;
        for band in [
            WeeklyPaceBand::Normal,
            WeeklyPaceBand::Yellow,
            WeeklyPaceBand::Orange,
            WeeklyPaceBand::Red,
        ] {
            let mut buffer = Buffer::empty(area);
            render_segmented_usage_gauge::<WEEKLY_GAUGE_DAYS>(
                &mut buffer,
                area,
                Some(80.0),
                Some(band),
                Some(marker_percent),
            );
            let expected_color = weekly_pace_gauge_color(band);
            for x in 0..gauge_filled_width(Some(80.0), area.width) {
                let cell = &buffer[(x, 0)];
                assert!(
                    cell.symbol() == LIMIT_GAUGE_FILL
                        || cell.symbol() == LIMIT_GAUGE_FILLED_DIVIDER
                );
                assert_eq!(cell.style().fg, Some(expected_color));
                if cell.symbol() == LIMIT_GAUGE_FILLED_DIVIDER {
                    assert_eq!(cell.style().bg, Some(Color::Black));
                    assert!(!cell.style().add_modifier.contains(Modifier::REVERSED));
                }
            }
            assert_eq!(buffer[(23, 0)].symbol(), LIMIT_GAUGE_DIVIDER);
            assert_eq!(buffer[(23, 0)].style().fg, Some(Color::DarkGray));
            assert_eq!(buffer[(27, 0)].symbol(), LIMIT_GAUGE_DIVIDER);
            assert_eq!(buffer[(27, 0)].style().fg, Some(Color::DarkGray));
        }
    }

    #[test]
    fn weekly_gauge_marks_cumulative_daily_cap_before_usage_reaches_it() {
        let area = Rect::new(0, 0, 28, 1);
        let mut buffer = Buffer::empty(area);

        render_segmented_usage_gauge::<WEEKLY_GAUGE_DAYS>(
            &mut buffer,
            area,
            Some(7.0),
            Some(WeeklyPaceBand::Yellow),
            Some(100.0 / 7.0),
        );

        assert_eq!(buffer[(0, 0)].style().fg, Some(Color::Yellow));
        assert_eq!(buffer[(2, 0)].symbol(), " ");
        assert_eq!(buffer[(3, 0)].symbol(), LIMIT_GAUGE_DIVIDER);
        assert_eq!(buffer[(3, 0)].style().fg, Some(Color::Yellow));
        assert_eq!(buffer[(3, 0)].style().bg, Some(Color::Reset));
    }

    #[test]
    fn weekly_gauge_marker_tracks_day_one_and_day_three_caps() {
        let start_secs = 1_800_000_000;
        let reset_secs = start_secs + 7 * 24 * 60 * 60;
        let daily_budget = 100.0 / 7.0;
        for (day_offset, day_index) in [(0, 1), (2, 3)] {
            let window = crate::providers::codex::rpc::RateLimitWindow {
                used_percent: Some(daily_budget * (day_index - 1) as f64),
                window_duration_mins: Some(10_080.0),
                resets_at: Some(reset_secs * 1000),
            };
            let now = start_secs + day_offset * 24 * 60 * 60;
            let pace = weekly_daily_pace(&window, now).expect("valid pace");
            assert_eq!(pace.day_index, day_index);
            let (band, marker) = weekly_gauge_pacing(&window, now);
            assert_eq!(band, Some(WeeklyPaceBand::Normal));
            assert!((marker.expect("daily cap") - day_index as f64 / 7.0 * 100.0).abs() < 0.01);
        }
    }

    #[test]
    fn weekly_gauge_marker_changes_at_fixed_reset_boundary() {
        let start_secs = 1_800_000_000;
        let reset_secs = start_secs + 7 * 24 * 60 * 60;
        let window = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(8.0),
            window_duration_mins: Some(10_080.0),
            resets_at: Some(reset_secs * 1000),
        };
        let before_boundary = start_secs + 24 * 60 * 60 - 1;
        let at_boundary = start_secs + 24 * 60 * 60;
        let before = weekly_daily_pace(&window, before_boundary).expect("day one");
        let after = weekly_daily_pace(&window, at_boundary).expect("day two");
        assert_eq!(before.day_index, 1);
        assert_eq!(after.day_index, 2);
        assert!((weekly_daily_cap_percent(before) - 100.0 / 7.0).abs() < 0.01);
        assert!((weekly_daily_cap_percent(after) - 200.0 / 7.0).abs() < 0.01);
    }

    #[test]
    fn weekly_gauge_marker_moves_when_reset_hour_moves_from_1954_to_midnight() {
        const MIDNIGHT_START_SECS: i64 = 1_800_057_600;
        assert_eq!(MIDNIGHT_START_SECS.rem_euclid(24 * 60 * 60), 0);
        let now = MIDNIGHT_START_SECS + 24 * 60 * 60 + 23 * 60;
        let window_for_start = |start_secs| crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(8.0),
            window_duration_mins: Some(10_080.0),
            resets_at: Some((start_secs + 7 * 24 * 60 * 60) * 1000),
        };
        let midnight_reset = window_for_start(MIDNIGHT_START_SECS);
        let evening_reset = window_for_start(MIDNIGHT_START_SECS + 19 * 60 * 60 + 54 * 60);

        let midnight_pace = weekly_daily_pace(&midnight_reset, now).expect("midnight reset pace");
        let evening_pace = weekly_daily_pace(&evening_reset, now).expect("evening reset pace");
        assert_eq!(midnight_pace.day_index, 2);
        assert_eq!(evening_pace.day_index, 1);
        assert!((weekly_daily_cap_percent(midnight_pace) - 200.0 / 7.0).abs() < 0.01);
        assert!((weekly_daily_cap_percent(evening_pace) - 100.0 / 7.0).abs() < 0.01);
        assert_eq!(
            weekly_pace_band(&midnight_reset, now),
            WeeklyPaceBand::Normal
        );
        assert_eq!(
            weekly_pace_band(&evening_reset, now),
            WeeklyPaceBand::Yellow
        );
    }

    #[test]
    fn weekly_gauge_handles_widths_below_one_segment() {
        for width in 0..WEEKLY_GAUGE_DAYS as u16 {
            let area = Rect::new(4, 2, width, 1);
            let mut buffer = Buffer::empty(area);
            render_segmented_usage_gauge::<WEEKLY_GAUGE_DAYS>(
                &mut buffer,
                area,
                Some(50.0),
                Some(WeeklyPaceBand::Orange),
                Some(100.0 / 7.0),
            );
            for x in area.x..area.x.saturating_add(area.width) {
                assert_eq!(buffer[(x, area.y)].symbol(), " ");
            }
        }
    }

    #[test]
    fn weekly_gauge_clamps_usage_and_handles_missing_values() {
        assert_eq!(gauge_filled_width(None, 28), 0);
        assert_eq!(gauge_filled_width(Some(f64::NAN), 28), 0);
        assert_eq!(gauge_filled_width(Some(-1.0), 28), 0);
        assert_eq!(gauge_filled_width(Some(50.0), 28), 14);
        assert_eq!(gauge_filled_width(Some(101.0), 28), 28);
    }

    #[test]
    fn weekly_limit_gauge_uses_status_band_and_daily_cap_marker() {
        let start_secs = 1_800_000_000;
        let reset_secs = start_secs + 7 * 24 * 60 * 60;
        let now = start_secs + 24 * 60 * 60;
        let weekly = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(20.0),
            window_duration_mins: Some(10_080.0),
            resets_at: Some(reset_secs * 1000),
        };
        let limits = limits_with_weekly(weekly.clone());
        let LimitUsageGauge::Weekly {
            used_percent,
            status_band,
            marker_percent,
        } = limit_usage_gauge(Some(&limits), now)
        else {
            panic!("weekly gauge");
        };
        assert_eq!(used_percent, Some(20.0));
        assert_eq!(status_band, Some(WeeklyPaceBand::Normal));
        assert_eq!(status_band, Some(weekly_pace_band(&weekly, now)));
        assert!((marker_percent.expect("daily cap") - 200.0 / 7.0).abs() < 0.01);
    }

    #[test]
    fn weekly_gauge_keeps_missing_or_invalid_pacing_data_white_without_marker() {
        let mut missing_used = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: None,
            window_duration_mins: Some(10_080.0),
            resets_at: Some(1_800_000_000 * 1000 + 7 * 24 * 60 * 60 * 1000),
        };
        let no_usage = limit_usage_gauge(
            Some(&limits_with_weekly(missing_used.clone())),
            1_800_000_000,
        );
        assert_eq!(
            no_usage,
            LimitUsageGauge::Weekly {
                used_percent: None,
                status_band: None,
                marker_percent: None,
            }
        );

        let zero_usage_window = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(0.0),
            window_duration_mins: Some(10_080.0),
            resets_at: Some(1_800_000_000 * 1000 + 7 * 24 * 60 * 60 * 1000),
        };
        assert!(matches!(
            limit_usage_gauge(Some(&limits_with_weekly(zero_usage_window)), 1_800_000_000),
            LimitUsageGauge::Weekly {
                used_percent: Some(0.0),
                status_band: Some(WeeklyPaceBand::Normal),
                marker_percent: Some(_),
            }
        ));

        missing_used.used_percent = Some(25.0);
        missing_used.resets_at = None;
        let bad_timing = limit_usage_gauge(Some(&limits_with_weekly(missing_used)), 1_800_000_000);
        assert_eq!(
            bad_timing,
            LimitUsageGauge::Weekly {
                used_percent: Some(25.0),
                status_band: None,
                marker_percent: None,
            }
        );

        let bad_usage = crate::providers::codex::rpc::RateLimitWindow {
            used_percent: Some(f64::NAN),
            window_duration_mins: Some(10_080.0),
            resets_at: Some(1_800_000_000 * 1000 + 7 * 24 * 60 * 60 * 1000),
        };
        let bad_usage = limit_usage_gauge(Some(&limits_with_weekly(bad_usage)), 1_800_000_000);
        assert_eq!(
            bad_usage,
            LimitUsageGauge::Weekly {
                used_percent: None,
                status_band: None,
                marker_percent: None,
            }
        );

        let area = Rect::new(0, 0, 28, 1);
        for gauge in [no_usage, bad_usage] {
            let mut empty_buffer = Buffer::empty(area);
            render_limit_usage_gauge(&mut empty_buffer, area, gauge);
            assert_eq!(empty_buffer[(0, 0)].symbol(), " ");
            assert_eq!(empty_buffer[(3, 0)].symbol(), LIMIT_GAUGE_DIVIDER);
            assert_eq!(empty_buffer[(3, 0)].style().fg, Some(Color::DarkGray));
        }
        let mut buffer = Buffer::empty(area);
        render_limit_usage_gauge(&mut buffer, area, bad_timing);
        assert_eq!(buffer[(0, 0)].symbol(), LIMIT_GAUGE_FILL);
        assert_eq!(buffer[(0, 0)].style().fg, Some(Color::White));
        assert_eq!(buffer[(3, 0)].symbol(), LIMIT_GAUGE_FILLED_DIVIDER);
        assert_eq!(buffer[(3, 0)].style().fg, Some(Color::White));
    }

    #[test]
    fn monthly_only_limit_selects_a_single_segment_gauge() {
        let limits = crate::providers::codex::rpc::AccountRateLimits {
            limit_id: Some("codex".to_string()),
            limit_name: None,
            individual_limit: Some(crate::providers::codex::rpc::SpendControlLimitSnapshot {
                limit: Some("60000".to_string()),
                remaining_percent: Some(75.0),
                resets_at: None,
                used: Some("15000".to_string()),
            }),
            primary: None,
            secondary: None,
            credits: None,
            buckets: Vec::new(),
            reset_credits_available: None,
            reset_credits: None,
        };

        assert_eq!(
            limit_usage_gauge(Some(&limits), 0),
            LimitUsageGauge::Monthly {
                used_percent: Some(25.0)
            }
        );
    }

    #[test]
    fn empty_rolling_window_objects_do_not_override_monthly_gauge() {
        let limits = crate::providers::codex::rpc::AccountRateLimits {
            limit_id: Some("codex".to_string()),
            limit_name: None,
            individual_limit: Some(crate::providers::codex::rpc::SpendControlLimitSnapshot {
                limit: None,
                remaining_percent: Some(40.0),
                resets_at: Some(1_788_192_000),
                used: None,
            }),
            primary: Some(crate::providers::codex::rpc::RateLimitWindow {
                used_percent: None,
                window_duration_mins: Some(300.0),
                resets_at: None,
            }),
            secondary: Some(crate::providers::codex::rpc::RateLimitWindow {
                used_percent: None,
                window_duration_mins: Some(10_080.0),
                resets_at: None,
            }),
            credits: None,
            buckets: Vec::new(),
            reset_credits_available: None,
            reset_credits: None,
        };

        assert_eq!(
            limit_usage_gauge(Some(&limits), 0),
            LimitUsageGauge::Monthly {
                used_percent: Some(60.0)
            }
        );
    }

    #[test]
    fn top_level_monthly_limit_ignores_auxiliary_rolling_bucket() {
        let limits = crate::providers::codex::rpc::AccountRateLimits {
            limit_id: Some("active-monthly".to_string()),
            limit_name: None,
            individual_limit: Some(crate::providers::codex::rpc::SpendControlLimitSnapshot {
                limit: None,
                remaining_percent: Some(40.0),
                resets_at: Some(1_788_192_000),
                used: None,
            }),
            primary: None,
            secondary: None,
            credits: None,
            buckets: vec![crate::providers::codex::rpc::RateLimitSnapshot {
                limit_id: Some("auxiliary-rolling".to_string()),
                limit_name: None,
                individual_limit: None,
                primary: Some(crate::providers::codex::rpc::RateLimitWindow {
                    used_percent: Some(10.0),
                    window_duration_mins: Some(300.0),
                    resets_at: None,
                }),
                secondary: Some(crate::providers::codex::rpc::RateLimitWindow {
                    used_percent: Some(20.0),
                    window_duration_mins: Some(10_080.0),
                    resets_at: None,
                }),
                credits: None,
            }],
            reset_credits_available: None,
            reset_credits: None,
        };

        assert_eq!(
            limit_usage_gauge(Some(&limits), 0),
            LimitUsageGauge::Monthly {
                used_percent: Some(60.0)
            }
        );
    }

    #[test]
    fn monthly_gauge_has_only_the_right_edge_divider() {
        let area = Rect::new(0, 0, 12, 1);
        let mut buffer = Buffer::empty(area);
        render_limit_usage_gauge(
            &mut buffer,
            area,
            LimitUsageGauge::Monthly {
                used_percent: Some(50.0),
            },
        );

        for x in 0..6 {
            assert_eq!(buffer[(x, 0)].symbol(), LIMIT_GAUGE_FILL);
            assert_eq!(buffer[(x, 0)].style().fg, Some(Color::White));
        }
        for x in 6..11 {
            assert_eq!(buffer[(x, 0)].symbol(), " ");
        }
        assert_eq!(buffer[(11, 0)].symbol(), LIMIT_GAUGE_DIVIDER);
        assert_eq!(buffer[(11, 0)].style().fg, Some(Color::DarkGray));
    }

    #[test]
    fn style_weekly_limit_line_matches_band_colors() {
        let plain = "Weekly:   17% / 83% (resets 12:14, 4 Aug)";
        let normal = style_weekly_limit_line(plain, WeeklyPaceBand::Normal, true);
        assert_eq!(normal.spans.len(), 1);
        assert_eq!(normal.spans[0].content.as_ref(), plain);
        assert_eq!(normal.spans[0].style.fg, Some(Color::White));
        assert!(normal.spans[0].style.add_modifier.contains(Modifier::BOLD));

        let yellow = style_weekly_limit_line(plain, WeeklyPaceBand::Yellow, false);
        assert_eq!(yellow.spans.len(), 1);
        assert_eq!(yellow.spans[0].content.as_ref(), plain);
        assert_eq!(yellow.spans[0].style.fg, Some(Color::Yellow));

        let orange = style_weekly_limit_line(plain, WeeklyPaceBand::Orange, false);
        assert_eq!(orange.spans.len(), 1);
        assert_eq!(orange.spans[0].content.as_ref(), plain);
        assert_eq!(orange.spans[0].style.bg, Some(WEEKLY_PACE_ORANGE_BG));
        assert_eq!(orange.spans[0].style.fg, Some(Color::White));

        let red = style_weekly_limit_line(plain, WeeklyPaceBand::Red, false);
        assert_eq!(red.spans.len(), 1);
        assert_eq!(red.spans[0].content.as_ref(), plain);
        assert_eq!(red.spans[0].style.bg, Some(Color::Red));
        assert_eq!(red.spans[0].style.fg, Some(Color::White));

        let compact_plain = "7d: 50% / 50% | 12:14";
        let compact = style_weekly_limit_line(compact_plain, WeeklyPaceBand::Orange, false);
        assert_eq!(compact.spans.len(), 1);
        assert_eq!(compact.spans[0].content.as_ref(), compact_plain);
        assert_eq!(compact.spans[0].style.bg, Some(WEEKLY_PACE_ORANGE_BG));
        assert_eq!(compact.spans[0].style.fg, Some(Color::White));
    }

    #[test]
    fn classic_horizontal_tokens_keep_full_total_and_non_cached() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let out = format_horizontal_value(
            45_456_785,
            Some(1_756_241),
            UsageMetric::Tokens,
            u16::MAX,
            formatter,
        );
        assert_eq!(out, "45,456,785 / 1,756,241");
    }

    #[test]
    fn system_horizontal_tokens_use_compact_total_and_non_cached() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter =
            DisplayFormatter::new(crate::locale::DisplayStyle::SystemCompact, &system_locale);
        let out = format_horizontal_value(
            45_456_785,
            Some(1_756_241),
            UsageMetric::Tokens,
            u16::MAX,
            formatter,
        );
        assert_eq!(out, "45.46M / 1.76M");
    }

    #[test]
    fn vertical_token_values_compact_only_in_system_mode() {
        let system_locale = crate::locale::SystemLocale::default();
        let classic = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let system =
            DisplayFormatter::new(crate::locale::DisplayStyle::SystemCompact, &system_locale);

        assert_eq!(
            format_vertical_token_value(45_456_785, 20, classic),
            "45456785"
        );
        assert_eq!(
            format_vertical_token_value(45_456_785, 20, system),
            "45.46M"
        );
    }

    #[test]
    fn system_full_compacts_only_tight_vertical_token_values() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter =
            DisplayFormatter::new(crate::locale::DisplayStyle::SystemFull, &system_locale);

        assert_eq!(
            format_horizontal_value(
                45_456_785,
                Some(1_756_241),
                UsageMetric::Tokens,
                u16::MAX,
                formatter,
            ),
            "45 456 785 / 1 756 241"
        );
        assert_eq!(
            format_vertical_token_value(45_456_785, 20, formatter),
            "45 456 785"
        );
        assert_eq!(
            format_horizontal_value(
                45_456_785,
                Some(1_756_241),
                UsageMetric::Tokens,
                8,
                formatter,
            ),
            "45 456 785 / 1 756 241"
        );
        assert_eq!(format_vertical_token_value(45_456_785, 4, formatter), "45M");
    }

    #[test]
    fn vertical_bar_hover_requires_the_filled_bar_and_ignores_gaps() {
        let area = Rect::new(10, 5, 11, 10);
        let values = [50, 100];

        assert_eq!(
            hovered_vertical_bar_index(Some((10, 10)), area, 3, 1, &values, 100),
            Some(0)
        );
        assert_eq!(
            hovered_vertical_bar_index(Some((10, 9)), area, 3, 1, &values, 100),
            None
        );
        assert_eq!(
            hovered_vertical_bar_index(Some((13, 12)), area, 3, 1, &values, 100),
            None
        );
        assert_eq!(
            hovered_vertical_bar_index(Some((14, 5)), area, 3, 1, &values, 100),
            Some(1)
        );
    }

    #[test]
    fn vertical_bar_tooltip_shows_exact_value_and_stays_inside_chart() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(DisplayStyle::Classic, &system_locale);

        assert_eq!(
            format_vertical_bar_tooltip("2026-07-22", 45_456_785, UsageMetric::Tokens, formatter,),
            "2026-07-22 | 45,456,785 tokens"
        );
        assert_eq!(
            chart_tooltip_rect(Rect::new(2, 2, 20, 10), (20, 3), 10),
            Some(Rect::new(8, 4, 12, 3))
        );
    }

    #[test]
    fn weekly_pace_tooltip_reserves_single_cell_horizontal_margins() {
        assert_eq!(
            hover_tooltip_rect_with_horizontal_padding(Rect::new(2, 2, 20, 10), (20, 3), 10, 3, 1),
            Some(Rect::new(6, 4, 14, 5))
        );
    }

    fn codex_row(input: u64, non_cached: u64, output: u64) -> TokenColumns {
        [input, non_cached, output, 0]
    }

    #[test]
    fn horizontal_token_columns_use_input_non_cached_and_output_semantics() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let day = UsageDay {
            day: "2026-09-24".to_string(),
            input_tokens: 2_000,
            cache_write_tokens: 0,
            cache_read_tokens: 8_000,
            output_tokens: 500,
            total_tokens: 10_500,
            agent_time_ms: 0,
            agent_runs: 0,
        };
        let row = usage_day_token_columns(&day, Harness::Codex);
        assert_eq!(row, codex_row(10_000, 2_000, 500));
        let columns = horizontal_token_columns_widths(&[row], 3, u16::MAX, [0; 4], formatter);
        assert_eq!(
            format_horizontal_token_columns(row, 3, 24, columns, formatter),
            "10,000 / 2,000 / 500"
        );
        let fully_cached = UsageDay {
            input_tokens: 0,
            cache_read_tokens: 10_000,
            output_tokens: 0,
            total_tokens: 10_000,
            ..day.clone()
        };
        assert_eq!(
            usage_day_token_columns(&fully_cached, Harness::Codex),
            codex_row(10_000, 0, 0)
        );
        let output_only = UsageDay {
            input_tokens: 0,
            cache_read_tokens: 0,
            output_tokens: 500,
            total_tokens: 500,
            ..day.clone()
        };
        assert_eq!(
            usage_day_token_columns(&output_only, Harness::Codex),
            codex_row(0, 0, 500)
        );
        for (row, expected) in [
            (codex_row(0, 0, 0), "0 / 0 / 0"),
            (codex_row(10_000, 0, 0), "10,000 / 0 / 0"),
            (codex_row(0, 0, 500), "0 / 0 / 500"),
        ] {
            let width = expected.len() as u16;
            let columns = horizontal_token_columns_widths(&[row], 3, u16::MAX, [0; 4], formatter);
            assert_eq!(
                format_horizontal_token_columns(row, 3, width, columns, formatter),
                expected
            );
        }
    }

    #[test]
    fn claude_token_columns_show_total_input_cache_write_cache_read_and_output() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let day = UsageDay {
            day: "2026-09-24".to_string(),
            input_tokens: 2_000,
            cache_write_tokens: 3_000,
            cache_read_tokens: 8_000,
            output_tokens: 500,
            total_tokens: 13_500,
            agent_time_ms: 0,
            agent_runs: 0,
        };
        // INPUT includes the cache writes and reads, as Codex's INPUT does.
        let row = usage_day_token_columns(&day, Harness::Claude);
        assert_eq!(row, [13_000, 3_000, 8_000, 500]);
        let columns = horizontal_token_columns_widths(&[row], 4, u16::MAX, [0; 4], formatter);
        assert_eq!(
            format_horizontal_token_columns(row, 4, 40, columns, formatter),
            "13,000 / 3,000 / 8,000 / 500"
        );
        assert_eq!(
            token_heading_text(Harness::Claude, false),
            "TOKENS (INPUT / CACHE-WRITE / CACHE-READ / OUTPUT)"
        );
    }

    #[test]
    fn horizontal_token_columns_align_rows_and_fit_compact_narrow_and_full_modes() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        assert_eq!(right_align_token_cell("\u{754c}", 3), " \u{754c}");
        let rows = [
            codex_row(0, 0, 0),
            codex_row(121_030_387, 7_630_451, 8_681_443),
            codex_row(403_643_361, 15_714_273, 287_431_139),
        ];
        let columns = horizontal_token_columns_widths(&rows, 3, u16::MAX, [0; 4], formatter);
        let rendered = rows
            .iter()
            .map(|row| format_horizontal_token_columns(*row, 3, u16::MAX, columns, formatter))
            .collect::<Vec<_>>();
        assert_eq!(columns, Some([11, 10, 11, 0]));
        assert!(rendered
            .iter()
            .all(|row| row.find(" / ") == rendered[0].find(" / ")));
        assert!(rendered
            .iter()
            .all(|row| row.rfind(" / ") == rendered[0].rfind(" / ")));

        let millions = codex_row(1_000_000, 2_000_000, 3_000_000);
        let tight = horizontal_token_columns_widths(&[millions], 3, 15, [0; 4], formatter);
        let compact = format_horizontal_token_columns(millions, 3, 15, tight, formatter);
        assert!(UnicodeWidthStr::width(compact.as_str()) <= 15);
        assert_eq!(compact.matches(" / ").count(), 2);
        assert_eq!(compact, "1M / 2M / 3M");
        for style in [
            DisplayStyle::Classic,
            DisplayStyle::SystemCompact,
            DisplayStyle::SystemFull,
        ] {
            let mixed_formatter = DisplayFormatter::new(style, &system_locale);
            let mixed = codex_row(1_000_000, 0, 500);
            let mixed_columns =
                horizontal_token_columns_widths(&[mixed], 3, 15, [0; 4], mixed_formatter);
            assert_eq!(
                format_horizontal_token_columns(mixed, 3, 15, mixed_columns, mixed_formatter),
                "1M / 0 / 500",
                "{style:?}"
            );
        }
        assert_eq!(
            horizontal_token_columns_widths(&rows, 3, 8, [0; 4], formatter),
            None
        );
        assert_eq!(
            format_horizontal_token_columns(codex_row(1, 1, 0), 3, 8, None, formatter),
            "\u{2026}"
        );
        let nines = codex_row(999, 999, 999);
        let one_cell_columns = horizontal_token_columns_widths(&[nines], 3, 9, [0; 4], formatter);
        assert_eq!(
            format_horizontal_token_columns(nines, 3, 9, one_cell_columns, formatter),
            "\u{2026} / \u{2026} / \u{2026}"
        );

        let full_formatter = DisplayFormatter::new(DisplayStyle::SystemFull, &system_locale);
        let full_columns =
            horizontal_token_columns_widths(&rows, 3, u16::MAX, [0; 4], full_formatter);
        let full =
            format_horizontal_token_columns(rows[2], 3, u16::MAX, full_columns, full_formatter);
        assert!(
            full.contains("403 643 361 / 15 714 273 / 287 431 139"),
            "{full:?}"
        );
        assert_eq!(
            format_horizontal_token_columns(codex_row(1, 1, 0), 3, 8, None, full_formatter),
            "\u{2026}"
        );
        let small = codex_row(10_000, 2_000, 500);
        let narrow_full = horizontal_token_columns_widths(&[small], 3, 9, [0; 4], full_formatter);
        assert_eq!(
            format_horizontal_token_columns(small, 3, 9, narrow_full, full_formatter),
            "\u{2026} / \u{2026} / \u{2026}"
        );
    }

    #[test]
    fn project_activity_tokens_show_total_and_out_of_cache() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        let project = ProjectActivity {
            display_path: "/tmp/SFM".to_string(),
            days: Vec::new(),
            last_activity_day: Some("2026-06-05".to_string()),
            total_tokens: 250,
            cache_read_tokens: 150,
            agent_time_ms: 0,
            agent_runs: 0,
        };

        assert_eq!(
            activity_metric_total_label(&project, UsageMetric::Tokens, formatter),
            "250 / 100 tokens"
        );
    }

    #[test]
    fn activity_color_levels_scale_to_project_max() {
        assert_eq!(activity_color_level(0, 100), 0);
        assert_eq!(activity_color_level(1, 100), 1);
        assert_eq!(activity_color_level(50, 100), 2);
        assert_eq!(activity_color_level(100, 100), 4);
    }

    #[test]
    fn activity_project_name_uses_path_leaf() {
        assert_eq!(activity_project_name("/tmp/Starling"), "Starling");
        assert_eq!(activity_project_name(r"C:\src\SFM"), "SFM");
    }

    #[test]
    fn activity_day_cell_width_expands_when_all_weeks_fit() {
        assert_eq!(activity_day_cell_width(108, 54), 2);
        assert_eq!(activity_day_cell_width(107, 54), 1);
    }

    #[test]
    fn activity_weekday_labels_follow_first_weekday() {
        let system_locale = crate::locale::SystemLocale::default();
        let formatter = DisplayFormatter::new(crate::locale::DisplayStyle::Classic, &system_locale);
        assert_eq!(activity_weekday_label(Weekday::Mon, 0, formatter), "Mon");
        assert_eq!(activity_weekday_label(Weekday::Mon, 6, formatter), "Sun");
        assert_eq!(activity_weekday_label(Weekday::Sun, 0, formatter), "");
        assert_eq!(activity_weekday_label(Weekday::Sun, 1, formatter), "Mon");
        assert_eq!(activity_weekday_label(Weekday::Sun, 6, formatter), "");
        assert_eq!(activity_weekday_label(Weekday::Sat, 2, formatter), "Mon");
    }
}
