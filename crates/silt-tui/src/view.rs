//! Draws the app: what the state shows, with nothing kept between frames.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use silt_proto::AgentState;
use silt_proto::view::ThreadSummary;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{self, App, Focus, LineKind, Load, Row, Scope};
use crate::keymap::{Action, Keys, Mode};
use crate::thread::{self, ThreadView};

/// Below this width the projects list hides behind `tab`.
pub const SIDEBAR_FROM: u16 = 80;
const SIDEBAR: u16 = 28;

pub fn draw(app: &App, frame: &mut Frame) {
    let area = frame.area();
    let pal = &app.palette;
    frame.render_widget(Block::new().style(pal.page()), area);
    if area.height < 3 || area.width < 20 {
        return;
    }
    top_bar(app, frame, Rect { height: 1, ..area });
    if let Some(view) = &app.open {
        thread_view(app, view, frame);
        hints(app, frame, Rect { y: area.bottom() - 1, height: 1, ..area });
        if app.keys_open {
            keys(app, frame, area);
        }
        return;
    }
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
    hints(app, frame, Rect { y: area.bottom() - 1, height: 1, ..area });
    if app.keys_open {
        keys(app, frame, area);
    }
}

fn top_bar(app: &App, frame: &mut Frame, area: Rect) {
    let pal = &app.palette;
    let (place, here) = match &app.open {
        Some(view) => {
            let place = thread::project(view);
            let room = usize::from(area.width).saturating_sub(place.width() + 13);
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
    let shown = app.shown();
    let working = shown.iter().filter(|thread| working(thread)).count();
    let mut header = vec![
        Span::styled(app.scope_name(), Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" · {}", plural(shown.len(), "thread")), Style::new().fg(pal.fg3)),
    ];
    if working > 0 {
        header.push(Span::styled(format!(" · {working} working"), Style::new().fg(pal.fg3)));
    }
    frame.render_widget(Line::from(header), Rect { y, height: 1, ..area });
    let filter = match (&app.line, app.filter.is_empty()) {
        (Some(line), _) if line.kind == LineKind::Filter => None,
        (_, true) => app.keymap.hint(Action::Filter).map(|key| format!("{key} filter")),
        (_, false) => Some(format!("filter: {}", app.filter)),
    };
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
    // The agent and where it is give way to the title on narrow screens.
    let (agent_w, where_w) = if width >= 70 { (20, 9) } else { (0, 0) };
    let title_w = width.saturating_sub(2 + agent_w + where_w + 5);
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
        let place = thread.machine.as_deref().unwrap_or(&thread.location);
        put(frame, x + 20, area.y, &trunc(place, where_w - 1), Style::new().fg(pal.fg3));
    }
    right(frame, area.right(), area.y, &age, Style::new().fg(pal.fg3));
}

