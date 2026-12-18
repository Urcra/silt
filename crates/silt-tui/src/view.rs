//! Draws the app: what the state shows, with nothing kept between frames.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use silt_daemon::protocol::PermissionAsked;
use silt_proto::AgentState;
use silt_proto::view::ThreadSummary;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{self, App, Focus, LineKind, Load, Row, Scope, artifact_path, web_url};
use crate::dialog::{Dialog, ForkDialog, LinkDialog, NewField, NewThread};
use crate::keymap::{Action, Keys, Mode};
use crate::thread::{self, ThreadView};

/// An OSC 8 terminal hyperlink positioned on screen, emitted after ratatui draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hyperlink {
    pub x: u16,
    pub y: u16,
    pub text: String,
    pub url: String,
    pub style: Style,
}

/// Formats an OSC 8 hyperlink, stripping control characters from `url`.
pub fn format_osc8(url: &str, text: &str) -> String {
    let clean: String = url.chars().filter(|c| !c.is_control()).collect();
    format!("\x1b]8;;{clean}\x1b\\{text}\x1b]8;;\x1b\\")
}

/// Below this width the projects list hides behind `tab`.
pub const SIDEBAR_FROM: u16 = 80;
const SIDEBAR: u16 = 28;

pub fn draw(app: &App, frame: &mut Frame) {
    let _ = draw_with_links(app, frame);
}

pub fn draw_with_links(app: &App, frame: &mut Frame) -> Vec<Hyperlink> {
    let mut links = Vec::new();
    let area = frame.area();
    let pal = &app.palette;
    frame.render_widget(Block::new().style(pal.page()), area);
    if area.height < 3 || area.width < 20 {
        return links;
    }
    let has_overlay = app.active_permission().is_some()
        || app.dialog.is_some()
        || app.keys_open
        || app.line.as_ref().is_some_and(|line| line.kind == LineKind::Command);
    top_bar(app, frame, Rect { height: 1, ..area });
    if let Some(view) = &app.open {
        thread_view(app, view, frame, (!has_overlay).then_some(&mut links));
    } else {
        let body = Rect { y: area.y + 1, height: area.height - 2, ..area };
        let main = if area.width >= SIDEBAR_FROM {
            sidebar(app, frame, Rect { width: SIDEBAR, ..body });
            for y in body.y..body.bottom() {
                put(frame, SIDEBAR, y, "│", Style::new().fg(pal.fg3));
            }
            Rect { x: SIDEBAR + 3, width: area.width.saturating_sub(SIDEBAR + 5), ..body }
        } else if app.focus == Focus::Projects {
            sidebar(app, frame, body);
            Rect { width: 0, ..body }
        } else {
            Rect { x: 2, width: area.width - 4, ..body }
        };
        if main.width > 0 {
            threads(app, frame, main);
        }
    }
    hints(app, frame, Rect { y: area.bottom() - 1, height: 1, ..area });
    if let Some((agent, ask)) = app.active_permission() {
        permission_dialog(app, frame, area, agent, ask);
    }
    if let Some(dialog) = &app.dialog {
        let dialog_links =
            (!app.keys_open && app.line.as_ref().is_none_or(|line| line.kind != LineKind::Command)).then_some(&mut links);
        match dialog {
            Dialog::NewThread(new) => new_thread_dialog(app, frame, area, new),
            Dialog::Fork(fork) => fork_dialog(app, frame, area, fork),
            Dialog::Link(link) => link_dialog(app, frame, area, link, dialog_links),
        }
    }
    if app.keys_open {
        keys(app, frame, area);
    }
    if app.line.as_ref().is_some_and(|line| line.kind == LineKind::Command) {
        command_palette(app, frame, area);
    }
    links
}

fn top_bar(app: &App, frame: &mut Frame, area: Rect) {
    let pal = &app.palette;
    let needs = app.needs_you_count();
    let badge = (needs > 0).then(|| if needs == 1 { "1 needs you".to_owned() } else { format!("{needs} need you") });
    let badge_w = badge.as_ref().map_or(0, |text| text.width() + 4);
    let (place, here) = match &app.open {
        Some(view) => {
            let place = thread::project(view);
            let room = usize::from(area.width).saturating_sub(place.width() + badge_w + 13);
            (place.to_owned(), trunc(&view.title, room))
        }
        None => (app.scope_name(), "Threads".to_owned()),
    };
    let crumbs = Line::from(vec![
        Span::styled(" silt", Style::new().fg(pal.accent_fg).add_modifier(Modifier::BOLD)),
        Span::styled("   ", Style::new()),
        Span::styled(place, Style::new().fg(pal.fg2)),
        Span::styled("  ›  ", Style::new().fg(pal.fg3)),
        Span::styled(here, Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)),
    ]);
    frame.render_widget(Paragraph::new(crumbs).style(pal.bar()), area);
    if let Some(label) = badge {
        let end = area.right().saturating_sub(1);
        let text_w = u16::try_from(label.width()).unwrap_or(u16::MAX);
        if end > text_w + 2 {
            put(frame, end - text_w - 2, area.y, "●", pal.bar().fg(pal.warn));
            put(frame, end - text_w, area.y, &label, pal.bar().fg(pal.warn_fg).add_modifier(Modifier::BOLD));
        }
    }
}

fn sidebar(app: &App, frame: &mut Frame, area: Rect) {
    let pal = &app.palette;
    let width = area.width;
    let mut y = area.y + 1;
    let scopes = app.scopes();
    for (index, entry) in scopes.iter().enumerate() {
        if index == 2 {
            y += 1;
            if y >= area.bottom() {
                break;
            }
            put(frame, 2, y, "PROJECTS", Style::new().fg(pal.fg3).add_modifier(Modifier::BOLD));
            right(frame, width - 1, y, &(scopes.len() - 2).to_string(), Style::new().fg(pal.fg3));
            y += 1;
        }
        if y >= area.bottom() {
            break;
        }
        let current = entry.scope == app.scope;
        let row = Rect { x: area.x, y, width, height: 1 };
        if app.focus == Focus::Projects && index == app.scope_cursor {
            frame.buffer_mut().set_style(row, pal.selected());
        }
        if current {
            put(frame, 0, y, "▌", Style::new().fg(pal.accent));
        }
        let name_style = Style::new().fg(pal.fg1);
        let name_style = if current { name_style.add_modifier(Modifier::BOLD) } else { name_style };
        put(frame, 2, y, &trunc(&entry.name, usize::from(width).saturating_sub(9)), name_style);
        if entry.count > 0 {
            let fg = if entry.scope == Scope::NeedsYou { pal.fg2 } else { pal.fg3 };
            right(frame, width - 1, y, &entry.count.to_string(), Style::new().fg(fg));
            if entry.scope == Scope::NeedsYou {
                put(frame, width - 5, y, "●", Style::new().fg(pal.warn));
            }
        }
        y += 1;
    }
}

