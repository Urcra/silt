//! The TUI's state and how messages change it: no I/O, so tests drive it
//! with keys and answers and read what it asks for (ADR 0171).

use std::collections::HashMap;
use std::path::PathBuf;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use silt_daemon::protocol::{AgentChoices, BusEvent, BusSubscription, HistoryPage, LiveState, Request, Resumed, StartOptions};
use silt_proto::AgentState;
use silt_proto::view::{AppearanceMode, ThemeCatalog, ThemeDetail, ThreadSummary, TurnInfo};

use crate::dialog::Dialog;
use crate::draft::Draft;
use crate::keymap::{Action, Key, Keymap, Mode, Pressed};
use crate::palette::Palette;
use crate::thread::{PAGE, Page, ThreadView};

/// The project chats belong to (ADR 0059).
pub(crate) const CHATS: &str = "silt:chats";

/// A question for the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Threads,
    Themes,
    Theme(String),
    History {
        thread: String,
        page: Page,
    },
    /// How the thread's agent stands.
    Live(String),
    /// The agents and clones this machine can start.
    Agents,
    Prompt {
        thread: String,
        text: String,
    },
    /// Starts an agent in the thread with `text` as its first prompt.
    Start {
        thread: String,
        agent: String,
        text: String,
    },
    /// Starts a new thread in `clone` (or Chats when `chat` is true).
    NewThread {
        clone: Option<PathBuf>,
        chat: bool,
        agent: String,
        text: String,
    },
    /// Answers an agent's permission ask.
    Answer {
        thread: String,
        id: u64,
        option: Option<String>,
    },
    /// Where `thread` lives on this machine, to fork it.
    CloneOf(String),
    /// The turns `thread` can be forked from.
    Turns(String),
    /// Forks `thread` in `cwd`, from `turn` or from now.
    Fork {
        thread: String,
        cwd: PathBuf,
        turn: Option<usize>,
    },
    /// Asks for the daemon's web UI address for OSC 8 artifact hyperlinks.
    WebBase,
    /// Asks for a web UI address to open `path` in the browser (or show over SSH).
    OpenWeb {
        title: String,
        path: String,
        once: bool,
    },
    Cancel(String),
}

impl Ask {
    pub fn request(&self) -> Request {
        match self {
            Self::Threads => Request::Threads,
            Self::Themes => Request::Themes,
            Self::Theme(id) => Request::ThemeDetail { id: id.clone() },
            Self::History { thread, page } => {
                let (offset, known, before) = match *page {
                    Page::Tail => (0, None, None),
                    Page::After { offset, known } => (offset, known, None),
                    Page::Before(before) => (0, None, Some(before)),
                };
                let tail = matches!(page, Page::Tail | Page::Before(_)).then_some(PAGE);
                let limit = if tail.is_some() { 0 } else { usize::MAX / 2 };
                Request::HistoryRead { thread: thread.clone(), offset, limit, known, cut: true, tail, before }
            }
            Self::Live(thread) => Request::Live { thread: thread.clone() },
            Self::Agents => Request::AcpAgents,
            Self::Prompt { thread, text } => {
                Request::AcpPrompt { thread: thread.clone(), text: text.clone(), plan: false, attachments: Vec::new() }
            }
            Self::Start { thread, agent, text } => Request::AcpStart {
                thread: Some(thread.clone()),
                clone: None,
                agent: agent.clone(),
                options: Box::new(StartOptions { prompt: Some(text.clone()), ..StartOptions::default() }),
            },
            Self::NewThread { clone, chat, agent, text } => Request::AcpStart {
                thread: None,
                clone: clone.clone(),
                agent: agent.clone(),
                options: Box::new(StartOptions { prompt: Some(text.clone()), chat: *chat, ..StartOptions::default() }),
            },
            Self::Answer { thread, id, option } => Request::AcpAnswer { thread: thread.clone(), id: *id, option: option.clone() },
            Self::CloneOf(thread) => Request::CloneOf { thread: thread.clone() },
            Self::Turns(thread) => Request::Turns { thread: thread.clone() },
            Self::Fork { thread, cwd, turn } => {
                Request::Fork { thread: thread.clone(), cwd: cwd.clone(), here: false, agent: None, private: false, turn: *turn }
            }
            Self::WebBase => Request::OpenWeb { cwd: None, once: false },
            Self::OpenWeb { once, .. } => Request::OpenWeb { cwd: None, once: *once },
            Self::Cancel(thread) => Request::AcpCancel { thread: thread.clone() },
        }
    }

    /// Reads the daemon's answer to it.
    pub fn reply(&self, data: serde_json::Value) -> Result<Reply, serde_json::Error> {
        Ok(match self {
            Self::Threads => Reply::Threads(serde_json::from_value(data)?),
            Self::Themes => Reply::Themes(Box::new(serde_json::from_value(data)?)),
            Self::Theme(_) => Reply::Theme(Box::new(serde_json::from_value(data)?)),
            Self::History { .. } => Reply::History(Box::new(serde_json::from_value(data)?)),
            Self::Live(_) => Reply::Live(Box::new(serde_json::from_value(data)?)),
            Self::Agents => Reply::Choices(Box::new(serde_json::from_value::<AgentChoices>(data)?)),
            Self::Prompt { .. } | Self::Start { .. } => Reply::Said(serde_json::from_value(data).unwrap_or_default()),
            Self::NewThread { .. } => Reply::Started(serde_json::from_value(data)?),
            Self::CloneOf(_) => Reply::Clone(serde_json::from_value(data)?),
            Self::Turns(_) => Reply::Turns(serde_json::from_value(data)?),
            Self::Fork { .. } => Reply::Forked(Box::new(serde_json::from_value(data)?)),
            Self::WebBase | Self::OpenWeb { .. } => Reply::WebUrl(serde_json::from_value(data)?),
            Self::Answer { .. } | Self::Cancel(_) => Reply::Done,
        })
    }