fn thread_view(app: &App, view: &ThreadView, frame: &mut Frame) {
    let pal = &app.palette;
    let Some(layout) = app.thread_layout() else { return };
    let area = layout.transcript;
    match &view.history {
        Load::Loading => say(frame, area, "Loading the thread…", Style::new().fg(pal.fg3)),
        Load::Failed(error) => say(frame, area, &format!("Couldn't load the thread: {error}"), Style::new().fg(pal.danger)),
        Load::Ready(_) => {
            let transcript =
                app.transcript().unwrap_or_else(|| crate::transcript::Transcript { lines: Vec::new(), turns: Vec::new() });
            let top = app.transcript_top(transcript.lines.len());
            let chosen =
                view.turn.filter(|_| !view.composing).and_then(|key| transcript.turns.iter().find(|turn| turn.key == key));
            for (at, y) in (top..transcript.lines.len()).zip(area.y..area.bottom()) {
                frame.render_widget(&transcript.lines[at], Rect { y, height: 1, ..area });
                if chosen.is_some_and(|turn| (turn.first..=turn.last).contains(&at)) {
                    put(frame, area.x.saturating_sub(1), y, "▌", Style::new().fg(pal.accent));
                }
            }
        }
    }
    composer(app, view, frame, &layout);
    meta(app, view, frame, layout.meta);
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
    if view.composing && app.line.is_none() && !app.keys_open {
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
    let (badge, badge_style) = match app.line.as_ref().map(|line| line.kind) {
        Some(LineKind::Command) => (" COMMAND ", Style::new().fg(pal.accent_fg).bg(pal.accent_tint).add_modifier(Modifier::BOLD)),
        Some(LineKind::Filter) => (" FILTER ", Style::new().fg(pal.accent_fg).bg(pal.accent_tint).add_modifier(Modifier::BOLD)),
        None => match app.mode() {
            Mode::Normal => (" NORMAL ", pal.mode(false)),
            Mode::Insert => (" INSERT ", pal.mode(true)),
        },
    };
    let mut spans = Vec::new();
    if app.keymap.preset.modal() || app.line.is_some() {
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
        for (key, label) in hint_items(app) {
            spans.push(Span::styled(format!(" {key} "), pal.key()));
            spans.push(Span::styled(format!(" {label}  "), Style::new().fg(pal.fg2)));
        }
    }
    frame.render_widget(Line::from(spans), area);
    if !app.pending().is_empty() {
        let pending = Keys(app.pending().to_vec()).to_string();
        right(frame, area.right() - 1, area.y, &pending, Style::new().fg(pal.fg2));
    }
}

fn hint_items(app: &App) -> Vec<(String, &'static str)> {
    let keymap = &app.keymap;
    let mode = app.mode();
    let mut items = Vec::new();
    if let Some(view) = &app.open {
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
            (working.then(|| one(Action::Stop)).flatten(), "stop"),
            (back, if insert && keymap.preset.modal() { "done" } else { "back" }),
            (one(Action::Keys), "keys"),
        ];
        return candidates.into_iter().filter_map(|(key, label)| Some((key?, label))).collect();
    }
    if let (Some(down), Some(up)) = (keymap.hint(Action::Down), keymap.hint(Action::Up)) {
        items.push((format!("{down}/{up}"), "move"));
    }
    for (action, label) in [
        (Action::Open, "open"),
        (Action::Filter, "filter"),
        (Action::Focus, "projects"),
        (Action::Command, "command"),
        (Action::Keys, "keys"),
        (Action::Quit, "quit"),
    ] {
        if let Some(key) = keymap.hint(action) {
            items.push((key, label));
        }
    }
    items
}

/// Every action and its keys, over the screen.
fn keys(app: &App, frame: &mut Frame, area: Rect) {
    let pal = &app.palette;
    let rows: Vec<(String, bool, &Action)> = Action::ALL
        .iter()
        .map(|action| {
            let mut changed = false;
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
            " silt   All threads  ›  Threads
                            │
  Needs you            ●  1 │  All threads · 5 threads · 1 working                        / filter
▌ All threads             5 │
                            │  TODAY                                                             3
  PROJECTS                3 │▌ ● If i wanted a tui for silt would that be possible?            now
  silt                    3 │  ● Let's plan and design a bit                                    2h
  firmware-hal            1 │  ○ Bring up the I2C driver                                        3h
  Chats                   1 │  EARLIER                                                           2
                            │  ○ What are Silt orgs?                                            3d
                            │  ○ Can I change the diff viewer to unified?                       6d
                            │
 NORMAL   j/k  move   ⏎  open   /  filter   tab  projects   :  command   ?  keys   q  quit
"
        );
    }

    #[test]
    fn a_narrow_terminal_shows_the_projects_in_place_of_the_threads() {
        let mut app = app(Preset::Plain, 60, 11);
        assert_eq!(
            screen(&app),
            " silt   All threads  ›  Threads

  All threads · 5 threads · 1 working        ctrl+f filter

  TODAY                                                  3
▌ ● If i wanted a tui for silt would that be possi…    now
  ● Let's plan and design a bit                         2h
  ○ Bring up the I2C driver                             3h
  EARLIER                                                2
  ○ What are Silt orgs?                                 3d
  down/up  move   ⏎  open   ctrl+f  filter   tab  projects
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
        let mut app = app(Preset::Vim, 100, 30);
        app.keymap.bind(crate::keymap::Mode::Normal, "ctrl+j".parse().unwrap(), crate::keymap::Action::Down);
        press(&mut app, "?");
        let screen = screen(&app);
        assert!(screen.contains("│ • ctrl+j  j  down     list.down              Move or scroll down"), "{screen}");
        assert!(screen.contains("│   gg  home            list.top               Go to the top"), "{screen}");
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
            " silt   silt  ›  If i wanted a tui for silt would that be possible?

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
 NORMAL   i  write   j/k  scroll   }/{  turns   za  fold   esc  back   ?  keys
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
}