fn threads(app: &App, frame: &mut Frame, area: Rect) {
    let pal = &app.palette;
    let mut y = area.y + 1;
    if let Some(problem) = app.problems.first() {
        banner(app, frame, Rect { y, height: 3, ..area }, problem);
        y += 4;
    }
    let filter = match (&app.line, app.filter.is_empty()) {
        (Some(line), _) if line.kind == LineKind::Filter => None,
        (_, true) => app.keymap.hint(Action::Filter).map(|key| format!("{key} filter")),
        (_, false) => Some(format!("filter: {}", app.filter)),
    };
    let filter_w = filter.as_ref().map_or(0, |text| text.width() + 2);
    let header_room = usize::from(area.width).saturating_sub(filter_w);
    let shown = app.shown();
    let working = shown.iter().filter(|thread| working(thread)).count();
    let waiting = shown.iter().filter(|thread| app::needs_you(thread)).count();
    let mut header = vec![
        Span::styled(app.scope_name(), Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" · {}", plural(shown.len(), "thread")), Style::new().fg(pal.fg3)),
    ];
    if working > 0 {
        header.push(Span::styled(format!(" · {working} working"), Style::new().fg(pal.fg3)));
    }
    if waiting > 0 && app.scope != Scope::NeedsYou {
        let part = format!(" · {waiting} waiting");
        let used: usize = header.iter().map(Span::width).sum();
        if used + part.width() <= header_room {
            header.push(Span::styled(part, Style::new().fg(pal.warn_fg)));
        }
    }
    let header_area = Rect { y, height: 1, width: u16::try_from(header_room).unwrap_or(area.width), ..area };
    frame.render_widget(Line::from(header), header_area);
    if let Some(filter) = filter {
        right(frame, area.right(), y, &filter, Style::new().fg(pal.fg3));
    }
    y += 2;
    let list = Rect { y, height: area.bottom().saturating_sub(y), ..area };
    match &app.threads {
        Load::Loading => say(frame, list, "Loading threads…", Style::new().fg(pal.fg3)),
        Load::Failed(error) => say(frame, list, &format!("Couldn't load the threads: {error}"), Style::new().fg(pal.danger)),
        Load::Ready(_) if shown.is_empty() => {
            let text = match (&app.scope, app.filter.is_empty()) {
                (_, false) => format!("No threads match “{}”.", app.filter),
                (Scope::NeedsYou, true) => "No agent is waiting for you.".to_owned(),
                _ => "No threads yet. Run silt claude in a repository to start one.".to_owned(),
            };
            say(frame, list, &text, Style::new().fg(pal.fg3));
        }
        Load::Ready(_) => {
            let rows = app.rows();
            for (row, y) in rows.iter().skip(app.offset).zip(list.y..list.bottom()) {
                let line = Rect { y, height: 1, ..list };
                match row {
                    Row::Section { label, count } => {
                        put(frame, line.x, y, &label.to_uppercase(), Style::new().fg(pal.fg3).add_modifier(Modifier::BOLD));
                        right(frame, line.right(), y, &count.to_string(), Style::new().fg(pal.fg3));
                    }
                    Row::Thread { thread, index } => {
                        let chosen = *index == app.cursor && app.focus == Focus::Threads;
                        thread_row(app, frame, line, thread, chosen);
                    }
                }
            }
        }
    }
}

fn thread_row(app: &App, frame: &mut Frame, area: Rect, thread: &ThreadSummary, chosen: bool) {
    let pal = &app.palette;
    if chosen {
        let x = area.x.saturating_sub(2);
        frame.buffer_mut().set_style(Rect { x, width: area.width + (area.x - x), ..area }, pal.selected());
        put(frame, x, area.y, "▌", Style::new().fg(pal.accent));
    }
    let (dot, fg) = match thread.agent_state {
        Some(AgentState::Working | AgentState::Starting) => ("●", pal.accent),
        Some(AgentState::AwaitingPermission | AgentState::AwaitingInput) => ("●", pal.warn),
        Some(AgentState::Error) => ("●", pal.danger),
        _ => ("○", pal.fg3),
    };
    put(frame, area.x, area.y, dot, Style::new().fg(fg));
    let age = app::age(app.clock.now_ms, thread.last_ms.max(thread.created_ms));
    let width = usize::from(area.width);
    let waiting = app::needs_you(thread);
    // The agent and where it is give way to the title on narrow screens.
    let (agent_w, where_w) = if width >= 70 { (19, 10) } else { (0, 0) };
    let badge_w = if agent_w == 0 && waiting { 11 } else { 0 };
    let title_w = width.saturating_sub(2 + agent_w + where_w + badge_w + 5);
    let mut title_style = Style::new().fg(pal.fg1);
    if chosen {
        title_style = title_style.add_modifier(Modifier::BOLD);
    }
    let mut x = area.x + 2;
    let prefix = if thread.forked_from.is_some() { "↳ " } else { "" };
    put(frame, x, area.y, &trunc(&format!("{prefix}{}", app::title(thread)), title_w.saturating_sub(2)), title_style);
    x += u16::try_from(title_w).unwrap_or(0);
    if agent_w > 0 {
        let agent = thread.agent.as_deref().unwrap_or("");
        put(frame, x, area.y, &trunc(agent, agent_w - 1), Style::new().fg(pal.fg2));
        if waiting {
            put(frame, x + 19, area.y, "needs you", Style::new().fg(pal.warn_fg).add_modifier(Modifier::BOLD));
        } else {
            let place = thread.machine.as_deref().unwrap_or(&thread.location);
            put(frame, x + 19, area.y, &trunc(place, where_w - 1), Style::new().fg(pal.fg3));
        }
    } else if waiting {
        put(frame, x, area.y, "needs you", Style::new().fg(pal.warn_fg).add_modifier(Modifier::BOLD));
    }
    right(frame, area.right(), area.y, &age, Style::new().fg(pal.fg3));
}

fn thread_view(app: &App, view: &ThreadView, frame: &mut Frame, mut links: Option<&mut Vec<Hyperlink>>) {
    let pal = &app.palette;
    let Some(layout) = app.thread_layout() else { return };
    let area = layout.transcript;
    match &view.history {
        Load::Loading => say(frame, area, "Loading the thread…", Style::new().fg(pal.fg3)),
        Load::Failed(error) => say(frame, area, &format!("Couldn't load the thread: {error}"), Style::new().fg(pal.danger)),
        Load::Ready(_) => {
            let transcript = app.transcript().unwrap_or_else(|| crate::transcript::Transcript {
                lines: Vec::new(),
                turns: Vec::new(),
                artifacts: Vec::new(),
            });
            let top = app.transcript_top(transcript.lines.len());
            let chosen = view
                .turn
                .filter(|_| !view.composing && !view.artifacts_open)
                .and_then(|key| transcript.turns.iter().find(|turn| turn.key == key));
            for (at, y) in (top..transcript.lines.len()).zip(area.y..area.bottom()) {
                frame.render_widget(&transcript.lines[at], Rect { y, height: 1, ..area });
                if chosen.is_some_and(|turn| (turn.first..=turn.last).contains(&at)) {
                    put(frame, area.x.saturating_sub(1), y, "▌", Style::new().fg(pal.accent));
                }
            }
            if let (Some(base), Some(out)) = (app.web_base.as_deref(), links.as_deref_mut()) {
                let bottom = top + usize::from(area.height);
                for item in &transcript.artifacts {
                    if item.line < top || item.line >= bottom {
                        continue;
                    }
                    let y = area.y + u16::try_from(item.line - top).unwrap_or(0);
                    let x = area.x + u16::try_from(item.title_col).unwrap_or(0);
                    let room = usize::from(area.right().saturating_sub(x));
                    if room == 0 {
                        continue;
                    }
                    let text = trunc(&item.title_text, room);
                    let url = web_url(base, &artifact_path(&view.id, &item.id, item.version));
                    out.push(Hyperlink {
                        x,
                        y,
                        text,
                        url,
                        style: Style::new().fg(pal.accent_fg).add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                    });
                }
            }
        }
    }
    if let Some(panel) = layout.artifacts {
        artifacts_panel(app, view, frame, panel, links);
    }
    composer(app, view, frame, &layout);
    meta(app, view, frame, layout.meta);
}