    /// The thread it's about, if one.
    pub fn thread(&self) -> Option<&str> {
        match self {
            Self::History { thread, .. }
            | Self::Live(thread)
            | Self::Prompt { thread, .. }
            | Self::Start { thread, .. }
            | Self::Answer { thread, .. }
            | Self::Cancel(thread) => Some(thread),
            Self::Threads
            | Self::Themes
            | Self::Theme(_)
            | Self::Agents
            | Self::NewThread { .. }
            | Self::CloneOf(_)
            | Self::Turns(_)
            | Self::Fork { .. }
            | Self::WebBase
            | Self::OpenWeb { .. } => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Reply {
    Threads(Vec<ThreadSummary>),
    Themes(Box<ThemeCatalog>),
    Theme(Box<ThemeDetail>),
    History(Box<HistoryPage>),
    Live(Box<LiveState>),
    Choices(Box<AgentChoices>),
    /// What became of a prompt: `sent` or `queued`; a start's thread.
    Said(String),
    /// The id of a newly started thread.
    Started(String),
    Clone(PathBuf),
    Turns(Vec<TurnInfo>),
    Forked(Box<Resumed>),
    /// The daemon's web UI address (`http://127.0.0.1:<port>/#...`).
    WebUrl(String),
    Done,
}

/// What happened, for [`App::update`].
#[derive(Debug, Clone)]
pub enum Msg {
    Key(KeyEvent),
    Resize {
        width: u16,
        height: u16,
    },
    /// The time, for ages and for what counts as today.
    Clock(Clock),
    Answer(Ask, Result<Reply, String>),
    Bus(BusEvent),
    /// The daemon's events stopped.
    Unheard(String),
    Paste(String),
    /// What the person wrote in `$EDITOR`.
    Edited(Result<String, String>),
    /// The local browser opener failed; fall back to showing the URL.
    BrowserFailed {
        title: String,
        url: String,
    },
}

/// What [`App::update`] asks the shell to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Ask(Ask),
    Listen(BusSubscription),
    /// Edits the text in `$EDITOR`, answering with [`Msg::Edited`].
    Edit(String),
    /// Opens `url` in the local browser; on failure answers with [`Msg::BrowserFailed`].
    OpenBrowser {
        title: String,
        url: String,
    },
    Quit,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Clock {
    pub now_ms: i64,
    /// When today began, here.
    pub today_ms: i64,
    /// How far ahead of UTC the time here is.
    pub offset_ms: i64,
}

/// Which colours to draw with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colors {
    /// The person's Silt theme, in truecolor; `dark` says which of the
    /// pick's two a system mode means.
    Theme {
        dark: bool,
    },
    Terminal,
}

pub struct Options {
    pub keymap: Keymap,
    pub colors: Colors,
    pub clock: Clock,
    pub width: u16,
    pub height: u16,
    /// Mistakes in `tui.toml`, for the banner.
    pub problems: Vec<String>,
    /// Whether the TUI runs over SSH (`SSH_CONNECTION` is set).
    pub ssh: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Load<T> {
    Loading,
    Failed(String),
    Ready(T),
}

/// Which threads the list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    NeedsYou,
    All,
    Project(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Projects,
    Threads,
}

/// The line at the bottom being written, after `/` or `:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
    /// Highlighted match in the command palette (`LineKind::Command`).
    pub pick: usize,
    /// Whether the user has moved or completed in the command palette.
    pub moved: bool,
    /// The text typed before `Tab` cycled through completions.
    pub base: Option<String>,
}

impl Line {
    pub(crate) fn new(kind: LineKind, text: String) -> Self {
        Self { kind, text, pick: 0, moved: false, base: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Filter,
    Command,
}

/// A word for the person in the hints line, until the next key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub error: bool,
}

/// An entry in the projects list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeEntry {
    pub scope: Scope,
    pub name: String,
    pub count: usize,
}

/// A row of the threads list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row<'a> {
    Section { label: &'static str, count: usize },
    Thread { thread: &'a ThreadSummary, index: usize },
}

pub struct App {
    pub palette: Palette,
    pub keymap: Keymap,
    pub colors: Colors,
    pub clock: Clock,
    pub width: u16,
    pub height: u16,
    pub threads: Load<Vec<ThreadSummary>>,
    pub scope: Scope,
    pub focus: Focus,
    /// The chosen entry among the projects.
    pub scope_cursor: usize,
    /// The chosen thread among those shown.
    pub cursor: usize,
    /// The first row shown, as the list scrolls.
    pub offset: usize,
    pub filter: String,
    pub line: Option<Line>,
    pub keys_open: bool,
    /// The first row the keys popup shows.
    pub keys_top: usize,
    pub notice: Option<Notice>,
    pub problems: Vec<String>,
    /// The thread open, over the list.
    pub open: Option<ThreadView>,
    /// A modal dialog over the screen: new thread or fork.
    pub dialog: Option<Dialog>,
    /// Prompts being written in threads not open.
    pub(crate) drafts: HashMap<String, Draft>,
    /// The agents and clones this machine can start, once asked.
    pub(crate) choices: Option<AgentChoices>,
    /// Whether the TUI runs over SSH (`SSH_CONNECTION` is set).
    pub ssh: bool,
    /// The daemon's web UI address (`http://127.0.0.1:<port>/#token=...`), for OSC 8 links.
    pub web_base: Option<String>,
    pub(crate) asking_web: bool,
    /// What the update asks the shell to do.
    pub(crate) out: Vec<Effect>,
    pending: Vec<Key>,
    asking_threads: bool,
    threads_stale: bool,
    quit: bool,
}

impl App {
    pub fn new(options: Options) -> (Self, Vec<Effect>) {
        let app = Self {
            palette: Palette::terminal(),
            keymap: options.keymap,
            colors: options.colors,
            clock: options.clock,
            width: options.width,
            height: options.height,
            threads: Load::Loading,
            scope: Scope::All,
            focus: Focus::Threads,
            scope_cursor: 1,
            cursor: 0,
            offset: 0,
            filter: String::new(),
            line: None,
            keys_open: false,
            keys_top: 0,
            notice: None,
            problems: options.problems,
            open: None,
            dialog: None,
            drafts: HashMap::new(),
            choices: None,
            ssh: options.ssh,
            web_base: None,
            asking_web: false,
            out: Vec::new(),
            pending: Vec::new(),
            asking_threads: true,
            threads_stale: false,
            quit: false,
        };
        let mut effects = vec![
            Effect::Listen(BusSubscription { subscribe: vec!["threads".to_owned()], unsubscribe: Vec::new() }),
            Effect::Ask(Ask::Threads),
        ];
        if matches!(app.colors, Colors::Theme { .. }) {
            effects.push(Effect::Ask(Ask::Themes));
        }
        (app, effects)
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Key(event) if event.kind != KeyEventKind::Release => self.key(event),
            Msg::Key(_) => {}
            Msg::Resize { width, height } => {
                self.width = width;
                self.height = height;
                self.scroll();
            }
            Msg::Clock(clock) => {
                self.clock = clock;
                if let Some(view) = &mut self.open {
                    view.forget_said(clock.now_ms);
                }
            }
            Msg::Answer(ask, answer) => self.answer(ask, answer),
            Msg::Bus(event) => self.heard(event),
            Msg::Unheard(why) => {
                self.notice = Some(Notice { text: format!("lost the daemon's events: {why}"), error: true });
            }
            Msg::Paste(text) => self.paste(&text),
            Msg::Edited(edited) => self.edited(edited),
            Msg::BrowserFailed { title, url } => {
                self.dialog = Some(Dialog::Link(crate::dialog::LinkDialog { title, port: web_port(&url), url, ssh: false }));
            }
        }
        if self.quit {
            self.out.push(Effect::Quit);
        }
        std::mem::take(&mut self.out)
    }

    pub fn mode(&self) -> Mode {
        match &self.open {
            Some(view) if view.composing => Mode::Insert,
            _ => Mode::Normal,
        }
    }

    fn answer(&mut self, ask: Ask, answer: Result<Reply, String>) {
        if let (Ask::Agents, Ok(Reply::Choices(choices))) = (&ask, &answer) {
            self.choices = Some((**choices).clone());
        }
        if self.dialog_answer(&ask, &answer) {
            return;
        }
        if ask.thread().is_some() || ask == Ask::Agents {
            self.thread_answer(ask, answer);
            return;
        }
        match answer {
            Ok(Reply::Threads(threads)) => {
                self.asking_threads = false;
                if let Some(view) = &mut self.open
                    && let Some(summary) = threads.iter().find(|summary| summary.id == view.id)
                {
                    view.title = title(summary).to_owned();
                    if view.repo.is_empty() {
                        view.repo = summary.repo.clone();
                    }
                    if (view.agent.is_empty() || view.agent == "Agent")
                        && let Some(agent) = summary.agent.as_deref()
                    {
                        view.agent = crate::thread::capitalised(agent);
                    }
                }
                let chosen = self.chosen().map(|thread| thread.id.clone());
                self.threads = Load::Ready(threads);
                self.keep_choice(chosen.as_deref());
                if std::mem::take(&mut self.threads_stale) {
                    self.ask_threads();
                }
            }
            Ok(Reply::Themes(catalog)) => {
                let Colors::Theme { dark } = self.colors else { return };
                let appearance = &catalog.appearance;
                let dark = match appearance.mode {
                    AppearanceMode::System => dark,
                    AppearanceMode::Light => false,
                    AppearanceMode::Dark => true,
                };
                let id = if dark { &appearance.dark } else { &appearance.light };
                self.out.push(Effect::Ask(Ask::Theme(id.clone())));
            }
            Ok(Reply::Theme(detail)) => self.palette = Palette::theme(&detail.colors),
            Ok(Reply::WebUrl(url)) if ask == Ask::WebBase => {
                self.asking_web = false;
                self.web_base = Some(url);
            }
            Ok(Reply::WebUrl(base)) => {
                if let Ask::OpenWeb { title, path, .. } = ask {
                    let url = web_url(&base, &path);
                    if self.ssh {
                        self.dialog =
                            Some(Dialog::Link(crate::dialog::LinkDialog { title, port: web_port(&url), url, ssh: true }));
                    } else {
                        self.notice = Some(Notice { text: format!("Opening {title} in the browser…"), error: false });
                        self.out.push(Effect::OpenBrowser { title, url });
                    }
                }
            }
            Ok(_) => {}
            Err(error) if ask == Ask::Threads => {
                self.asking_threads = false;
                if !matches!(self.threads, Load::Ready(_)) {
                    self.threads = Load::Failed(error);
                }
            }
            Err(_) if ask == Ask::WebBase => {
                self.asking_web = false;
            }
            Err(error) => {
                if let Ask::OpenWeb { title, .. } = ask {
                    self.notice = Some(Notice { text: format!("Couldn't open {title}: {error}"), error: true });
                }
            }
        }
    }

    fn heard(&mut self, event: BusEvent) {
        self.thread_heard(&event);
        match event {
            BusEvent::Threads | BusEvent::Lagged => self.ask_threads(),
            BusEvent::Appearance if matches!(self.colors, Colors::Theme { .. }) => self.out.push(Effect::Ask(Ask::Themes)),
            BusEvent::Agent { thread, status } => {
                if let Load::Ready(threads) = &mut self.threads
                    && let Some(summary) = threads.iter_mut().find(|summary| summary.id == thread)
                {
                    summary.agent_state = status.map(|status| status.state);
                }
            }
            _ => {}
        }
    }

    /// Asks for the threads again, once at a time: events that come while
    /// it's asked ask once more after.
    pub(crate) fn ask_threads(&mut self) {
        if self.asking_threads {
            self.threads_stale = true;
        } else {
            self.asking_threads = true;
            self.out.push(Effect::Ask(Ask::Threads));
        }
    }

    fn key(&mut self, event: KeyEvent) {
        self.notice = None;
        let key = Key::from_event(event);
        let mode = self.mode();
        // ctrl+c always gets out, but where a binding takes it, as a thread's stop.
        if key == Key::ctrl('c')
            && self.dialog.is_none()
            && (self.open.is_none() || self.keymap.get(mode, &crate::keymap::Keys(vec![key])).is_none())
        {
            self.quit = true;
            return;
        }
        if self.line.is_some() {
            self.line_key(event);
            return;
        }
        if self.dialog_key(event) {
            return;
        }
        if self.permission_key(event) {
            return;
        }
        self.pending.push(key);
        match self.keymap.press(mode, &self.pending) {
            Pressed::Pending => {}
            Pressed::Action(action) => {
                self.pending.clear();
                self.act(action);
            }
            Pressed::Unbound if mode == Mode::Insert => {
                if !self.keys_open {
                    for key in std::mem::take(&mut self.pending) {
                        self.thread_type(key);
                    }
                }
                self.pending.clear();
            }
            Pressed::Unbound => {
                let last = self.pending.len() > 1;
                self.pending.clear();
                // A key after an unfinished sequence starts afresh, as in vim.
                if last {
                    self.key(event);
                }
            }
        }
    }

    pub(crate) fn open_web(&mut self, title: String, path: String) {
        self.out.push(Effect::Ask(Ask::OpenWeb { title, path, once: !self.ssh }));
    }

    /// Asks for the daemon's web address once so artifact titles can be OSC 8 links.
    pub(crate) fn ensure_web_base(&mut self) {
        if self.web_base.is_none() && !self.asking_web {
            self.asking_web = true;
            self.out.push(Effect::Ask(Ask::WebBase));
        }
    }

    /// Runs `action`, as a key or `:` asked.
    pub fn act(&mut self, action: Action) {
        if self.keys_open {
            match action {
                Action::Keys | Action::Back | Action::Quit => self.keys_open = false,
                Action::Down => self.keys_top = (self.keys_top + 1).min(Action::ALL.len()),
                Action::Up => self.keys_top = self.keys_top.saturating_sub(1),
                Action::PageDown | Action::Bottom => self.keys_top = Action::ALL.len(),
                Action::PageUp | Action::Top => self.keys_top = 0,
                _ => {}
            }
            return;
        }
        if self.thread_act(action) {
            return;
        }
        match action {
            Action::Quit => self.quit = true,
            Action::Command => self.line = Some(Line::new(LineKind::Command, String::new())),
            Action::Settings => self.open_web("Settings".to_owned(), "/settings".to_owned()),
            Action::Keys => {
                self.keys_open = true;
                self.keys_top = 0;
            }
            Action::Filter => {
                self.focus = Focus::Threads;
                self.line = Some(Line::new(LineKind::Filter, self.filter.clone()));
            }
            Action::Back => {
                if !self.problems.is_empty() {
                    self.problems.clear();
                } else if !self.filter.is_empty() {
                    self.set_filter(String::new());
                } else if self.focus == Focus::Threads {
                    self.focus = Focus::Projects;
                }
            }
            Action::Focus => {
                self.focus = match self.focus {
                    Focus::Projects => Focus::Threads,
                    Focus::Threads => Focus::Projects,
                }
            }
            Action::Open => match self.focus {
                Focus::Projects => self.focus = Focus::Threads,
                Focus::Threads => {
                    if let Some(thread) = self.chosen().cloned() {
                        self.open_thread(&thread);
                    }
                }
            },
            Action::NewThread => self.open_new_thread(),
            Action::Fork => self.open_fork(),
            Action::Down => self.move_by(1),
            Action::Up => self.move_by(-1),
            Action::PageDown => self.move_by(self.page()),
            Action::PageUp => self.move_by(-self.page()),
            Action::Top => self.move_by(isize::MIN / 2),
            Action::Bottom => self.move_by(isize::MAX / 2),
            // A thread's own, with none open.
            _ => {}
        }
    }

    fn line_key(&mut self, event: KeyEvent) {
        let Some(kind) = self.line.as_ref().map(|line| line.kind) else { return };
        match event.code {
            KeyCode::Esc => {
                self.line = None;
                if kind == LineKind::Filter {
                    self.set_filter(String::new());
                }
            }
            KeyCode::Enter => {
                let line = self.line.take().expect("a line is being written");
                if line.kind == LineKind::Command {
                    self.run_command_line(line);
                }
            }
            KeyCode::Down if kind == LineKind::Command => self.move_palette(1),
            KeyCode::Up if kind == LineKind::Command => self.move_palette(-1),
            KeyCode::Char('n' | 'j') if kind == LineKind::Command && event.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_palette(1);
            }
            KeyCode::Char('p' | 'k') if kind == LineKind::Command && event.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_palette(-1);
            }
            KeyCode::Tab if kind == LineKind::Command => self.complete_command(1),
            KeyCode::BackTab if kind == LineKind::Command => self.complete_command(-1),
            KeyCode::Backspace => {
                let Some(line) = &mut self.line else { return };
                if line.text.pop().is_none() {
                    self.line = None;
                } else {
                    line.base = None;
                    line.pick = 0;
                    line.moved = false;
                    if kind == LineKind::Filter {
                        let text = line.text.clone();
                        self.set_filter(text);
                    }
                }
            }
            KeyCode::Char(c) if !event.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
                let Some(line) = &mut self.line else { return };
                line.text.push(c);
                line.base = None;
                line.pick = 0;
                line.moved = false;
                if kind == LineKind::Filter {
                    let text = line.text.clone();
                    self.set_filter(text);
                }
            }
            _ => {}
        }
    }

    fn move_palette(&mut self, by: isize) {
        let Some(matches) = self.palette() else { return };
        if matches.is_empty() {
            return;
        }
        let Some(line) = &mut self.line else { return };
        let len = matches.len();
        line.pick = if !line.moved && line.text.trim().is_empty() {
            if by >= 0 { 0 } else { len - 1 }
        } else if by >= 0 {
            (line.pick + 1) % len
        } else {
            (line.pick + len - 1) % len
        };
        line.moved = true;
    }

    fn complete_command(&mut self, by: isize) {
        let query = match &mut self.line {
            Some(line) if line.kind == LineKind::Command => line.base.get_or_insert_with(|| line.text.clone()).clone(),
            _ => return,
        };
        let matches = command_matches(&query);
        if matches.is_empty() {
            return;
        }
        let Some(line) = &mut self.line else { return };
        let len = matches.len();
        let current = line.pick.min(len - 1);
        if line.moved && line.text == matches[current].name() {
            line.pick = if by >= 0 { (current + 1) % len } else { (current + len - 1) % len };
        } else if by < 0 && !line.moved {
            line.pick = len - 1;
        } else {
            line.pick = current;
        }
        line.text = matches[line.pick].name().to_owned();
        line.moved = true;
    }

    fn run_command_line(&mut self, line: Line) {
        let trimmed = line.text.trim();
        if trimmed.is_empty() && !line.moved {
            return;
        }
        if !line.moved
            && let Some(action) = command_alias(trimmed).or_else(|| Action::from_name(trimmed))
        {
            self.act(action);
            return;
        }
        let query = line.base.as_deref().unwrap_or(trimmed);
        let matches = command_matches(query);
        if let Some(action) = matches.get(line.pick.min(matches.len().saturating_sub(1))).copied() {
            self.act(action);
            return;
        }
        self.command(trimmed);
    }

    /// Actions matching the command line, for the palette.
    pub fn palette(&self) -> Option<Vec<Action>> {
        let line = self.line.as_ref().filter(|line| line.kind == LineKind::Command)?;
        let query = line.base.as_deref().unwrap_or(&line.text);
        Some(command_matches(query))
    }

    /// Runs what was written after `:`: an action by name, or vim's `q`.
    fn command(&mut self, command: &str) {
        let action = match command {
            "" => return,
            name => command_alias(name).or_else(|| Action::from_name(name)),
        };
        match action {
            Some(action) => self.act(action),
            None => self.notice = Some(Notice { text: format!("no action {command}"), error: true }),
        }
    }

    pub(crate) fn set_filter(&mut self, filter: String) {
        let chosen = self.chosen().map(|thread| thread.id.clone());
        self.filter = filter;
        self.keep_choice(chosen.as_deref());
    }

    fn move_by(&mut self, by: isize) {
        match self.focus {
            Focus::Projects => {
                let last = self.scopes().len().saturating_sub(1);
                self.scope_cursor = self.scope_cursor.saturating_add_signed(by).min(last);
                if let Some(entry) = self.scopes().into_iter().nth(self.scope_cursor) {
                    self.scope = entry.scope;
                    self.cursor = 0;
                    self.offset = 0;
                }
            }
            Focus::Threads => {
                let last = self.shown().len().saturating_sub(1);
                self.cursor = self.cursor.saturating_add_signed(by).min(last);
                self.scroll();
            }
        }
    }

    fn page(&self) -> isize {
        isize::try_from(self.list_height() / 2).unwrap_or(1).max(1)
    }

    /// How many rows the threads list has on screen, as `view` lays it out.
    pub fn list_height(&self) -> usize {
        usize::from(self.height).saturating_sub(5 + if self.problems.is_empty() { 0 } else { 4 })
    }

    /// Scrolls so the chosen thread is on screen, moving as little as it can.
    fn scroll(&mut self) {
        let rows = self.rows();
        let Some(at) = rows.iter().position(|row| matches!(row, Row::Thread { index, .. } if *index == self.cursor)) else {
            self.offset = 0;
            return;
        };
        // Its section's heading stays in sight above the first thread.
        let at_heading = if at > 0 && matches!(rows[at - 1], Row::Section { .. }) { at - 1 } else { at };
        let height = self.list_height().max(1);
        if at_heading < self.offset {
            self.offset = at_heading;
        } else if at >= self.offset + height {
            self.offset = at + 1 - height;
        }
    }

    /// Chooses the thread `id` again after the list changed, or the nearest.
    fn keep_choice(&mut self, id: Option<&str>) {
        let shown = self.shown();
        self.cursor = id
            .and_then(|id| shown.iter().position(|thread| thread.id == id))
            .unwrap_or(self.cursor)
            .min(shown.len().saturating_sub(1));
        self.scroll();
    }

    pub fn chosen(&self) -> Option<&ThreadSummary> {
        self.shown().into_iter().nth(self.cursor)
    }

    pub(crate) fn all(&self) -> &[ThreadSummary] {
        match &self.threads {
            Load::Ready(threads) => threads,
            _ => &[],
        }
    }

    /// How many threads have an agent waiting on the person.
    pub fn needs_you_count(&self) -> usize {
        self.all().iter().filter(|thread| needs_you(thread)).count()
    }

    /// The threads the list shows, latest first.
    pub fn shown(&self) -> Vec<&ThreadSummary> {
        let filter = self.filter.to_lowercase();
        let mut shown: Vec<&ThreadSummary> = self
            .all()
            .iter()
            .filter(|thread| match &self.scope {
                Scope::NeedsYou => needs_you(thread),
                Scope::All => true,
                Scope::Project(repo) => thread.repo == *repo,
            })
            .filter(|thread| {
                filter.is_empty()
                    || title(thread).to_lowercase().contains(&filter)
                    || thread.agent.as_deref().is_some_and(|agent| agent.to_lowercase().contains(&filter))
            })
            .collect();
        shown.sort_by_key(|thread| std::cmp::Reverse(thread.last_ms.max(thread.created_ms)));
        shown
    }

    /// The list's rows: today's threads, then the rest, under headings.
    pub fn rows(&self) -> Vec<Row<'_>> {
        let shown = self.shown();
        let total = shown.len();
        let today = shown.iter().filter(|thread| thread.last_ms.max(thread.created_ms) >= self.clock.today_ms).count();
        let mut rows = Vec::with_capacity(shown.len() + 2);
        for (index, thread) in shown.into_iter().enumerate() {
            if index == 0 && today > 0 {
                rows.push(Row::Section { label: "Today", count: today });
            }
            if index == today {
                let label = if today > 0 { "Earlier" } else { "Threads" };
                rows.push(Row::Section { label, count: total - today });
            }
            rows.push(Row::Thread { thread, index });
        }
        rows
    }

    /// Needs you, every thread, then each project, the latest worked in first.
    pub fn scopes(&self) -> Vec<ScopeEntry> {
        let threads = self.all();
        let mut projects: Vec<(String, usize, i64)> = Vec::new();
        for thread in threads {
            let last = thread.last_ms.max(thread.created_ms);
            match projects.iter_mut().find(|(repo, ..)| *repo == thread.repo) {
                Some((_, count, latest)) => {
                    *count += 1;
                    *latest = (*latest).max(last);
                }
                None => projects.push((thread.repo.clone(), 1, last)),
            }
        }
        projects.sort_by(|(a, _, at), (b, _, bt)| bt.cmp(at).then_with(|| a.cmp(b)));
        let mut entries = vec![
            ScopeEntry {
                scope: Scope::NeedsYou,
                name: "Needs you".to_owned(),
                count: threads.iter().filter(|thread| needs_you(thread)).count(),
            },
            ScopeEntry { scope: Scope::All, name: "All threads".to_owned(), count: threads.len() },
        ];
        entries.extend(projects.into_iter().map(|(repo, count, _)| ScopeEntry {
            name: project_name(&repo).to_owned(),
            scope: Scope::Project(repo),
            count,
        }));
        entries
    }

    /// The name of what the list shows, for the top bar.
    pub fn scope_name(&self) -> String {
        match &self.scope {
            Scope::NeedsYou => "Needs you".to_owned(),
            Scope::All => "All threads".to_owned(),
            Scope::Project(repo) => project_name(repo).to_owned(),
        }
    }

    pub fn pending(&self) -> &[Key] {
        &self.pending
    }
}

