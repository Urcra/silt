//! Threads and a drawn screen, for the core's tests.

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use silt_proto::view::ThreadSummary;

use crate::app::{App, Ask, Clock, Colors, Effect, Msg, Options, Reply};
use crate::keymap::{Keymap, Preset};
use crate::view;

pub const DAY: i64 = 24 * 60 * 60 * 1000;
pub const NOW: i64 = 100 * DAY + 15 * 60 * 60 * 1000;

pub fn thread(id: &str, repo: &str, title: &str, agent: &str, state: Option<&str>, ago_ms: i64) -> ThreadSummary {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "repo": repo,
        "title": title,
        "agent": agent,
        "created_ms": NOW - ago_ms - DAY,
        "last_ms": NOW - ago_ms,
        "messages": 4,
        "edits": 1,
        "location": "here",
        "forked_from": null,
        "agent_state": state,
    }))
    .expect("a thread summary")
}

pub fn threads() -> Vec<ThreadSummary> {
    vec![
        thread(
            "t1",
            "github.com/Urcra/silt",
            "If i wanted a tui for silt would that be possible?",
            "copilot",
            Some("working"),
            0,
        ),
        thread(
            "t2",
            "github.com/Urcra/silt",
            "Let's plan and design a bit",
            "claude",
            Some("awaiting_permission"),
            2 * 60 * 60 * 1000,
        ),
        thread("t3", "github.com/ofweb/firmware-hal", "Bring up the I2C driver", "codex", Some("idle"), 3 * 60 * 60 * 1000),
        thread("t4", "silt:chats", "What are Silt orgs?", "claude", None, 3 * DAY),
        thread("t5", "github.com/Urcra/silt", "Can I change the diff viewer to unified?", "gemini", Some("stopped"), 6 * DAY),
    ]
}

pub fn app(preset: Preset, width: u16, height: u16) -> App {
    let (mut app, _) = App::new(Options {
        keymap: Keymap::new(preset),
        colors: Colors::Terminal,
        clock: Clock { now_ms: NOW, today_ms: NOW - 15 * 60 * 60 * 1000 },
        width,
        height,
        problems: Vec::new(),
    });
    app.update(Msg::Answer(Ask::Threads, Ok(Reply::Threads(threads()))));
    app
}

/// Presses each key written in `keys`, vim's way: `gg`, `<esc>`, `<enter>`.
pub fn press(app: &mut App, keys: &str) -> Vec<Effect> {
    let mut effects = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        let (code, len) = match rest.find('>').filter(|_| c == '<').map(|end| &rest[1..end]) {
            Some("esc") => (KeyCode::Esc, 5),
            Some("enter") => (KeyCode::Enter, 7),
            Some("tab") => (KeyCode::Tab, 5),
            Some("bs") => (KeyCode::Backspace, 4),
            _ => (KeyCode::Char(c), c.len_utf8()),
        };
        effects.extend(app.update(Msg::Key(KeyEvent::new(code, KeyModifiers::NONE))));
        rest = &rest[len..];
    }
    effects
}

/// The screen as text, a line a row, without trailing spaces.
pub fn screen(app: &App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(app.width, app.height)).expect("a test terminal");
    terminal.draw(|frame| view::draw(app, frame)).expect("drawn");
    let buffer = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        let mut row = String::new();
        let mut skip = 0;
        for x in 0..buffer.area.width {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let symbol = buffer[(x, y)].symbol();
            skip = unicode_width::UnicodeWidthStr::width(symbol).saturating_sub(1);
            row.push_str(symbol);
        }
        out.push_str(row.trim_end());
        out.push('\n');
    }
    out
}

pub fn status(state: &str) -> silt_daemon::protocol::AgentStatus {
    serde_json::from_value(serde_json::json!({
        "agent": "claude",
        "state": state,
        "streaming": "",
        "thinking": "",
        "permissions": [],
        "questions": [],
        "context": null,
        "error": null,
        "modes": null,
        "settings": [],
        "takes_images": false,
        "takes_files": false,
    }))
    .expect("an agent status")
}