fn artifacts_panel(app: &App, view: &ThreadView, frame: &mut Frame, area: Rect, mut links: Option<&mut Vec<Hyperlink>>) {
    let pal = &app.palette;
    let sep_x = area.x.saturating_sub(1);
    let sep_color = if view.artifacts_open { pal.accent } else { pal.fg3 };
    for y in area.y..area.bottom() {
        put(frame, sep_x, y, "│", Style::new().fg(sep_color));
    }
    let artifacts = view.artifacts();
    let x = area.x + 1;
    let inner_w = usize::from(area.width.saturating_sub(2));
    if inner_w < 4 || area.height < 2 {
        return;
    }
    let header_style = Style::new().fg(if view.artifacts_open { pal.accent_fg } else { pal.fg3 }).add_modifier(Modifier::BOLD);
    put(frame, x, area.y, "ARTIFACTS", header_style);
    right(frame, area.right().saturating_sub(1), area.y, &artifacts.len().to_string(), Style::new().fg(pal.fg3));

    let mut y = area.y + 2;
    let list_h = usize::from(area.bottom().saturating_sub(y));
    let visible = (list_h / 2).max(1);
    let cursor = view.artifact_cursor.min(artifacts.len().saturating_sub(1));
    let start = list_offset(cursor, visible, artifacts.len());
    for (idx, item) in artifacts.iter().enumerate().skip(start).take(visible) {
        if y >= area.bottom() {
            break;
        }
        let chosen = view.artifacts_open && idx == cursor;
        let row_rect = Rect { x: area.x, y, width: area.width, height: 1 };
        if chosen {
            frame.buffer_mut().set_style(row_rect, pal.selected());
            put(frame, area.x, y, "▌", Style::new().fg(pal.accent));
        }
        let label = trunc(&item.title, inner_w);
        let mut title_style = Style::new().fg(pal.accent_fg).add_modifier(Modifier::UNDERLINED);
        if chosen {
            title_style = title_style.bg(pal.selected().bg.unwrap_or_default()).add_modifier(Modifier::BOLD);
        }
        put(frame, x, y, &label, title_style);
        if let (Some(base), Some(out)) = (app.web_base.as_deref(), links.as_deref_mut()) {
            let url = web_url(base, &artifact_path(&view.id, &item.id, item.version));
            out.push(Hyperlink { x, y, text: label, url, style: title_style });
        }
        if y + 1 < area.bottom() {
            let detail = if item.version > 0 { format!("{} · v{}", item.kind, item.version) } else { item.kind.clone() };
            put(frame, x, y + 1, &trunc(&detail, inner_w), Style::new().fg(pal.fg3));
        }
        y += 2;
    }
}

fn composer(app: &App, view: &ThreadView, frame: &mut Frame, layout: &thread::ThreadLayout) {
    let pal = &app.palette;
    let border = if view.composing { pal.accent } else { pal.fg3 };
    let block = Block::new().borders(Borders::ALL).border_type(BorderType::Rounded).border_style(Style::new().fg(border));
    let inner = block.inner(layout.composer);
    frame.render_widget(block, layout.composer);
    put(frame, inner.x + 1, inner.y, "›", Style::new().fg(if view.composing { pal.accent } else { pal.fg3 }));
    let x = inner.x + 3;
    if view.draft.is_empty() {
        let mode = app.mode();
        let text = if view.composing {
            let send = app.keymap.hint_in(mode, Action::Send).map(|key| format!("{key} sends"));
            let newline = app.keymap.hint_in(mode, Action::Newline).map(|key| format!("{key} starts a new line"));
            let tips: Vec<String> = send.into_iter().chain(newline).collect();
            format!("Write to {}; {}", view.agent_name(), tips.join(", "))
        } else {
            let prompt = app.keymap.hint(Action::Prompt).or_else(|| app.keymap.hint(Action::Open)).unwrap_or_default();
            format!("{prompt} to write a prompt")
        };
        put(frame, x, inner.y, &trunc(&text, layout.text_width), Style::new().fg(pal.fg3));
    }
    let (rows, (row, col)) = view.draft.rows(layout.text_width);
    let height = usize::from(inner.height);
    let first = (row + 1).saturating_sub(height);
    if !view.draft.is_empty() {
        for (text, y) in rows.iter().skip(first).zip(inner.y..inner.bottom()) {
            put(frame, x, y, text, Style::new().fg(pal.fg1));
        }
    }
    if view.composing && app.line.is_none() && !app.keys_open && app.dialog.is_none() && app.active_permission().is_none() {
        let y = inner.y + u16::try_from(row - first).unwrap_or(0);
        frame.set_cursor_position(Position { x: x + u16::try_from(col).unwrap_or(0), y });
    }
}

/// How the agent stands, under the prompt.
fn meta(app: &App, view: &ThreadView, frame: &mut Frame, area: Rect) {
    let pal = &app.palette;
    let (dot, fg, state) = match view.state() {
        None => ("○", pal.fg3, "not running"),
        Some(AgentState::Starting) => ("●", pal.accent, "starting"),
        Some(AgentState::Working) => ("●", pal.accent, "working"),
        Some(AgentState::AwaitingPermission) => ("●", pal.warn, "asks for permission"),
        Some(AgentState::AwaitingInput) => ("●", pal.warn, "waits for you"),
        Some(AgentState::Idle) => ("○", pal.fg2, "ready"),
        Some(AgentState::Error) => ("●", pal.danger, "failed"),
        Some(AgentState::Stopped) => ("○", pal.fg3, "stopped"),
    };
    let line = Line::from(vec![
        Span::styled(format!(" {dot} "), Style::new().fg(fg)),
        Span::styled(view.agent_name().to_owned(), Style::new().fg(pal.fg2)),
        Span::styled(format!(" · {state}"), Style::new().fg(pal.fg3)),
    ]);
    frame.render_widget(line, area);
    if view.scroll > 0 {
        let follow = app.keymap.hint_in(app.mode(), Action::Bottom).map(|key| format!(" · {key} to follow")).unwrap_or_default();
        right(frame, area.right(), area.y, &format!("↓ {} more{follow}", view.scroll), Style::new().fg(pal.fg3));
    }
}

fn banner(app: &App, frame: &mut Frame, area: Rect, problem: &str) {
    let pal = &app.palette;
    let area = Rect { x: area.x.saturating_sub(1), width: area.width + 2, ..area };
    let block = Block::new().borders(Borders::ALL).border_type(BorderType::Rounded).border_style(Style::new().fg(pal.warn));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.buffer_mut().set_style(inner, pal.warning());
    let more = app.problems.len() - 1;
    let text = if more > 0 { format!("{problem} (and {more} more)") } else { problem.to_owned() };
    let hint = app.keymap.hint(Action::Back).map(|key| format!("{key} dismiss")).unwrap_or_default();
    let room = usize::from(inner.width).saturating_sub(hint.width() + 5);
    put(frame, inner.x + 1, inner.y, "!", pal.warning().fg(pal.warn).add_modifier(Modifier::BOLD));
    put(frame, inner.x + 3, inner.y, &trunc(&text, room), pal.warning());
    right(frame, inner.right() - 1, inner.y, &hint, pal.warning().fg(pal.fg2));
}

fn hints(app: &App, frame: &mut Frame, area: Rect) {
    let pal = &app.palette;
    frame.render_widget(Block::new().style(pal.bar()), area);
    let modal_overlay = app.dialog.is_some() || app.active_permission().is_some();
    let (badge, badge_style) = match app.line.as_ref().map(|line| line.kind) {
        Some(LineKind::Command) => (" COMMAND ", Style::new().fg(pal.accent_fg).bg(pal.accent_tint).add_modifier(Modifier::BOLD)),
        Some(LineKind::Filter) => (" FILTER ", Style::new().fg(pal.accent_fg).bg(pal.accent_tint).add_modifier(Modifier::BOLD)),
        None => match app.mode() {
            Mode::Normal => (" NORMAL ", pal.mode(false)),
            Mode::Insert => (" INSERT ", pal.mode(true)),
        },
    };
    let mut spans = Vec::new();
    if (!modal_overlay && app.keymap.preset.modal()) || app.line.is_some() {
        spans.push(Span::styled(badge, badge_style));
        spans.push(Span::raw(" "));
    } else {
        spans.push(Span::raw(" "));
    }
    let start = spans.iter().map(Span::width).sum::<usize>();
    if let Some(line) = &app.line {
        let lead = if line.kind == LineKind::Filter { "/" } else { ":" };
        spans.push(Span::styled(format!("{lead}{}", line.text), Style::new().fg(pal.fg1)));
        let x = start + 1 + line.text.width();
        frame.set_cursor_position(Position { x: area.x + u16::try_from(x).unwrap_or(0), y: area.y });
    } else if let Some(notice) = &app.notice {
        let fg = if notice.error { pal.danger } else { pal.fg1 };
        spans.push(Span::styled(notice.text.clone(), Style::new().fg(fg)));
    } else {
        let mut used = start;
        let max = usize::from(area.width);
        for (key, label) in hint_items(app) {
            let need = key.width() + 2 + 1 + label.width();
            if used + need > max {
                break;
            }
            spans.push(Span::styled(format!(" {key} "), pal.key()));
            spans.push(Span::styled(format!(" {label}  "), Style::new().fg(pal.fg2)));
            used += need + 2;
        }
    }
    frame.render_widget(Line::from(spans), area);
    if !app.pending().is_empty() {
        let pending = Keys(app.pending().to_vec()).to_string();
        right(frame, area.right() - 1, area.y, &pending, Style::new().fg(pal.fg2));
    }
}