/// Whether its agent waits for the person.
pub fn needs_you(thread: &ThreadSummary) -> bool {
    matches!(thread.agent_state, Some(AgentState::AwaitingPermission | AgentState::AwaitingInput))
}

fn command_alias(command: &str) -> Option<Action> {
    match command {
        "q" | "q!" | "qa" | "quit" => Some(Action::Quit),
        "keys" | "help" | "h" => Some(Action::Keys),
        "settings" => Some(Action::Settings),
        _ => None,
    }
}

/// Joins the daemon's web UI address (`http://127.0.0.1:<port>/#...`) with
/// a route `path` such as `/settings` or `/t/<id>/artifacts/<artifact>/v/1`.
pub fn web_url(base: &str, path: &str) -> String {
    let (prefix, fragment) = match base.split_once('#') {
        Some((before, after)) => (before, Some(after)),
        None => (base, None),
    };
    let origin = prefix.trim_end_matches('/');
    let route = if path.starts_with('/') { path.to_owned() } else { format!("/{path}") };
    match fragment {
        Some(frag) => format!("{origin}{route}#{frag}"),
        None => format!("{origin}{route}"),
    }
}

/// The port of a local daemon URL (`http://127.0.0.1:<port>/...`), if present.
pub fn web_port(url: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"))?;
    let host_port = rest.split(['/', '#', '?']).next()?;
    let (_, port) = host_port.rsplit_once(':')?;
    port.parse().ok()
}

