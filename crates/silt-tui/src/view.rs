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
    let crumbs = Line::from(vec![
        Span::styled(" silt", Style::new().fg(pal.accent_fg).add_modifier(Modifier::BOLD)),
        Span::styled("   ", Style::new()),
        Span::styled(app.scope_name(), Style::new().fg(pal.fg2)),
        Span::styled("  ›  ", Style::new().fg(pal.fg3)),
        Span::styled("Threads", Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)),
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
    let mut items = Vec::new();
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
            let keys = app.keymap.keys_for(Mode::Normal, *action);
            let changed = keys.iter().any(|keys| app.keymap.changed(Mode::Normal, keys));
            let keys: Vec<String> = keys.iter().map(ToString::to_string).collect();
            (keys.join("  "), changed, action)
        })
        .collect();
    let width = area.width.saturating_sub(4).min(76);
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
    let (key_w, name_w) = (20, 18);
    for ((keys, changed, action), y) in rows.iter().zip(inner.y + 1..inner.bottom()) {
        let room = usize::from(inner.width).saturating_sub(3 + key_w + name_w);
        if *changed {
            put(frame, inner.x + 1, y, "•", Style::new().fg(pal.accent));
        }
        put(frame, inner.x + 3, y, &trunc(keys, key_w - 1), Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD));
        put(frame, inner.x + 3 + 20, y, action.name(), Style::new().fg(pal.accent_fg));
        put(frame, inner.x + 3 + 38, y, &trunc(action.about(), room), Style::new().fg(pal.fg2));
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
        assert!(screen.contains("│ • ctrl+j  j  down     list.down         Move down"), "{screen}");
        assert!(screen.contains("│   gg  home            list.top          Go to the top"), "{screen}");
    }
}