fn hint_items(app: &App) -> Vec<(String, String)> {
    if let Some(dialog) = &app.dialog {
        return match dialog {
            Dialog::NewThread(new) => match new.focus {
                NewField::Project | NewField::Agent => vec![
                    ("j/k".to_owned(), "choose".to_owned()),
                    ("⏎".to_owned(), "next".to_owned()),
                    ("tab".to_owned(), "switch".to_owned()),
                    ("esc".to_owned(), "cancel".to_owned()),
                ],
                NewField::Prompt => vec![
                    ("⏎".to_owned(), "start".to_owned()),
                    ("alt+⏎".to_owned(), "new line".to_owned()),
                    ("ctrl+g".to_owned(), "editor".to_owned()),
                    ("backtab".to_owned(), "back".to_owned()),
                    ("esc".to_owned(), "cancel".to_owned()),
                ],
            },
            Dialog::Fork(_) => vec![
                ("j/k".to_owned(), "choose".to_owned()),
                ("⏎".to_owned(), "fork".to_owned()),
                ("esc".to_owned(), "cancel".to_owned()),
            ],
            Dialog::Link(_) => vec![("esc".to_owned(), "close".to_owned())],
        };
    }
    if let Some((_, ask)) = app.active_permission() {
        let mut items: Vec<(String, String)> = ask
            .options
            .iter()
            .take(3)
            .enumerate()
            .map(|(index, (_, label))| ((index + 1).to_string(), label.to_lowercase()))
            .collect();
        if app.other_ask_waiting() {
            items.push(("tab".to_owned(), "next waiting".to_owned()));
        }
        items.push(("esc".to_owned(), "later".to_owned()));
        return items;
    }
    let keymap = &app.keymap;
    let mode = app.mode();
    let mut items = Vec::new();
    if let Some(view) = &app.open {
        if view.artifacts_open {
            let one = |action| keymap.hint_in(mode, action);
            let pair = |a, b| Some(format!("{}/{}", one(a)?, one(b)?));
            let candidates = [
                (pair(Action::Down, Action::Up), "choose"),
                (one(Action::Open).or_else(|| one(Action::OpenArtifact)), "open in browser"),
                (one(Action::Focus), "conversation"),
                (one(Action::Back), "back"),
                (one(Action::Keys), "keys"),
            ];
            return candidates.into_iter().filter_map(|(key, label)| Some((key?, label.to_owned()))).collect();
        }
        let has_artifacts = !view.artifacts().is_empty();
        let working = matches!(view.state(), Some(AgentState::Working | AgentState::AwaitingPermission | AgentState::Starting));
        let one = |action| keymap.hint_in(mode, action);
        let pair = |a, b| Some(format!("{}/{}", one(a)?, one(b)?));
        let insert = mode == Mode::Insert;
        let back = keymap.keys_for(mode, Action::Back);
        let esc = Keys(vec![crate::keymap::Key::plain(ratatui::crossterm::event::KeyCode::Esc)]);
        let back = if back.contains(&esc) { Some(esc.to_string()) } else { back.first().map(ToString::to_string) };
        let candidates = [
            (insert.then(|| one(Action::Send)).flatten(), "send"),
            (insert.then(|| one(Action::Newline)).flatten(), "new line"),
            (insert.then(|| one(Action::Editor)).flatten(), "editor"),
            ((!insert).then(|| one(Action::Prompt)).flatten(), "write"),
            ((!insert).then(|| pair(Action::Down, Action::Up)).flatten(), "scroll"),
            ((!insert).then(|| pair(Action::NextTurn, Action::PreviousTurn)).flatten(), "turns"),
            ((!insert).then(|| one(Action::Fold)).flatten(), "fold"),
            (has_artifacts.then(|| one(Action::OpenArtifact)).flatten(), "open artifact"),
            ((!insert && has_artifacts).then(|| one(Action::Focus)).flatten(), "artifacts"),
            ((!insert).then(|| one(Action::Fork)).flatten(), "fork"),
            (working.then(|| one(Action::Stop)).flatten(), "stop"),
            (back, if insert && keymap.preset.modal() { "done" } else { "back" }),
            (one(Action::Keys), "keys"),
        ];
        return candidates.into_iter().filter_map(|(key, label)| Some((key?, label.to_owned()))).collect();
    }
    if let (Some(down), Some(up)) = (keymap.hint(Action::Down), keymap.hint(Action::Up)) {
        items.push((format!("{down}/{up}"), "move".to_owned()));
    }
    for (action, label) in [
        (Action::Open, "open"),
        (Action::NewThread, "new"),
        (Action::Filter, "filter"),
        (Action::Focus, "projects"),
        (Action::Keys, "keys"),
        (Action::Quit, "quit"),
        (Action::Fork, "fork"),
        (Action::Command, "command"),
    ] {
        if let Some(key) = keymap.hint(action) {
            items.push((key, label.to_owned()));
        }
    }
    items
}

/// The agent's permission ask, centered over the thread.
fn permission_dialog(app: &App, frame: &mut Frame, area: Rect, agent: &str, ask: &PermissionAsked) {
    let pal = &app.palette;
    let width = area.width.saturating_sub(4).min(72);
    let inner_w = usize::from(width.saturating_sub(6));
    let title_lines = wrap_text(&ask.title, inner_w);
    let unchecked_lines = ask.unchecked.as_deref().map(|why| wrap_text(why, inner_w)).unwrap_or_default();
    let plan_lines: Vec<String> =
        ask.plan.as_deref().map(|plan| wrap_text(plan, inner_w).into_iter().take(6).collect()).unwrap_or_default();
    let options: Vec<(String, &str)> =
        ask.options.iter().take(9).enumerate().map(|(index, (_, label))| ((index + 1).to_string(), label.as_str())).collect();
    let inline_w: usize = options.iter().map(|(key, label)| key.width() + label.width() + 7).sum();
    let inline = !options.is_empty() && inline_w <= inner_w;
    let option_rows = if inline { 1 } else { options.len().max(1) };

    let mut content_h = 1 + title_lines.len();
    if !unchecked_lines.is_empty() {
        content_h += 1 + unchecked_lines.len();
    }
    if !plan_lines.is_empty() {
        content_h += 1 + plan_lines.len();
    }
    content_h += 1 + option_rows + 2;
    let height = u16::try_from(content_h + 2).unwrap_or(u16::MAX).min(area.height.saturating_sub(2));
    let popup = centered(area, width, height);
    frame.render_widget(Clear, popup);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal.warn))
        .title(Span::styled(format!(" {agent} asks "), Style::new().fg(pal.warn).add_modifier(Modifier::BOLD)))
        .style(pal.panel());
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let x = inner.x + 2;
    let mut y = inner.y + 1;
    let footer_y = inner.bottom().saturating_sub(1);
    for line in &title_lines {
        if y >= footer_y {
            break;
        }
        put(frame, x, y, line, pal.panel().fg(pal.fg1).add_modifier(Modifier::BOLD));
        y += 1;
    }
    if !unchecked_lines.is_empty() && y + 1 < footer_y {
        y += 1;
        for line in &unchecked_lines {
            if y >= footer_y {
                break;
            }
            put(frame, x, y, line, pal.panel().fg(pal.warn_fg));
            y += 1;
        }
    }
    if !plan_lines.is_empty() && y + 1 < footer_y {
        y += 1;
        for line in &plan_lines {
            if y >= footer_y {
                break;
            }
            put(frame, x, y, line, pal.panel().fg(pal.fg2));
            y += 1;
        }
    }
    y += 1;
    if inline {
        if y < footer_y {
            let mut cx = x;
            for (index, (key, label)) in options.iter().enumerate() {
                let badge = format!(" {key} ");
                let badge_style = if index == 0 { pal.mode(true) } else { pal.key() };
                put(frame, cx, y, &badge, badge_style);
                cx += u16::try_from(badge.width()).unwrap_or(0);
                let text = format!(" {label}   ");
                put(frame, cx, y, &text, pal.panel().fg(pal.fg1));
                cx += u16::try_from(text.width()).unwrap_or(0);
            }
        }
    } else {
        for (index, (key, label)) in options.iter().enumerate() {
            if y >= footer_y {
                break;
            }
            let badge = format!(" {key} ");
            let badge_style = if index == 0 { pal.mode(true) } else { pal.key() };
            put(frame, x, y, &badge, badge_style);
            let label_x = x + u16::try_from(badge.width()).unwrap_or(0) + 1;
            put(frame, label_x, y, &trunc(label, inner_w.saturating_sub(badge.width() + 1)), pal.panel().fg(pal.fg1));
            y += 1;
        }
    }
    let footer = if app.other_ask_waiting() {
        "tab next waiting · esc answer later in Needs you"
    } else {
        "esc answer later in Needs you"
    };
    put(frame, x, footer_y, &trunc(footer, inner_w), pal.panel().fg(pal.fg3));
}