/// The web UI route for an artifact on `thread`.
pub fn artifact_path(thread: &str, id: &str, version: u32) -> String {
    if version > 0 { format!("/t/{thread}/artifacts/{id}/v/{version}") } else { format!("/t/{thread}/artifacts/{id}") }
}

/// Actions matching `query`, ranked from exact/prefix down to description.
pub fn command_matches(query: &str) -> Vec<Action> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Action::ALL.to_vec();
    }
    let alias = command_alias(&q);
    let mut ranked: Vec<(u8, usize, Action)> = Action::ALL
        .iter()
        .enumerate()
        .filter_map(|(order, &action)| {
            let name = action.name();
            let rank = if name == q || alias == Some(action) {
                0
            } else if name.starts_with(&q) {
                1
            } else if name.split(['.', '-']).any(|part| part.starts_with(&q)) {
                2
            } else if name.contains(&q) {
                3
            } else if action.about().to_ascii_lowercase().contains(&q) {
                4
            } else {
                return None;
            };
            Some((rank, order, action))
        })
        .collect();
    ranked.sort_by_key(|&(rank, order, _)| (rank, order));
    ranked.into_iter().map(|(_, _, action)| action).collect()
}

pub fn title(thread: &ThreadSummary) -> &str {
    thread.title.as_deref().map(str::trim).filter(|title| !title.is_empty()).unwrap_or("Untitled")
}

