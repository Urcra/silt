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

/// What t1's agent did: read two files, ran a command, and answered.
pub fn history() -> Vec<silt_proto::view::HistoryEntry> {
    let entry = |index: usize, kind: &str, text: &str, extra: serde_json::Value| {
        let mut entry = serde_json::json!({
            "index": index,
            "thread": "t1",
            "origin": "own",
            "kind": kind,
            "text": text,
            "time_ms": NOW - 60_000 + i64::try_from(index).unwrap() * 2000,
        });
        entry.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(entry).expect("a history entry")
    };
    let call = |id: &str, kind: &str, name: &str, subject: &str| serde_json::json!({ "tool": { "id": id, "name": name, "kind": kind, "subject": subject, "detail": null } });
    vec![
        entry(0, "user", "If i wanted a tui for silt would that be possible?", serde_json::json!({})),
        entry(1, "tool_call", "", call("c1", "read", "Read", "web/src/router.tsx")),
        entry(2, "tool_call", "", call("c2", "read", "Read", "crates/silt-daemon/src/web.rs")),
        entry(3, "tool_call", "", call("c3", "execute", "Bash", "cargo test -p silt-proto")),
        entry(4, "tool_result", "ok", serde_json::json!({ "outcome": { "call": "c3", "failed": false, "exit_code": 0 } })),
        entry(
            5,
            "assistant",
            "Yes, a TUI is feasible:\n\n- **An API** is there already: `/api` and `/app/api`.\n- The daemon streams its events.",
            serde_json::json!({}),
        ),
    ]
}

pub fn app(preset: Preset, width: u16, height: u16) -> App {
    let (mut app, _) = App::new(Options {
        keymap: Keymap::new(preset),
        colors: Colors::Terminal,
        clock: Clock { now_ms: NOW, today_ms: NOW - 15 * 60 * 60 * 1000, offset_ms: 0 },
        width,
        height,
        problems: Vec::new(),
        ssh: false,
    });
    app.update(Msg::Answer(Ask::Threads, Ok(Reply::Threads(threads()))));
    app
}

/// Presses each key written in `keys`, vim's way: `gg`, `<esc>`, `<c-c>`.
pub fn press(app: &mut App, keys: &str) -> Vec<Effect> {
    let mut effects = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        let named = rest.find('>').filter(|_| c == '<').map(|end| &rest[1..end]);
        let (code, modifiers, len) = match named {
            Some("esc") => (KeyCode::Esc, KeyModifiers::NONE, 5),
            Some("enter") => (KeyCode::Enter, KeyModifiers::NONE, 7),
            Some("tab") => (KeyCode::Tab, KeyModifiers::NONE, 5),
            Some("s-tab") => (KeyCode::BackTab, KeyModifiers::SHIFT, 7),
            Some("down") => (KeyCode::Down, KeyModifiers::NONE, 6),
            Some("up") => (KeyCode::Up, KeyModifiers::NONE, 4),
            Some("bs") => (KeyCode::Backspace, KeyModifiers::NONE, 4),
            Some(ctrl) if ctrl.len() == 3 && ctrl.starts_with("c-") => {
                (KeyCode::Char(ctrl.chars().nth(2).unwrap()), KeyModifiers::CONTROL, 5)
            }
            _ => (KeyCode::Char(c), KeyModifiers::NONE, c.len_utf8()),
        };
        effects.extend(app.update(Msg::Key(KeyEvent::new(code, modifiers))));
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