/// Starts a new thread: pick a project and an agent, then write the first prompt.
fn new_thread_dialog(app: &App, frame: &mut Frame, area: Rect, dialog: &NewThread) {
    let pal = &app.palette;
    let width = area.width.saturating_sub(4).min(74);
    let inner_w = usize::from(width.saturating_sub(6));
    let proj_rows = dialog.projects.len().clamp(1, 5);
    let agent_rows = dialog.agents.len().clamp(1, 4);
    let prompt_rows = dialog.draft.rows(inner_w.saturating_sub(6)).0.len().clamp(1, 4);
    let want_h = if dialog.loading {
        6
    } else {
        1 + 1 + proj_rows + 1 + 1 + agent_rows + 1 + 1 + (prompt_rows + 2) + 2 + usize::from(dialog.error.is_some())
    };
    let height = u16::try_from(want_h + 2).unwrap_or(u16::MAX).min(area.height.saturating_sub(2));
    let popup = centered(area, width, height);
    frame.render_widget(Clear, popup);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal.accent))
        .title(Span::styled(" New thread ", Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)))
        .style(pal.panel());
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let x = inner.x + 2;
    let mut y = inner.y + 1;
    let bottom = inner.bottom().saturating_sub(1);
    if dialog.loading {
        put(frame, x, y, "Loading projects and agents…", pal.panel().fg(pal.fg3));
        return;
    }

    // Project list
    let proj_active = dialog.focus == NewField::Project;
    put(frame, x, y, "PROJECT", pal.panel().fg(if proj_active { pal.accent_fg } else { pal.fg3 }).add_modifier(Modifier::BOLD));
    y += 1;
    let proj_start = list_offset(dialog.project, proj_rows, dialog.projects.len());
    for (idx, choice) in dialog.projects.iter().enumerate().skip(proj_start).take(proj_rows) {
        if y >= bottom {
            break;
        }
        let chosen = idx == dialog.project;
        let row = Rect { x: inner.x + 1, y, width: inner.width.saturating_sub(2), height: 1 };
        if chosen && proj_active {
            frame.buffer_mut().set_style(row, pal.selected());
            put(frame, row.x, y, "▌", Style::new().fg(pal.accent));
        } else if chosen {
            put(frame, row.x, y, "●", pal.panel().fg(pal.accent));
        }
        let label_w = (inner_w / 2).max(16);
        let style = if chosen { pal.fg1 } else { pal.fg2 };
        let style = if chosen { Style::new().fg(style).add_modifier(Modifier::BOLD) } else { Style::new().fg(style) };
        put(frame, x + 1, y, &trunc(&choice.label, label_w.saturating_sub(2)), style);
        let detail_w = inner_w.saturating_sub(label_w + 2);
        if detail_w > 6 {
            right(frame, inner.right() - 2, y, &trunc(&choice.detail, detail_w), Style::new().fg(pal.fg3));
        }
        y += 1;
    }

    // Agent list
    y += 1;
    if y < bottom {
        let agent_active = dialog.focus == NewField::Agent;
        put(
            frame,
            x,
            y,
            "AGENT",
            pal.panel().fg(if agent_active { pal.accent_fg } else { pal.fg3 }).add_modifier(Modifier::BOLD),
        );
        y += 1;
        if dialog.agents.is_empty() {
            if y < bottom {
                put(frame, x + 1, y, "No agent can start on this machine", pal.panel().fg(pal.danger));
                y += 1;
            }
        } else {
            let agent_start = list_offset(dialog.agent, agent_rows, dialog.agents.len());
            for (idx, choice) in dialog.agents.iter().enumerate().skip(agent_start).take(agent_rows) {
                if y >= bottom {
                    break;
                }
                let chosen = idx == dialog.agent;
                let row = Rect { x: inner.x + 1, y, width: inner.width.saturating_sub(2), height: 1 };
                if chosen && agent_active {
                    frame.buffer_mut().set_style(row, pal.selected());
                    put(frame, row.x, y, "▌", Style::new().fg(pal.accent));
                } else if chosen {
                    put(frame, row.x, y, "●", pal.panel().fg(pal.accent));
                }
                let style = if chosen { Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD) } else { Style::new().fg(pal.fg2) };
                put(frame, x + 1, y, &trunc(&choice.name, inner_w.saturating_sub(2)), style);
                y += 1;
            }
        }
    }

    // First prompt box
    y += 1;
    if y + 3 <= inner.bottom() {
        let prompt_active = dialog.focus == NewField::Prompt;
        put(
            frame,
            x,
            y,
            "FIRST PROMPT",
            pal.panel().fg(if prompt_active { pal.accent_fg } else { pal.fg3 }).add_modifier(Modifier::BOLD),
        );
        y += 1;
        let box_h = u16::try_from(prompt_rows + 2).unwrap_or(3).min(inner.bottom().saturating_sub(y + 1));
        let box_area = Rect { x, y, width: inner.width.saturating_sub(4), height: box_h };
        let border = if prompt_active { pal.accent } else { pal.fg3 };
        let box_block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(border))
            .style(pal.panel());
        let box_inner = box_block.inner(box_area);
        frame.render_widget(box_block, box_area);
        put(frame, box_inner.x + 1, box_inner.y, "›", Style::new().fg(border));
        let tx = box_inner.x + 3;
        let tw = usize::from(box_inner.width.saturating_sub(4));
        if dialog.draft.is_empty() {
            let placeholder = if dialog.starting { "Starting…" } else { "Write the first prompt…" };
            put(frame, tx, box_inner.y, &trunc(placeholder, tw), pal.panel().fg(pal.fg3));
        } else {
            let (rows, (row, _)) = dialog.draft.rows(tw);
            let h = usize::from(box_inner.height);
            let first = (row + 1).saturating_sub(h);
            for (text, ly) in rows.iter().skip(first).zip(box_inner.y..box_inner.bottom()) {
                put(frame, tx, ly, text, pal.panel().fg(pal.fg1));
            }
        }
        if prompt_active && !dialog.starting && !app.keys_open && app.line.is_none() {
            let (_, (row, col)) = dialog.draft.rows(tw);
            let h = usize::from(box_inner.height);
            let first = (row + 1).saturating_sub(h);
            let cy = box_inner.y + u16::try_from(row - first).unwrap_or(0);
            frame.set_cursor_position(Position { x: tx + u16::try_from(col).unwrap_or(0), y: cy });
        }
    }

    if let Some(error) = &dialog.error {
        put(frame, x, inner.bottom().saturating_sub(1), &trunc(error, inner_w), pal.panel().fg(pal.danger));
    } else if dialog.starting {
        put(frame, x, inner.bottom().saturating_sub(1), "Starting thread…", pal.panel().fg(pal.fg2));
    }
}