/// A project's name, as the web UI gives it: the last part of its remote.
pub fn project_name(repo: &str) -> &str {
    if repo == CHATS {
        return "Chats";
    }
    if repo.is_empty() {
        return "no remote";
    }
    repo.rsplit('/').find(|part| !part.is_empty()).unwrap_or(repo)
}

/// How long ago, in a few characters: `now`, `5m`, `2h`, `3d`, `4mo`, `2y`.
pub fn age(now_ms: i64, then_ms: i64) -> String {
    let minutes = (now_ms - then_ms).max(0) / 60_000;
    let (hours, days) = (minutes / 60, minutes / (60 * 24));
    match () {
        () if minutes < 1 => "now".to_owned(),
        () if hours < 1 => format!("{minutes}m"),
        () if days < 1 => format!("{hours}h"),
        () if days < 60 => format!("{days}d"),
        () if days < 730 => format!("{}mo", days / 30),
        () => format!("{}y", days / 365),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Preset;
    use crate::testing::{self, NOW, app, press, thread};

    fn chosen(app: &App) -> &str {
        app.chosen().map_or("", |thread| thread.id.as_str())
    }

    #[test]
    fn keys_move_through_the_threads() {
        let mut app = app(Preset::Vim, 100, 20);
        press(&mut app, "jj");
        assert_eq!(chosen(&app), "t3");
        press(&mut app, "G");
        assert_eq!(chosen(&app), "t5");
        press(&mut app, "j");
        assert_eq!(chosen(&app), "t5");
        press(&mut app, "gg");
        assert_eq!(chosen(&app), "t1");
    }

    #[test]
    fn the_chosen_thread_stays_chosen_when_the_list_changes() {
        let mut app = app(Preset::Vim, 100, 20);
        press(&mut app, "jj");
        let mut threads = testing::threads();
        threads.insert(0, thread("t0", "github.com/Urcra/silt", "A newer one", "claude", None, 0));
        threads[0].last_ms = NOW + 1;
        app.update(Msg::Answer(Ask::Threads, Ok(Reply::Threads(threads))));
        assert_eq!(chosen(&app), "t3");
    }

    #[test]
    fn a_project_shows_only_its_threads() {
        let mut app = app(Preset::Vim, 100, 20);
        press(&mut app, "<tab>j");
        assert_eq!(app.scope, Scope::Project("github.com/Urcra/silt".to_owned()));
        assert_eq!(app.shown().iter().map(|thread| thread.id.as_str()).collect::<Vec<_>>(), ["t1", "t2", "t5"]);
        press(&mut app, "<tab>j");
        assert_eq!(chosen(&app), "t2");
    }

    #[test]
    fn needs_you_shows_the_threads_whose_agent_waits() {
        let mut app = app(Preset::Vim, 100, 20);
        press(&mut app, "<tab>k");
        assert_eq!(app.scope, Scope::NeedsYou);
        assert_eq!(app.shown().iter().map(|thread| thread.id.as_str()).collect::<Vec<_>>(), ["t2"]);
    }

    #[test]
    fn a_burst_of_events_asks_for_the_threads_once_more() {
        let mut app = app(Preset::Vim, 100, 20);
        assert_eq!(app.update(Msg::Bus(BusEvent::Threads)), vec![Effect::Ask(Ask::Threads)]);
        assert_eq!(app.update(Msg::Bus(BusEvent::Threads)), vec![]);
        assert_eq!(app.update(Msg::Bus(BusEvent::Threads)), vec![]);
        let answer = Msg::Answer(Ask::Threads, Ok(Reply::Threads(testing::threads())));
        assert_eq!(app.update(answer.clone()), vec![Effect::Ask(Ask::Threads)]);
        assert_eq!(app.update(answer), vec![]);
    }

    #[test]
    fn an_agents_state_changes_its_dot_at_once() {
        let mut app = app(Preset::Vim, 100, 20);
        let status = testing::status("awaiting_input");
        app.update(Msg::Bus(BusEvent::Agent { thread: "t3".to_owned(), status: Some(Box::new(status)) }));
        assert_eq!(app.scopes()[0].count, 2);
    }

    #[test]
    fn the_command_line_runs_an_action_by_name() {
        let mut app = app(Preset::Vim, 100, 20);
        press(&mut app, ":list.bottom<enter>");
        assert_eq!(chosen(&app), "t5");
        press(&mut app, ":list.nope<enter>");
        assert_eq!(app.notice, Some(Notice { text: "no action list.nope".to_owned(), error: true }));
        assert_eq!(press(&mut app, ":q<enter>"), vec![Effect::Quit]);
    }

    #[test]
    fn the_pick_of_theme_follows_its_mode() {
        let (mut app, effects) = App::new(Options {
            keymap: Keymap::new(Preset::Vim),
            colors: Colors::Theme { dark: true },
            clock: Clock::default(),
            width: 80,
            height: 24,
            problems: Vec::new(),
            ssh: false,
        });
        assert!(effects.contains(&Effect::Ask(Ask::Themes)));
        let mut catalog: ThemeCatalog =
            serde_json::from_value(serde_json::json!({ "themes": [], "problems": [], "appearance": {} })).expect("a catalog");
        assert_eq!(
            app.update(Msg::Answer(Ask::Themes, Ok(Reply::Themes(Box::new(catalog.clone()))))),
            vec![Effect::Ask(Ask::Theme("nous-dark".to_owned()))]
        );
        catalog.appearance.mode = AppearanceMode::Light;
        assert_eq!(
            app.update(Msg::Answer(Ask::Themes, Ok(Reply::Themes(Box::new(catalog))))),
            vec![Effect::Ask(Ask::Theme("nous-light".to_owned()))]
        );
    }

    #[test]
    fn ages_fit_a_few_columns() {
        let minute = 60_000;
        assert_eq!(age(NOW, NOW - 30_000), "now");
        assert_eq!(age(NOW, NOW - 5 * minute), "5m");
        assert_eq!(age(NOW, NOW - 3 * 60 * minute), "3h");
        assert_eq!(age(NOW, NOW - 90 * testing::DAY), "3mo");
    }

    #[test]
    fn the_command_line_completes_and_runs_from_the_palette() {
        let mut app = app(Preset::Vim, 100, 24);
        // Pressing enter on an empty command line does nothing (doesn't quit).
        press(&mut app, ":<enter>");
        assert!(!app.quit);
        assert!(app.line.is_none());

        // Typing a fragment ranks matching actions and Tab cycles through them.
        press(&mut app, ":fold");
        let matches = app.palette().unwrap();
        assert_eq!(matches[0], Action::Fold);
        assert!(matches.contains(&Action::FoldAll));
        assert!(matches.contains(&Action::UnfoldAll));

        press(&mut app, "<tab>");
        assert_eq!(app.line.as_ref().unwrap().text, "steps.fold");
        press(&mut app, "<tab>");
        assert_eq!(app.line.as_ref().unwrap().text, "steps.fold-all");
        press(&mut app, "<tab>");
        assert_eq!(app.line.as_ref().unwrap().text, "steps.unfold-all");
        press(&mut app, "<esc>");
        assert!(app.line.is_none());

        // Down/Up picks from the palette without Tab and Enter runs it.
        press(&mut app, ":keys");
        press(&mut app, "<enter>");
        assert!(app.keys_open);
        press(&mut app, "<esc>");
        assert!(!app.keys_open);

        // Selecting down from an empty palette picks and runs the chosen action.
        press(&mut app, ":<down><down><down><enter>");
        assert!(app.keys_open);
        press(&mut app, "<esc>");

        // An unknown command still reports an error notice.
        press(&mut app, ":nonexistent<enter>");
        assert!(app.notice.as_ref().is_some_and(|n| n.error && n.text == "no action nonexistent"));
    }

    #[test]
    fn settings_opens_in_browser_locally_and_shows_port_forward_over_ssh() {
        let mut app = app(Preset::Vim, 100, 24);
        let effects = press(&mut app, ":settings<enter>");
        let ask = Ask::OpenWeb { title: "Settings".to_owned(), path: "/settings".to_owned(), once: true };
        assert_eq!(effects, vec![Effect::Ask(ask.clone())]);
        let effects = app.update(Msg::Answer(ask, Ok(Reply::WebUrl("http://127.0.0.1:41234/#code=abc".to_owned()))));
        assert_eq!(
            effects,
            vec![Effect::OpenBrowser {
                title: "Settings".to_owned(),
                url: "http://127.0.0.1:41234/settings#code=abc".to_owned(),
            }]
        );

        // Browser failure falls back to showing the link dialog.
        app.update(Msg::BrowserFailed {
            title: "Settings".to_owned(),
            url: "http://127.0.0.1:41234/settings#code=abc".to_owned(),
        });
        assert!(matches!(app.dialog, Some(Dialog::Link(ref link)) if !link.ssh));
        press(&mut app, "<esc>");
        assert!(app.dialog.is_none());

        // Over SSH: requests reusable token, never launches a browser, shows port-forward command.
        app.ssh = true;
        let effects = press(&mut app, ":settings<enter>");
        let ask = Ask::OpenWeb { title: "Settings".to_owned(), path: "/settings".to_owned(), once: false };
        assert_eq!(effects, vec![Effect::Ask(ask.clone())]);
        let effects = app.update(Msg::Answer(ask, Ok(Reply::WebUrl("http://127.0.0.1:41234/#token=xyz".to_owned()))));
        assert!(effects.is_empty());
        let shown = testing::screen(&app);
        assert!(shown.contains("ssh -L 41234:127.0.0.1:41234 <host>"), "{shown}");
        assert!(shown.contains("http://127.0.0.1:41234/settings#token=xyz"), "{shown}");
        press(&mut app, "<esc>");
        assert!(app.dialog.is_none());
    }

    #[test]
    fn osc8_format_strips_control_characters() {
        assert_eq!(
            crate::view::format_osc8("http://127.0.0.1:41234/a\x1b]0;bad\x07", "Report"),
            "\x1b]8;;http://127.0.0.1:41234/a]0;bad\x1b\\Report\x1b]8;;\x1b\\"
        );
    }
}