/// Forks the chosen thread from its latest state or a chosen turn.
fn fork_dialog(app: &App, frame: &mut Frame, area: Rect, dialog: &ForkDialog) {
    let pal = &app.palette;
    let width = area.width.saturating_sub(4).min(72);
    let inner_w = usize::from(width.saturating_sub(6));
    let options = dialog.options();
    let list_rows = options.len().clamp(1, 8);
    let want_h = 4 + list_rows + 2;
    let height = u16::try_from(want_h + 2).unwrap_or(u16::MAX).min(area.height.saturating_sub(2));
    let popup = centered(area, width, height);
    frame.render_widget(Clear, popup);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal.accent))
        .title(Span::styled(" Fork thread ", Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)))
        .style(pal.panel());
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let x = inner.x + 2;
    let mut y = inner.y + 1;
    let footer_y = inner.bottom().saturating_sub(1);
    put(frame, x, y, &trunc(&dialog.title, inner_w), pal.panel().fg(pal.fg1).add_modifier(Modifier::BOLD));
    y += 2;
    if let Load::Failed(error) = &dialog.clone {
        put(frame, x, y, &trunc(&format!("Can't fork here: {error}"), inner_w), pal.panel().fg(pal.danger));
        return;
    }
    if matches!(dialog.turns, Load::Loading) || matches!(dialog.clone, Load::Loading) {
        put(frame, x, y, "Loading turns…", pal.panel().fg(pal.fg3));
        return;
    }
    if let Load::Failed(error) = &dialog.turns {
        put(frame, x, y, &trunc(&format!("Couldn't load turns: {error}"), inner_w), pal.panel().fg(pal.danger));
        return;
    }

    put(frame, x, y, "FORK FROM", pal.panel().fg(pal.fg3).add_modifier(Modifier::BOLD));
    y += 1;
    let visible = usize::from(footer_y.saturating_sub(y)).min(list_rows);
    let start = list_offset(dialog.cursor, visible.max(1), options.len());
    for (idx, option) in options.iter().enumerate().skip(start).take(visible) {
        let chosen = idx == dialog.cursor;
        let row = Rect { x: inner.x + 1, y, width: inner.width.saturating_sub(2), height: 1 };
        if chosen {
            frame.buffer_mut().set_style(row, pal.selected());
            put(frame, row.x, y, "▌", Style::new().fg(pal.accent));
        }
        let label_style = if chosen { Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD) } else { Style::new().fg(pal.fg2) };
        put(frame, x + 1, y, &option.label, label_style);
        let prompt_x = x + 11;
        let prompt_w = inner_w.saturating_sub(11);
        put(frame, prompt_x, y, &trunc(&option.prompt, prompt_w), Style::new().fg(pal.fg3));
        y += 1;
    }
    if let Some(error) = &dialog.error {
        put(frame, x, footer_y, &trunc(error, inner_w), pal.panel().fg(pal.danger));
    } else if dialog.forking {
        put(frame, x, footer_y, "Forking thread…", pal.panel().fg(pal.fg2));
    } else {
        put(frame, x, footer_y, "j/k pick a turn · ⏎ fork · esc cancel", pal.panel().fg(pal.fg3));
    }
}

/// Shows a web UI link over SSH (with port-forwarding hint) or when launching the browser fails.
fn link_dialog(app: &App, frame: &mut Frame, area: Rect, dialog: &LinkDialog, mut links: Option<&mut Vec<Hyperlink>>) {
    let pal = &app.palette;
    let width = area.width.saturating_sub(4).min(76);
    let inner_w = usize::from(width.saturating_sub(6)).max(12);
    let url_lines = wrap_chars(&dialog.url, inner_w);
    let forward = dialog.ssh.then(|| match dialog.port {
        Some(port) => format!("ssh -L {port}:127.0.0.1:{port} <host>"),
        None => "ssh -L <port>:127.0.0.1:<port> <host>".to_owned(),
    });
    let lead = if dialog.ssh {
        "Running over SSH. Forward the daemon's port, then open this link locally:"
    } else {
        "Couldn't launch a local browser. Open this link in your browser:"
    };
    let lead_lines = wrap_text(lead, inner_w);
    let want_h = lead_lines.len() + 1 + url_lines.len() + if forward.is_some() { 3 } else { 0 } + 3;
    let height = u16::try_from(want_h + 2).unwrap_or(u16::MAX).min(area.height.saturating_sub(2));
    let popup = centered(area, width, height);
    frame.render_widget(Clear, popup);
    let heading = format!(" {} ", trunc(&dialog.title, inner_w.saturating_sub(2)));
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal.accent))
        .title(Span::styled(heading, Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)))
        .style(pal.panel());
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let x = inner.x + 2;
    let mut y = inner.y + 1;
    let footer_y = inner.bottom().saturating_sub(1);
    for line in &lead_lines {
        if y >= footer_y {
            break;
        }
        put(frame, x, y, line, pal.panel().fg(pal.fg2));
        y += 1;
    }
    y += 1;
    let link_style = pal.panel().fg(pal.accent_fg).add_modifier(Modifier::UNDERLINED);
    for line in &url_lines {
        if y >= footer_y {
            break;
        }
        put(frame, x, y, line, link_style);
        if let Some(out) = links.as_deref_mut() {
            out.push(Hyperlink { x, y, text: line.clone(), url: dialog.url.clone(), style: link_style });
        }
        y += 1;
    }
    if let Some(cmd) = forward {
        y += 1;
        if y < footer_y {
            put(frame, x, y, "PORT FORWARD", pal.panel().fg(pal.fg3).add_modifier(Modifier::BOLD));
            y += 1;
        }
        if y < footer_y {
            put(frame, x, y, &trunc(&cmd, inner_w), pal.panel().fg(pal.fg1).add_modifier(Modifier::BOLD));
        }
    }
    put(frame, x, footer_y, "esc close", pal.panel().fg(pal.fg3));
}

fn wrap_chars(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    let mut line = String::new();
    let mut used = 0usize;
    for c in text.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > width && !line.is_empty() {
            out.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push(c);
        used += cw;
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width: width.min(area.width),
        height: height.min(area.height),
    }
}

fn list_offset(cursor: usize, visible: usize, total: usize) -> usize {
    if total <= visible || cursor < visible { 0 } else { (cursor + 1 - visible).min(total - visible) }
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut line = String::new();
        for word in raw.split_whitespace() {
            if line.is_empty() {
                line.push_str(&trunc(word, width));
            } else if line.width() + 1 + word.width() <= width {
                line.push(' ');
                line.push_str(word);
            } else {
                out.push(line);
                line = trunc(word, width);
            }
        }
        if !line.is_empty() || raw.is_empty() {
            out.push(line);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Every action and its keys, over the screen.
fn keys(app: &App, frame: &mut Frame, area: Rect) {
    let pal = &app.palette;
    let rows: Vec<(String, bool, &Action)> = Action::ALL
        .iter()
        .map(|action| {
            let mut changed = app.keymap.action_changed(*action);
            let mut names: Vec<String> = Vec::new();
            for mode in [Mode::Normal, Mode::Insert] {
                for keys in app.keymap.keys_for(mode, *action) {
                    changed |= app.keymap.changed(mode, &keys);
                    let name = keys.to_string();
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
            (names.join("  "), changed, action)
        })
        .collect();
    let width = area.width.saturating_sub(4).min(84);
    let height = u16::try_from(rows.len() + 4).unwrap_or(u16::MAX).min(area.height.saturating_sub(2));
    let popup = Rect { x: area.x + (area.width - width) / 2, y: area.y + (area.height - height) / 2, width, height };
    frame.render_widget(Clear, popup);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal.fg3))
        .title(Span::styled(" Keys ", Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)))
        .style(pal.panel());
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let (key_w, name_w) = (20, 23);
    let shown = usize::from(inner.height.saturating_sub(2));
    let top = app.keys_top.min(rows.len().saturating_sub(shown));
    for ((keys, changed, action), y) in rows.iter().skip(top).zip(inner.y + 1..inner.bottom() - 1) {
        let room = usize::from(inner.width).saturating_sub(3 + key_w + name_w);
        if *changed {
            put(frame, inner.x + 1, y, "•", Style::new().fg(pal.accent));
        }
        put(frame, inner.x + 3, y, &trunc(keys, key_w - 1), Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD));
        put(frame, inner.x + 3 + 20, y, action.name(), Style::new().fg(pal.accent_fg));
        put(frame, inner.x + 3 + 43, y, &trunc(action.about(), room), Style::new().fg(pal.fg2));
    }
    if top + shown < rows.len() {
        let more = format!("↓ {} more", rows.len() - top - shown);
        right(frame, inner.right() - 1, inner.bottom() - 1, &more, Style::new().fg(pal.fg3));
    }
}

/// Matching actions above the `:` command line, doubling as the command palette.
fn command_palette(app: &App, frame: &mut Frame, area: Rect) {
    let (Some(line), Some(matches)) = (&app.line, app.palette()) else { return };
    if area.height < 5 || area.width < 24 {
        return;
    }
    let pal = &app.palette;
    let max_rows = usize::from(area.height.saturating_sub(4)).min(10);
    if max_rows == 0 {
        return;
    }
    let visible = matches.len().clamp(1, max_rows);
    let height = u16::try_from(visible + 2).unwrap_or(3);
    let width = area.width.saturating_sub(2).min(84);
    let popup = Rect { x: area.x + 1, y: area.bottom() - 1 - height, width, height };
    frame.render_widget(Clear, popup);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal.accent))
        .title(Span::styled(" Command ", Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)))
        .style(pal.panel());
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let hint = "tab complete · ↑/↓ pick · ⏎ run";
    if usize::from(popup.width) > hint.width() + 16 {
        right(frame, popup.right().saturating_sub(2), popup.y, &format!(" {hint} "), Style::new().fg(pal.fg3));
    }

    if matches.is_empty() {
        put(frame, inner.x + 2, inner.y, "No matching action", pal.panel().fg(pal.fg3));
        return;
    }

    let active = line.moved || !line.text.trim().is_empty();
    let pick = line.pick.min(matches.len() - 1);
    let start = list_offset(pick, visible, matches.len());
    let name_w = 23usize;
    let mode = app.mode();
    for (idx, action) in matches.iter().enumerate().skip(start).take(visible) {
        let y = inner.y + u16::try_from(idx - start).unwrap_or(0);
        let chosen = active && idx == pick;
        let row = Rect { x: inner.x, y, width: inner.width, height: 1 };
        if chosen {
            frame.buffer_mut().set_style(row, pal.selected());
            put(frame, inner.x, y, "▌", Style::new().fg(pal.accent));
        }
        let key = app.keymap.hint_in(mode, *action).or_else(|| app.keymap.hint(*action)).unwrap_or_default();
        let key_w = if key.is_empty() { 0 } else { key.width() + 2 };
        let name_style =
            if chosen { Style::new().fg(pal.accent_fg).add_modifier(Modifier::BOLD) } else { Style::new().fg(pal.accent_fg) };
        let about_style = if chosen { Style::new().fg(pal.fg1) } else { Style::new().fg(pal.fg2) };
        put(frame, inner.x + 2, y, &trunc(action.name(), name_w - 1), name_style);
        let about_x = inner.x + 2 + u16::try_from(name_w).unwrap_or(0);
        let about_w = usize::from(inner.width).saturating_sub(2 + name_w + key_w + 1);
        if about_w > 0 {
            put(frame, about_x, y, &trunc(action.about(), about_w), about_style);
        }
        if !key.is_empty() && inner.right() > about_x + u16::try_from(key_w).unwrap_or(0) {
            right(frame, inner.right().saturating_sub(1), y, &key, Style::new().fg(pal.fg3));
        }
    }
}

fn say(frame: &mut Frame, area: Rect, text: &str, style: Style) {
    if area.height > 0 {
        put(frame, area.x, area.y, &trunc(text, usize::from(area.width)), style);
    }
}

/// Writes `text` at `x`, `y`, keeping the ground already there.
fn put(frame: &mut Frame, x: u16, y: u16, text: &str, style: Style) {
    let area = frame.area();
    if y < area.bottom() && x < area.right() {
        frame.buffer_mut().set_stringn(x, y, text, usize::from(area.right() - x), style);
    }
}

/// Writes `text` ending just before column `end`.
fn right(frame: &mut Frame, end: u16, y: u16, text: &str, style: Style) {
    let width = u16::try_from(text.width()).unwrap_or(u16::MAX);
    put(frame, end.saturating_sub(width), y, text, style);
}

/// Cuts `text` to `width` columns, ending it with `…` when cut.
pub fn trunc(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
}

fn working(thread: &ThreadSummary) -> bool {
    matches!(thread.agent_state, Some(AgentState::Working | AgentState::Starting))
}

#[cfg(test)]
mod tests {
    use crate::keymap::Preset;
    use crate::testing::{app, press, screen};

    #[test]
    fn the_threads_list_shows_today_then_earlier_beside_the_projects() {
        let app = app(Preset::Vim, 100, 13);
        assert_eq!(
            screen(&app),
            " silt   All threads  ›  Threads                                                       ● 1 needs you
                            │
  Needs you            ●  1 │  All threads · 5 threads · 1 working · 1 waiting            / filter
▌ All threads             5 │
                            │  TODAY                                                             3
  PROJECTS                3 │▌ ● If i wanted a tui for silt would that be possible?            now
  silt                    3 │  ● Let's plan and design a bit                      needs you     2h
  firmware-hal            1 │  ○ Bring up the I2C driver                                        3h
  Chats                   1 │  EARLIER                                                           2
                            │  ○ What are Silt orgs?                                            3d
                            │  ○ Can I change the diff viewer to unified?                       6d
                            │
 NORMAL   j/k  move   ⏎  open   ctrl+n  new   /  filter   tab  projects   ?  keys   q  quit
"
        );
    }

    #[test]
    fn a_narrow_terminal_shows_the_projects_in_place_of_the_threads() {
        let mut app = app(Preset::Plain, 60, 11);
        assert_eq!(
            screen(&app),
            " silt   All threads  ›  Threads               ● 1 needs you

  All threads · 5 threads · 1 working        ctrl+f filter

  TODAY                                                  3
▌ ● If i wanted a tui for silt would that be possi…    now
  ● Let's plan and design a bit           needs you     2h
  ○ Bring up the I2C driver                             3h
  EARLIER                                                2
  ○ What are Silt orgs?                                 3d
  down/up  move   ⏎  open   ctrl+n  new   ctrl+f  filter
"
        );
        press(&mut app, "<tab>");
        assert!(screen(&app).contains("\n  PROJECTS                                                3\n"), "{}", screen(&app));
    }

    #[test]
    fn the_filter_is_written_at_the_bottom() {
        let mut app = app(Preset::Vim, 100, 10);
        press(&mut app, "/orgs");
        let screen = screen(&app);
        assert!(screen.ends_with(" FILTER  /orgs\n"), "{screen}");
        assert!(screen.contains("▌ ○ What are Silt orgs?"), "{screen}");
    }

    #[test]
    fn a_mistake_in_tui_toml_is_a_banner_until_dismissed() {
        let mut app = app(Preset::Vim, 110, 14);
        app.problems = vec!["tui.toml line 7: no action thread.frok; F does nothing".to_owned()];
        assert!(screen(&app).contains("│ ! tui.toml line 7: no action thread.frok; F does nothing"), "{}", screen(&app));
        press(&mut app, "<esc>");
        assert!(!screen(&app).contains("tui.toml"));
    }

    #[test]
    fn keys_lists_every_action_and_marks_those_changed() {
        let mut app = app(Preset::Vim, 100, 34);
        app.keymap.bind(crate::keymap::Mode::Normal, "ctrl+j".parse().unwrap(), crate::keymap::Action::Down);
        app.keymap.unbind(crate::keymap::Mode::Normal, "q".parse().unwrap());
        press(&mut app, "?");
        let screen = screen(&app);
        assert!(screen.contains("│ •                     app.quit               Quit"), "{screen}");
        assert!(screen.contains("│ • ctrl+j  j  down     list.down              Move or scroll down"), "{screen}");
        assert!(screen.contains("│   gg  home            list.top               Go to the top"), "{screen}");
        assert!(screen.contains("│   o                   artifact.open          Open the artifact in the browser"), "{screen}");
        assert!(screen.contains("│   ⏎                   prompt.send            Send the prompt"), "{screen}");
    }

    fn opened(preset: Preset, width: u16, height: u16) -> crate::app::App {
        use crate::app::{Ask, Msg, Reply};
        use crate::thread::Page;
        let mut app = app(preset, width, height);
        press(&mut app, "<enter>");
        let page = silt_proto::view::HistoryPage {
            thread: "t1".to_owned(),
            total: 6,
            entries: crate::testing::history(),
            from: Some(0),
            version: Some(6),
            tasks: Vec::new(),
        };
        app.update(Msg::Answer(Ask::History { thread: "t1".to_owned(), page: Page::Tail }, Ok(Reply::History(Box::new(page)))));
        app
    }

    #[test]
    fn a_thread_shows_its_turns_over_the_prompt() {
        let app = opened(Preset::Vim, 100, 18);
        assert_eq!(
            screen(&app),
            " silt   silt  ›  If i wanted a tui for silt would that be possible?                   ● 1 needs you

   You · 14:59
   If i wanted a tui for silt would that be possible?

   Copilot · 14:59
   ▸ Read 2 files · Ran 1 command                                                                6s
   Yes, a TUI is feasible:

   • An API is there already: /api and /app/api.
   • The daemon streams its events.


 ╭────────────────────────────────────────────────────────────────────────────────────────────────╮
 │ › i to write a prompt                                                                          │
 ╰────────────────────────────────────────────────────────────────────────────────────────────────╯
  ○ Copilot · not running
 NORMAL   i  write   j/k  scroll   }/{  turns   za  fold   F  fork   esc  back   ?  keys
"
        );
    }

    #[test]
    fn writing_a_prompt_shows_how_to_send_it() {
        let mut app = opened(Preset::Vim, 100, 18);
        let status = Some(Box::new(crate::testing::status("working")));
        app.update(crate::app::Msg::Bus(silt_daemon::protocol::BusEvent::Agent { thread: "t1".to_owned(), status }));
        press(&mut app, "ifix the tests");
        let screen = screen(&app);
        assert!(screen.contains("│ › fix the tests"), "{screen}");
        assert!(screen.contains("  ● claude · working\n"), "{screen}");
        assert!(
            screen.ends_with(" INSERT   ⏎  send   alt+⏎  new line   ctrl+g  editor   ctrl+c  stop   esc  done   f1  keys\n"),
            "{screen}"
        );
    }

    #[test]
    fn scrolling_up_says_how_far_the_end_is() {
        let mut app = opened(Preset::Vim, 100, 14);
        press(&mut app, "kk");
        let screen = screen(&app);
        assert!(screen.contains("○ Copilot · not running") && screen.contains("↓ 2 more · G to follow"), "{screen}");
    }

    #[test]
    fn permission_ask_renders_over_the_thread_with_option_keys() {
        use silt_daemon::protocol::{BusEvent, PermissionAsked};
        let mut app = opened(Preset::Vim, 100, 18);
        let mut status = crate::testing::status("awaiting_permission");
        status.permissions.push(PermissionAsked {
            id: 9,
            title: "Run cargo test -p silt-tui".to_owned(),
            options: vec![
                ("allow_once".to_owned(), "Allow once".to_owned()),
                ("allow_always".to_owned(), "Allow always".to_owned()),
                ("deny".to_owned(), "Deny".to_owned()),
            ],
            plan: None,
            tool_call: None,
            unchecked: None,
        });
        app.update(crate::app::Msg::Bus(BusEvent::Agent { thread: "t1".to_owned(), status: Some(Box::new(status)) }));
        let screen = screen(&app);
        assert!(screen.contains("claude asks"), "{screen}");
        assert!(screen.contains("Run cargo test -p silt-tui"), "{screen}");
        assert!(screen.contains(" 1  Allow once    2  Allow always    3  Deny"), "{screen}");
        assert!(screen.contains("tab next waiting · esc answer later in Needs you"), "{screen}");
        assert!(screen.ends_with("  1  allow once   2  allow always   3  deny   tab  next waiting   esc  later\n"), "{screen}");
    }

    #[test]
    fn new_thread_and_fork_dialogs_render_cleanly() {
        use crate::app::{Ask, Msg, Reply};
        use silt_daemon::protocol::{AgentChoice, AgentChoices, CloneInfo, TurnInfo};
        use std::path::PathBuf;

        let mut app = app(Preset::Vim, 100, 24);
        press(&mut app, "<c-n>");
        assert!(screen(&app).contains("Loading projects and agents…"), "{}", screen(&app));
        app.update(Msg::Answer(
            Ask::Agents,
            Ok(Reply::Choices(Box::new(AgentChoices {
                agents: vec![AgentChoice {
                    id: "claude".to_owned(),
                    name: "Claude".to_owned(),
                    description: String::new(),
                    modes: None,
                    settings: Vec::new(),
                    takes_images: None,
                    takes_files: None,
                    commands: Vec::new(),
                    accounts: Default::default(),
                }],
                clones: vec![CloneInfo { path: PathBuf::from("/work/silt"), repo: "github.com/Urcra/silt".to_owned() }],
                cloud_agents: Vec::new(),
            }))),
        ));
        let new_screen = screen(&app);
        assert!(new_screen.contains(" New thread "), "{new_screen}");
        assert!(
            new_screen.contains("PROJECT") && new_screen.contains("AGENT") && new_screen.contains("FIRST PROMPT"),
            "{new_screen}"
        );
        assert!(new_screen.contains("silt") && new_screen.contains("Chats") && new_screen.contains("Claude"), "{new_screen}");
        press(&mut app, "<esc>");

        press(&mut app, "F");
        app.update(Msg::Answer(Ask::CloneOf("t1".to_owned()), Ok(Reply::Clone(PathBuf::from("/work/silt")))));
        app.update(Msg::Answer(
            Ask::Turns("t1".to_owned()),
            Ok(Reply::Turns(vec![TurnInfo { number: 1, prompt: "Initial prompt".to_owned(), entry: Some(0) }])),
        ));
        let fork_screen = screen(&app);
        assert!(fork_screen.contains(" Fork thread "), "{fork_screen}");
        assert!(
            fork_screen.contains("Latest") && fork_screen.contains("Turn 1") && fork_screen.contains("Initial prompt"),
            "{fork_screen}"
        );
    }

    #[test]
    fn command_palette_renders_matches_and_tab_completes() {
        let mut app = app(Preset::Vim, 100, 20);
        press(&mut app, ":fold");
        let before = screen(&app);
        assert!(before.contains(" Command "), "{before}");
        assert!(before.contains("▌ steps.fold"), "{before}");
        assert!(before.contains("steps.fold-all"), "{before}");
        assert!(before.contains("steps.unfold-all"), "{before}");
        assert!(before.contains("COMMAND  :fold"), "{before}");

        press(&mut app, "<tab><tab>");
        let after = screen(&app);
        assert!(after.contains("▌ steps.fold-all"), "{after}");
        assert!(after.contains("COMMAND  :steps.fold-all"), "{after}");
    }
}
