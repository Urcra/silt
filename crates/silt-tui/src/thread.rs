//! An open thread: its history, its agent as it runs, and the prompt being
//! written (ADR 0171).

use std::collections::HashSet;

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::Rect;
use silt_daemon::protocol::{AgentChoice, AgentStatus, BusEvent, BusSubscription, HistoryPage, PermissionAsked, TextKind};
use silt_proto::AgentState;
use silt_proto::view::{HistoryEntry, ThreadSummary};

use crate::app::{App, Ask, Effect, Load, Notice, Reply, artifact_path, project_name, title};
use crate::dialog::{Dialog, NewField};
use crate::draft::Draft;
use crate::keymap::{Action, Key};
use crate::transcript::{self, Folds, MOST, Shown, Transcript};

/// One artifact produced in a thread, at its latest version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactSummary {
    pub id: String,
    pub version: u32,
    pub title: String,
    pub kind: String,
    pub turn: usize,
}

/// How many entries a page of history holds, from the start of its turn.
pub const PAGE: usize = 120;
/// The most rows the prompt grows to before it scrolls.
const DRAFT_ROWS: usize = 6;

/// Which part of the history to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// The last entries.
    Tail,
    /// What came after the entries held, from where it changed since.
    After { offset: usize, known: Option<usize> },
    /// The entries before these.
    Before(usize),
}

/// The history held: entries `from` on, of `total`.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
    pub from: usize,
    pub total: usize,
    pub version: Option<usize>,
}

impl History {
    pub fn end(&self) -> usize {
        self.from + self.entries.len()
    }
}

/// Words the agent said that its status dropped before the history held
/// them; `after` is how many entries the history had when they began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub text: String,
    pub after: usize,
    /// The clock when the status dropped them.
    pub at_ms: i64,
}

/// How long words the status dropped are shown for a history that never
/// brings them, as one that words them otherwise.
const SAID_MS: i64 = 5000;

pub struct ThreadView {
    pub id: String,
    pub title: String,
    pub repo: String,
    /// The agent the thread names, until one runs and names itself.
    pub agent: String,
    pub history: Load<History>,
    pub status: Option<AgentStatus>,
    pub said: Option<Said>,
    pub folds: Folds,
    /// Lines scrolled up from the end; 0 follows it.
    pub scroll: usize,
    /// The chosen turn, by its first entry; none is the last.
    pub turn: Option<usize>,
    pub draft: Draft,
    /// Keys write the prompt.
    pub composing: bool,
    asking: bool,
    stale: bool,
    asking_earlier: bool,
    /// A prompt waiting for the agents' list to start one with it.
    starting: Option<String>,
    /// Permission asks dismissed with `esc` or just answered, until status drops them.
    dismissed_asks: HashSet<u64>,
    /// Which of the remaining permission asks is shown.
    ask_index: usize,
    /// Focus is on the Artifacts side panel rather than the conversation.
    pub artifacts_open: bool,
    /// Chosen artifact in the Artifacts side panel.
    pub artifact_cursor: usize,
}

impl ThreadView {
    /// Artifacts created in the loaded history, latest version per id.
    pub fn artifacts(&self) -> Vec<ArtifactSummary> {
        let Load::Ready(history) = &self.history else { return Vec::new() };
        let mut out: Vec<ArtifactSummary> = Vec::new();
        let mut turn = 0usize;
        for entry in &history.entries {
            if entry.kind == "user" {
                turn = entry.index;
            }
            let Some(artifact) = &entry.artifact else { continue };
            let title = if artifact.title.trim().is_empty() { artifact.id.clone() } else { artifact.title.clone() };
            let summary =
                ArtifactSummary { id: artifact.id.clone(), version: artifact.version, title, kind: artifact.kind.clone(), turn };
            if let Some(existing) = out.iter_mut().find(|item| item.id == summary.id) {
                if summary.version >= existing.version {
                    *existing = summary;
                }
            } else {
                out.push(summary);
            }
        }
        out
    }
    /// The agent's name for its turns.
    pub fn agent_name(&self) -> &str {
        self.status.as_ref().map_or(&self.agent, |status| &status.agent)
    }

    pub fn state(&self) -> Option<AgentState> {
        self.status.as_ref().map(|status| status.state)
    }

    pub fn active_permission(&self) -> Option<&PermissionAsked> {
        let permissions = &self.status.as_ref()?.permissions;
        let remaining: Vec<_> = permissions.iter().filter(|ask| !self.dismissed_asks.contains(&ask.id)).collect();
        if remaining.is_empty() {
            return None;
        }
        Some(remaining[self.ask_index % remaining.len()])
    }

    pub(crate) fn remaining_permissions(&self) -> usize {
        self.status
            .as_ref()
            .map_or(0, |status| status.permissions.iter().filter(|ask| !self.dismissed_asks.contains(&ask.id)).count())
    }

    pub(crate) fn has_permissions(&self) -> bool {
        self.status.as_ref().is_some_and(|status| !status.permissions.is_empty())
    }

    pub(crate) fn dismiss_permission(&mut self, id: u64) {
        self.dismissed_asks.insert(id);
    }

    pub(crate) fn restore_permissions(&mut self) {
        self.dismissed_asks.clear();
        self.ask_index = 0;
    }

    pub(crate) fn next_permission(&mut self) {
        self.ask_index = self.ask_index.wrapping_add(1);
    }

    /// An agent runs that takes prompts, now or once it's free.
    fn agent_runs(&self) -> bool {
        self.state().is_some_and(AgentState::running)
    }

    fn end(&self) -> usize {
        match &self.history {
            Load::Ready(history) => history.end(),
            _ => 0,
        }
    }

    /// What the agent says that the history doesn't hold yet.
    pub fn words(&self) -> Option<&str> {
        let end = self.end();
        let streaming = self
            .status
            .as_ref()
            .filter(|status| !status.streaming.is_empty() && status.said_after.is_none_or(|after| after >= end))
            .map(|status| status.streaming.as_str());
        let said = self.said.as_ref().filter(|said| said.after >= end);
        streaming.or(said.map(|said| said.text.as_str()))
    }

    /// Forgets dropped words the history never brought.
    pub(crate) fn forget_said(&mut self, now_ms: i64) {
        if self.said.as_ref().is_some_and(|said| now_ms - said.at_ms >= SAID_MS) {
            self.said = None;
        }
    }

    fn agent_changed(&mut self, now: Option<AgentStatus>, now_ms: i64) {
        let before = self.status.take();
        if let Some(before) = before.filter(|before| !before.streaming.is_empty())
            && now.as_ref().is_none_or(|now| now.streaming.is_empty())
        {
            let after = before.said_after.unwrap_or_else(|| self.end());
            self.said = Some(Said { text: before.streaming, after, at_ms: now_ms });
        }
        if now.as_ref().is_some_and(|now| !now.streaming.is_empty()) {
            self.said = None;
        }
        self.dismissed_asks.retain(|id| now.as_ref().is_some_and(|status| status.permissions.iter().any(|ask| ask.id == *id)));
        self.status = now;
    }

    fn agent_text(&mut self, kind: TextKind, text: &str, restart: bool, after: Option<usize>) {
        let end = self.end();
        let Some(status) = &mut self.status else { return };
        let words = match kind {
            TextKind::Message => &mut status.streaming,
            TextKind::Thought => &mut status.thinking,
            TextKind::Tool => return,
        };
        if words.is_empty() || restart {
            words.clear();
            if kind == TextKind::Message {
                status.said_after = after.or(Some(end));
                self.said = None;
            }
        }
        words.push_str(text);
    }

    fn page(&mut self, page: Page, read: HistoryPage) {
        let from = read.from.unwrap_or(0);
        match (&mut self.history, page) {
            (Load::Ready(history), Page::Before(before)) if before == history.from => {
                let mut entries = read.entries;
                entries.truncate(history.from.saturating_sub(from));
                entries.append(&mut history.entries);
                history.entries = entries;
                history.from = from;
                history.total = read.total;
            }
            (Load::Ready(history), Page::After { .. }) if from >= history.from => {
                history.entries.truncate(from - history.from);
                history.entries.extend(read.entries);
                history.total = read.total;
                history.version = read.version;
            }
            (_, Page::Before(_)) => {}
            _ => {
                self.history = Load::Ready(History { entries: read.entries, from, total: read.total, version: read.version });
            }
        }
        if self.said.as_ref().is_some_and(|said| said.after < self.end()) {
            self.said = None;
        }
    }
}

/// Where the thread's parts go on a screen `area` large.
pub struct ThreadLayout {
    pub transcript: Rect,
    pub composer: Rect,
    /// The line under the composer, saying how the agent stands.
    pub meta: Rect,
    /// The Artifacts side panel when artifacts exist and fit (or are focused).
    pub artifacts: Option<Rect>,
    /// The prompt's width inside the composer.
    pub text_width: usize,
}

pub fn layout(area: Rect, draft: &Draft, show_artifacts: bool) -> ThreadLayout {
    let side = if show_artifacts && area.width >= 60 { Some(28u16.min(area.width / 3)) } else { None };
    let available = match side {
        Some(side_w) => area.width.saturating_sub(side_w + 3),
        None => area.width.saturating_sub(2),
    };
    let width = available.min(u16::try_from(MOST).unwrap_or(u16::MAX));
    let total = match side {
        Some(side_w) => width + 1 + side_w,
        None => width,
    };
    let x = area.x + area.width.saturating_sub(total) / 2;
    let text_width = usize::from(width.saturating_sub(6));
    let rows = u16::try_from(draft.rows(text_width).0.len().clamp(1, DRAFT_ROWS)).unwrap_or(1);
    let bottom = area.bottom().saturating_sub(1);
    let meta = Rect { x, y: bottom.saturating_sub(1), width, height: 1 };
    let composer = Rect { x, y: meta.y.saturating_sub(rows + 2), width, height: rows + 2 };
    let top = area.y + 2;
    let transcript = Rect { x, y: top, width, height: composer.y.saturating_sub(top + 1) };
    let artifacts = side.map(|side_w| Rect { x: x + width + 1, y: top, width: side_w, height: bottom.saturating_sub(top) });
    ThreadLayout { transcript, composer, meta, artifacts, text_width }
}

impl App {
    /// Opens `summary`'s thread, listening for its changes.
    pub(crate) fn open_thread(&mut self, summary: &ThreadSummary) {
        let agent = summary.agent.as_deref().map_or_else(|| "Agent".to_owned(), capitalised);
        self.open_created_thread(summary.id.clone(), summary.repo.clone(), title(summary).to_owned(), agent);
    }

    /// Opens a thread by id, closing any already open.
    pub(crate) fn open_created_thread(&mut self, id: String, repo: String, title: String, agent: String) {
        self.close_thread();
        let draft = self.drafts.remove(&id).unwrap_or_default();
        let agent = if agent.is_empty() { "Agent".to_owned() } else { capitalised(&agent) };
        self.open = Some(ThreadView {
            title: if title.is_empty() { "Untitled".to_owned() } else { title },
            repo,
            agent,
            history: Load::Loading,
            status: None,
            said: None,
            folds: Folds::default(),
            scroll: 0,
            turn: None,
            composing: !self.keymap.preset.modal() || !draft.text.is_empty(),
            draft,
            asking: true,
            stale: false,
            asking_earlier: false,
            starting: None,
            dismissed_asks: HashSet::new(),
            ask_index: 0,
            artifacts_open: false,
            artifact_cursor: 0,
            id: id.clone(),
        });
        self.out.push(Effect::Listen(BusSubscription { subscribe: vec![format!("thread:{id}")], unsubscribe: Vec::new() }));
        self.out.push(Effect::Ask(Ask::History { thread: id.clone(), page: Page::Tail }));
        self.out.push(Effect::Ask(Ask::Live(id)));
    }

    fn close_thread(&mut self) {
        let Some(view) = self.open.take() else { return };
        if !view.draft.text.is_empty() {
            self.drafts.insert(view.id.clone(), view.draft);
        }
        self.out
            .push(Effect::Listen(BusSubscription { subscribe: Vec::new(), unsubscribe: vec![format!("thread:{}", view.id)] }));
    }

    /// The open thread's lines, as its view lays them out now.
    pub fn transcript(&self) -> Option<Transcript> {
        let view = self.open.as_ref()?;
        let entries = match &view.history {
            Load::Ready(history) => history.entries.as_slice(),
            _ => &[],
        };
        let width = usize::from(self.thread_layout()?.transcript.width);
        Some(transcript::lay_out(&Shown {
            entries,
            agent: view.agent_name(),
            status: view.status.as_ref(),
            said: view.words(),
            folds: &view.folds,
            width,
            clock: self.clock,
            palette: &self.palette,
        }))
    }

    pub fn thread_layout(&self) -> Option<ThreadLayout> {
        let view = self.open.as_ref()?;
        let has_artifacts = !view.artifacts().is_empty();
        let show_artifacts = has_artifacts && (self.width >= 96 || view.artifacts_open);
        Some(layout(Rect { x: 0, y: 0, width: self.width, height: self.height }, &view.draft, show_artifacts))
    }

    /// The first line the transcript shows, of its `lines`.
    pub fn transcript_top(&self, lines: usize) -> usize {
        let (Some(view), Some(layout)) = (&self.open, self.thread_layout()) else { return 0 };
        let most = lines.saturating_sub(usize::from(layout.transcript.height));
        most - view.scroll.min(most)
    }

    /// Runs `action` in the open thread; false when it isn't the thread's.
    pub(crate) fn thread_act(&mut self, action: Action) -> bool {
        let Some(view) = &mut self.open else { return false };
        let modal = self.keymap.preset.modal();
        if view.artifacts_open {
            let count = view.artifacts().len();
            match action {
                Action::Back | Action::Focus => {
                    view.artifacts_open = false;
                    if !modal {
                        view.composing = true;
                    }
                }
                Action::Prompt => {
                    view.artifacts_open = false;
                    view.composing = true;
                }
                Action::Down if count > 0 => view.artifact_cursor = (view.artifact_cursor + 1).min(count - 1),
                Action::Up => view.artifact_cursor = view.artifact_cursor.saturating_sub(1),
                Action::Top => view.artifact_cursor = 0,
                Action::Bottom if count > 0 => view.artifact_cursor = count - 1,
                Action::Open | Action::OpenArtifact => self.open_artifact(),
                Action::Quit | Action::Command | Action::Keys | Action::NewThread | Action::Fork | Action::Settings => {
                    return false;
                }
                _ => {}
            }
            return true;
        }
        match action {
            Action::Back if view.composing && modal => view.composing = false,
            Action::Back => self.close_thread(),
            Action::Prompt | Action::Open => view.composing = true,
            Action::OpenArtifact => self.open_artifact(),
            Action::Down => self.scroll_by(-1),
            Action::Up => self.scroll_by(1),
            Action::PageDown => self.scroll_by(-self.half_page()),
            Action::PageUp => self.scroll_by(self.half_page()),
            Action::Top => self.scroll_by(isize::MAX / 2),
            Action::Bottom => {
                view.scroll = 0;
                view.turn = None;
            }
            Action::NextTurn => self.move_turn(1),
            Action::PreviousTurn => self.move_turn(-1),
            Action::Fold => self.fold(),
            Action::FoldAll | Action::UnfoldAll => {
                view.folds = Folds { all: Some(action == Action::UnfoldAll), turns: Default::default() };
                self.keep_turn();
            }
            Action::Send => self.send(),
            Action::Newline => view.draft.insert("\n"),
            Action::Editor => self.out.push(Effect::Edit(view.draft.text.clone())),
            Action::Stop => {
                if matches!(view.state(), Some(AgentState::Working | AgentState::AwaitingPermission | AgentState::Starting)) {
                    self.out.push(Effect::Ask(Ask::Cancel(view.id.clone())));
                } else {
                    let quit = self.keymap.hint(Action::Quit).map(|key| format!("; {key} quits")).unwrap_or_default();
                    self.notice = Some(Notice { text: format!("The agent isn't working{quit}"), error: false });
                }
            }
            Action::Filter => {}
            Action::Focus => {
                let has_permissions = view.has_permissions();
                let count = view.artifacts().len();
                if has_permissions || count == 0 {
                    self.next_waiting_ask();
                } else {
                    view.artifacts_open = true;
                    view.composing = false;
                    view.artifact_cursor = view.artifact_cursor.min(count - 1);
                }
            }
            Action::Quit | Action::Command | Action::Keys | Action::NewThread | Action::Fork | Action::Settings => return false,
        }
        true
    }

    /// Opens the selected artifact (from the side panel, current turn, viewport, or latest).
    fn open_artifact(&mut self) {
        let Some(view) = &self.open else { return };
        let thread = view.id.clone();
        let artifacts = view.artifacts();
        if artifacts.is_empty() {
            self.notice = Some(Notice { text: "No artifacts in this thread".to_owned(), error: false });
            return;
        }
        let chosen = if view.artifacts_open {
            artifacts.get(view.artifact_cursor.min(artifacts.len() - 1)).cloned()
        } else {
            let from_transcript = self.transcript().zip(self.thread_layout()).and_then(|(transcript, layout)| {
                let top = self.transcript_top(transcript.lines.len());
                let bottom = top + usize::from(layout.transcript.height);
                let chosen = view
                    .turn
                    .and_then(|key| transcript.artifacts.iter().rev().find(|item| item.turn == key))
                    .or_else(|| transcript.artifacts.iter().rev().find(|item| item.line >= top && item.line < bottom));
                chosen.map(|item| ArtifactSummary {
                    id: item.id.clone(),
                    version: item.version,
                    title: item.title.clone(),
                    kind: item.kind.clone(),
                    turn: item.turn,
                })
            });
            from_transcript.or_else(|| artifacts.last().cloned())
        };
        if let Some(artifact) = chosen {
            let path = artifact_path(&thread, &artifact.id, artifact.version);
            self.open_web(artifact.title, path);
        }
    }

    /// A key that writes into the prompt.
    pub(crate) fn thread_type(&mut self, key: Key) {
        let Some(view) = &mut self.open else { return };
        edit_draft(&mut view.draft, key);
    }

    pub(crate) fn paste(&mut self, text: &str) {
        if let Some(line) = &mut self.line {
            let kind = line.kind;
            line.text.push_str(&text.replace(['\r', '\n'], " "));
            line.base = None;
            line.pick = 0;
            line.moved = false;
            if kind == crate::app::LineKind::Filter {
                let filter = line.text.clone();
                self.set_filter(filter);
            }
        } else if let Some(Dialog::NewThread(new)) = &mut self.dialog {
            if !new.starting && !new.loading {
                new.focus = NewField::Prompt;
                new.draft.insert(text);
            }
        } else if let Some(view) = &mut self.open {
            view.composing = true;
            view.draft.insert(text);
        }
    }

    pub(crate) fn edited(&mut self, edited: Result<String, String>) {
        match edited {
            Ok(text) => {
                let text = text.trim_end_matches('\n').to_owned();
                if let Some(Dialog::NewThread(new)) = &mut self.dialog {
                    new.draft = Draft::new(text);
                    new.focus = NewField::Prompt;
                } else if let Some(view) = &mut self.open {
                    view.draft = Draft::new(text);
                    view.composing = true;
                }
            }
            Err(error) => self.notice = Some(Notice { text: format!("The editor failed: {error}"), error: true }),
        }
    }

    fn half_page(&self) -> isize {
        let height = self.thread_layout().map_or(2, |layout| usize::from(layout.transcript.height));
        isize::try_from(height / 2).unwrap_or(1).max(1)
    }

    /// Scrolls `by` lines towards the start, asking for earlier history once
    /// it's in sight.
    fn scroll_by(&mut self, by: isize) {
        let (lines, height) = match (self.transcript(), self.thread_layout()) {
            (Some(transcript), Some(layout)) => (transcript.lines.len(), usize::from(layout.transcript.height)),
            _ => return,
        };
        let Some(view) = &mut self.open else { return };
        let most = lines.saturating_sub(height);
        view.scroll = view.scroll.min(most).saturating_add_signed(by).min(most);
        if view.scroll == 0 {
            view.turn = None;
        }
        if view.scroll == most
            && !view.asking_earlier
            && let Load::Ready(history) = &view.history
            && history.from > 0
        {
            view.asking_earlier = true;
            self.out.push(Effect::Ask(Ask::History { thread: view.id.clone(), page: Page::Before(history.from) }));
        }
    }

    fn move_turn(&mut self, by: isize) {
        let Some(transcript) = self.transcript() else { return };
        let top = self.transcript_top(transcript.lines.len());
        let Some(view) = &mut self.open else { return };
        let Some(last) = transcript.turns.len().checked_sub(1) else { return };
        let chosen = view.turn.and_then(|key| transcript.turns.iter().position(|turn| turn.key == key));
        // Following the end, the last turn's own start comes first when it's out of sight.
        let to = match chosen {
            None if by < 0 && transcript.turns[last].first < top => last,
            None => last.saturating_add_signed(by).min(last),
            Some(at) if at == last && by > 0 => {
                view.turn = None;
                view.scroll = 0;
                return;
            }
            Some(at) => at.saturating_add_signed(by).min(last),
        };
        if chosen.is_none() && to == last && by > 0 {
            return;
        }
        view.turn = Some(transcript.turns[to].key);
        self.keep_turn();
    }

    /// Scrolls the chosen turn to the top.
    fn keep_turn(&mut self) {
        let (Some(transcript), Some(layout)) = (self.transcript(), self.thread_layout()) else { return };
        let Some(view) = &mut self.open else { return };
        let Some(key) = view.turn else { return };
        let Some(turn) = transcript.turns.iter().find(|turn| turn.key == key) else { return };
        let most = transcript.lines.len().saturating_sub(usize::from(layout.transcript.height));
        view.scroll = most - turn.first.min(most);
    }

    fn fold(&mut self) {
        let Some(transcript) = self.transcript() else { return };
        let Some(view) = &mut self.open else { return };
        let Some(chosen) = view.turn.or(transcript.turns.last().map(|turn| turn.key)) else { return };
        let running = view.turn.is_none() && matches!(view.state(), Some(AgentState::Working | AgentState::AwaitingPermission));
        let open = view.folds.turns.get(&chosen).copied().or(view.folds.all).unwrap_or(running);
        view.folds.turns.insert(chosen, !open);
        self.keep_turn();
    }

    fn send(&mut self) {
        let Some(view) = &mut self.open else { return };
        if view.draft.is_empty() {
            return;
        }
        let text = view.draft.take();
        view.scroll = 0;
        view.turn = None;
        if view.agent_runs() {
            self.out.push(Effect::Ask(Ask::Prompt { thread: view.id.clone(), text }));
            return;
        }
        match &self.choices {
            Some(choices) => self.start(text, &choices.agents.clone()),
            None => {
                view.starting = Some(text);
                self.out.push(Effect::Ask(Ask::Agents));
            }
        }
    }

    /// Starts the thread's agent with `text` as its first prompt.
    fn start(&mut self, text: String, agents: &[AgentChoice]) {
        let Some(view) = &mut self.open else { return };
        match agent_for(view.status.as_ref(), &view.agent, agents) {
            Some(agent) => {
                let name = agents.iter().find(|choice| choice.id == agent).map_or(agent.as_str(), |choice| &choice.name);
                self.notice = Some(Notice { text: format!("Starting {name}…"), error: false });
                self.out.push(Effect::Ask(Ask::Start { thread: view.id.clone(), agent, text }));
            }
            None => {
                view.draft = Draft::new(text);
                self.notice = Some(Notice { text: "No agent can start on this machine".to_owned(), error: true });
            }
        }
    }

    /// An answer to one of the thread's asks.
    pub(crate) fn thread_answer(&mut self, ask: Ask, answer: Result<Reply, String>) {
        let Some(view) = &mut self.open else { return };
        if ask.thread().is_some_and(|thread| thread != view.id) {
            return;
        }
        match (ask, answer) {
            (Ask::History { page, .. }, Ok(Reply::History(read))) => {
                if matches!(page, Page::Before(_)) {
                    view.asking_earlier = false;
                } else {
                    view.asking = false;
                }
                view.page(page, *read);
                let has_artifacts = !view.artifacts().is_empty();
                let stale = std::mem::take(&mut view.stale);
                if has_artifacts {
                    self.ensure_web_base();
                }
                if stale {
                    self.ask_history();
                }
            }
            (Ask::History { page: Page::Before(_), .. }, Err(_)) => view.asking_earlier = false,
            (Ask::History { .. }, Err(error)) => {
                view.asking = false;
                if !matches!(view.history, Load::Ready(_)) {
                    view.history = Load::Failed(error);
                }
            }
            (Ask::Live(_), Ok(Reply::Live(live))) => view.agent_changed(live.agent, self.clock.now_ms),
            (Ask::Agents, Ok(Reply::Choices(choices))) => {
                if let Some(text) = view.starting.take() {
                    self.start(text, &choices.agents);
                }
            }
            (Ask::Agents, Err(error)) => {
                if let Some(text) = view.starting.take() {
                    view.draft = Draft::new(text);
                }
                self.notice = Some(Notice { text: format!("Couldn't list the agents: {error}"), error: true });
            }
            (Ask::Prompt { .. }, Ok(Reply::Said(said))) if said == "queued" => {
                self.notice = Some(Notice { text: "Queued: the agent takes it once this turn ends".to_owned(), error: false });
            }
            (Ask::Prompt { text, .. } | Ask::Start { text, .. }, Err(error)) => {
                if view.draft.text.is_empty() {
                    view.draft = Draft::new(text);
                }
                self.notice = Some(Notice { text: format!("Not sent: {error}"), error: true });
            }
            (Ask::Answer { id, .. }, Err(error)) => {
                view.dismissed_asks.remove(&id);
                self.notice = Some(Notice { text: format!("Couldn't answer: {error}"), error: true });
            }
            (Ask::Cancel(_), Err(error)) => {
                self.notice = Some(Notice { text: format!("Couldn't stop it: {error}"), error: true })
            }
            _ => {}
        }
    }

    /// An event on the open thread's topic, or one every listener hears.
    pub(crate) fn thread_heard(&mut self, event: &BusEvent) {
        let Some(view) = &mut self.open else { return };
        match event {
            BusEvent::Thread { thread, .. } if *thread == view.id => self.ask_history(),
            BusEvent::Lagged => {
                let id = view.id.clone();
                self.ask_history();
                self.out.push(Effect::Ask(Ask::Live(id)));
            }
            BusEvent::Agent { thread, status } if *thread == view.id => {
                view.agent_changed(status.as_deref().cloned(), self.clock.now_ms);
            }
            BusEvent::AgentText { thread, kind, text, restart, after, .. } if *thread == view.id => {
                view.agent_text(*kind, text, *restart, *after);
            }
            _ => {}
        }
    }

    /// Asks for what the history added, once at a time.
    fn ask_history(&mut self) {
        let Some(view) = &mut self.open else { return };
        if view.asking {
            view.stale = true;
            return;
        }
        view.asking = true;
        let page = match &view.history {
            Load::Ready(history) => Page::After { offset: history.end(), known: history.version },
            _ => Page::Tail,
        };
        self.out.push(Effect::Ask(Ask::History { thread: view.id.clone(), page }));
    }
}

/// The agent to start in a thread: the one that ran there, else the one it
/// names, else the first.
fn agent_for(status: Option<&AgentStatus>, named: &str, agents: &[AgentChoice]) -> Option<String> {
    let named = named.to_lowercase();
    let ran = status.map(|status| status.agent_id.as_str()).filter(|id| !id.is_empty());
    ran.and_then(|id| agents.iter().find(|choice| choice.id == id))
        .or_else(|| agents.iter().find(|choice| choice.id == named || choice.name.to_lowercase() == named))
        .or_else(|| agents.iter().find(|choice| choice.id.starts_with(&format!("{named}-"))))
        .or_else(|| agents.first())
        .map(|choice| choice.id.clone())
}

pub(crate) fn capitalised(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// The project a thread is in, for the top bar.
pub fn project(view: &ThreadView) -> &str {
    project_name(&view.repo)
}

/// Applies one editing or typing key to `draft`.
pub(crate) fn edit_draft(draft: &mut Draft, key: Key) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char(c) if key.modifiers.is_empty() => draft.insert(c.encode_utf8(&mut [0; 4])),
        KeyCode::Char('a') if ctrl => draft.home(),
        KeyCode::Char('e') if ctrl => draft.end(),
        KeyCode::Char('w') if ctrl => draft.delete_word(),
        KeyCode::Char('u') if ctrl => draft.delete_to_start(),
        KeyCode::Char('k') if ctrl => draft.delete_to_end(),
        KeyCode::Char('h') if ctrl => draft.backspace(),
        KeyCode::Backspace => draft.backspace(),
        KeyCode::Delete => draft.delete(),
        KeyCode::Left => draft.left(),
        KeyCode::Right => draft.right(),
        KeyCode::Home => draft.home(),
        KeyCode::End => draft.end(),
        KeyCode::Up => draft.vertical(false),
        KeyCode::Down => draft.vertical(true),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Msg;
    use crate::keymap::Preset;
    use crate::testing::{self, app, press};

    fn opened(preset: Preset) -> App {
        let mut app = app(preset, 100, 30);
        press(&mut app, "<enter>");
        let page = HistoryPage {
            thread: "t1".to_owned(),
            total: 6,
            entries: testing::history(),
            from: Some(0),
            version: Some(6),
            tasks: Vec::new(),
        };
        app.update(Msg::Answer(Ask::History { thread: "t1".to_owned(), page: Page::Tail }, Ok(Reply::History(Box::new(page)))));
        app
    }

    #[test]
    fn opening_a_thread_listens_to_it_and_reads_its_end() {
        let mut app = app(Preset::Vim, 100, 30);
        let effects = press(&mut app, "<enter>");
        assert_eq!(
            effects[0],
            Effect::Listen(BusSubscription { subscribe: vec!["thread:t1".to_owned()], unsubscribe: Vec::new() })
        );
        assert!(effects.contains(&Effect::Ask(Ask::History { thread: "t1".to_owned(), page: Page::Tail })));
        let effects = press(&mut app, "<esc>");
        assert_eq!(
            effects,
            [Effect::Listen(BusSubscription { subscribe: Vec::new(), unsubscribe: vec!["thread:t1".to_owned()] })]
        );
        assert!(app.open.is_none());
    }

    #[test]
    fn a_change_reads_what_came_after_what_is_held() {
        let mut app = opened(Preset::Vim);
        let effects = app.update(Msg::Bus(BusEvent::Thread { thread: "t1".to_owned(), deltas: 9 }));
        let after = Ask::History { thread: "t1".to_owned(), page: Page::After { offset: 6, known: Some(6) } };
        assert_eq!(effects, [Effect::Ask(after.clone())]);
        assert_eq!(app.update(Msg::Bus(BusEvent::Thread { thread: "t1".to_owned(), deltas: 10 })), []);
        let mut entries = testing::history();
        entries.truncate(1);
        entries[0].index = 5;
        entries[0].text = "rewritten".to_owned();
        let page = HistoryPage { thread: "t1".to_owned(), total: 6, entries, from: Some(5), version: Some(7), tasks: Vec::new() };
        let effects = app.update(Msg::Answer(after, Ok(Reply::History(Box::new(page)))));
        let Load::Ready(history) = &app.open.as_ref().unwrap().history else { panic!() };
        assert_eq!((history.entries.len(), history.entries[5].text.as_str()), (6, "rewritten"));
        assert_eq!(
            effects,
            [Effect::Ask(Ask::History { thread: "t1".to_owned(), page: Page::After { offset: 6, known: Some(7) } })]
        );
    }

    #[test]
    fn a_prompt_goes_to_the_running_agent_or_starts_one() {
        let mut app = opened(Preset::Vim);
        let effects = press(&mut app, "ifix it<enter>");
        assert_eq!(effects, [Effect::Ask(Ask::Agents)]);
        let agents: Vec<AgentChoice> = serde_json::from_value(serde_json::json!([
            { "id": "gemini-acp", "name": "Gemini", "description": "" },
            { "id": "copilot-acp", "name": "GitHub Copilot", "description": "" },
        ]))
        .unwrap();
        let choices = silt_daemon::protocol::AgentChoices { agents, clones: Vec::new(), cloud_agents: Vec::new() };
        let effects = app.update(Msg::Answer(Ask::Agents, Ok(Reply::Choices(Box::new(choices)))));
        let start = Ask::Start { thread: "t1".to_owned(), agent: "copilot-acp".to_owned(), text: "fix it".to_owned() };
        assert_eq!(effects, [Effect::Ask(start.clone())]);
        app.update(Msg::Answer(start, Err("no".to_owned())));
        assert_eq!(app.open.as_ref().unwrap().draft.text, "fix it");
        let status = Some(Box::new(testing::status("working")));
        app.update(Msg::Bus(BusEvent::Agent { thread: "t1".to_owned(), status }));
        let effects = press(&mut app, "<enter>");
        assert_eq!(effects, [Effect::Ask(Ask::Prompt { thread: "t1".to_owned(), text: "fix it".to_owned() })]);
    }

    #[test]
    fn streamed_words_stay_until_the_history_holds_them() {
        let mut app = opened(Preset::Vim);
        let mut status = testing::status("working");
        let event =
            |status: &AgentStatus| Msg::Bus(BusEvent::Agent { thread: "t1".to_owned(), status: Some(Box::new(status.clone())) });
        app.update(event(&status));
        let text = |text: &str| {
            Msg::Bus(BusEvent::AgentText {
                thread: "t1".to_owned(),
                kind: TextKind::Message,
                text: text.to_owned(),
                tool_use_id: None,
                restart: false,
                after: Some(6),
            })
        };
        app.update(text("Hello"));
        app.update(text(" there"));
        assert_eq!(app.open.as_ref().unwrap().words(), Some("Hello there"));
        status.state = AgentState::Idle;
        app.update(event(&status));
        assert_eq!(app.open.as_ref().unwrap().words(), Some("Hello there"));
        let mut entries = testing::history();
        entries.truncate(1);
        entries[0].index = 6;
        let page = HistoryPage { thread: "t1".to_owned(), total: 7, entries, from: Some(6), version: Some(7), tasks: Vec::new() };
        let after = Ask::History { thread: "t1".to_owned(), page: Page::After { offset: 6, known: Some(6) } };
        app.update(Msg::Answer(after, Ok(Reply::History(Box::new(page)))));
        assert_eq!(app.open.as_ref().unwrap().words(), None);
    }

    #[test]
    fn words_the_history_already_holds_are_not_shown_again() {
        let mut app = opened(Preset::Vim);
        let mut status = testing::status("working");
        let event =
            |status: &AgentStatus| Msg::Bus(BusEvent::Agent { thread: "t1".to_owned(), status: Some(Box::new(status.clone())) });
        app.update(event(&status));
        app.update(Msg::Bus(BusEvent::AgentText {
            thread: "t1".to_owned(),
            kind: TextKind::Message,
            text: "Hello".to_owned(),
            tool_use_id: None,
            restart: false,
            after: Some(6),
        }));
        let mut entries = testing::history();
        entries.truncate(1);
        entries[0].index = 6;
        let page = HistoryPage { thread: "t1".to_owned(), total: 7, entries, from: Some(6), version: Some(7), tasks: Vec::new() };
        let after = Ask::History { thread: "t1".to_owned(), page: Page::After { offset: 6, known: Some(6) } };
        app.update(Msg::Answer(after, Ok(Reply::History(Box::new(page)))));
        status.state = AgentState::Idle;
        app.update(event(&status));
        assert_eq!(app.open.as_ref().unwrap().words(), None);
    }

    #[test]
    fn turns_are_chosen_from_the_start_of_a_long_last_one() {
        let mut app = app(Preset::Vim, 100, 30);
        press(&mut app, "<enter>");
        let mut entries = testing::history();
        let mut prompt = entries[0].clone();
        prompt.index = 6;
        prompt.text = "And the tests?".to_owned();
        let mut answer = entries[5].clone();
        answer.index = 7;
        answer.text = (1..=40).map(|n| format!("- point {n}")).collect::<Vec<_>>().join("\n");
        entries.extend([prompt, answer]);
        let page = HistoryPage { thread: "t1".to_owned(), total: 8, entries, from: Some(0), version: Some(8), tasks: Vec::new() };
        app.update(Msg::Answer(Ask::History { thread: "t1".to_owned(), page: Page::Tail }, Ok(Reply::History(Box::new(page)))));
        let turn = |app: &App| app.open.as_ref().unwrap().turn;
        press(&mut app, "{");
        assert_eq!(turn(&app), Some(6));
        assert!(crate::testing::screen(&app).contains("\n▌  You · 14:59\n▌  And the tests?\n"));
        press(&mut app, "{");
        assert_eq!(turn(&app), Some(0));
        press(&mut app, "}}");
        assert_eq!((turn(&app), app.open.as_ref().unwrap().scroll), (None, 0));
    }

    #[test]
    fn plain_keys_write_the_prompt_at_once() {
        let mut app = opened(Preset::Plain);
        press(&mut app, "jk");
        assert_eq!(app.open.as_ref().unwrap().draft.text, "jk");
        press(&mut app, "<esc>");
        assert!(app.open.is_none());
        press(&mut app, "<enter>");
        assert_eq!(app.open.as_ref().unwrap().draft.text, "jk", "the draft is kept");
    }

    #[test]
    fn the_agent_is_the_one_the_thread_names() {
        let agents: Vec<AgentChoice> = serde_json::from_value(serde_json::json!([
            { "id": "antigravity-acp", "name": "Google Antigravity", "description": "" },
            { "id": "claude-acp", "name": "Claude Agent", "description": "" },
        ]))
        .unwrap();
        assert_eq!(agent_for(None, "Claude", &agents).as_deref(), Some("claude-acp"));
        assert_eq!(agent_for(None, "Codex", &agents).as_deref(), Some("antigravity-acp"));
    }

    #[test]
    fn artifacts_open_in_browser_with_o_side_panel_and_osc8_links() {
        let mut app = app(Preset::Vim, 120, 30);
        press(&mut app, "<enter>");
        let mut entries = testing::history();
        let artifact_entry = |index: usize, id: &str, version: u32, title: &str, kind: &str| {
            serde_json::from_value(serde_json::json!({
                "index": index,
                "thread": "t1",
                "origin": "own",
                "kind": "artifact",
                "text": "",
                "time_ms": testing::NOW,
                "artifact": { "id": id, "version": version, "title": title, "kind": kind, "media_type": "text/html", "blob": "b1", "size": 128 },
            }))
            .expect("artifact entry")
        };
        entries.push(artifact_entry(6, "a1", 1, "TUI mockups", "html"));
        entries.push(artifact_entry(7, "a1", 2, "TUI mockups", "html"));
        entries.push(artifact_entry(8, "a2", 1, "Latency chart", "svg"));
        let page = HistoryPage {
            thread: "t1".to_owned(),
            total: entries.len(),
            entries,
            from: Some(0),
            version: Some(9),
            tasks: Vec::new(),
        };
        let effects = app
            .update(Msg::Answer(Ask::History { thread: "t1".to_owned(), page: Page::Tail }, Ok(Reply::History(Box::new(page)))));
        assert!(effects.contains(&Effect::Ask(Ask::WebBase)));
        app.update(Msg::Answer(Ask::WebBase, Ok(Reply::WebUrl("http://127.0.0.1:41234/#token=tok".to_owned()))));

        // Wide screen renders the Artifacts side panel with deduplicated latest versions.
        let shown = crate::testing::screen(&app);
        assert!(shown.contains("ARTIFACTS"), "{shown}");
        assert!(shown.contains("TUI mockups"), "{shown}");
        assert!(shown.contains("html · v2"), "{shown}");
        assert!(shown.contains("Latency chart"), "{shown}");

        // draw_with_links emits OSC 8 hyperlinks for visible inline and side-panel artifacts.
        let backend = ratatui::backend::TestBackend::new(app.width, app.height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut links = Vec::new();
        terminal.draw(|frame| links = crate::view::draw_with_links(&app, frame)).unwrap();
        assert!(links.iter().any(|l| l.url == "http://127.0.0.1:41234/t/t1/artifacts/a1/v/2#token=tok"));
        assert!(links.iter().any(|l| l.url == "http://127.0.0.1:41234/t/t1/artifacts/a2/v/1#token=tok"));

        // `o` in conversation opens the latest visible artifact.
        let effects = press(&mut app, "o");
        let ask = Ask::OpenWeb { title: "Latency chart".to_owned(), path: "/t/t1/artifacts/a2/v/1".to_owned(), once: true };
        assert_eq!(effects, vec![Effect::Ask(ask.clone())]);
        let effects = app.update(Msg::Answer(ask, Ok(Reply::WebUrl("http://127.0.0.1:41234/#code=one".to_owned()))));
        assert_eq!(
            effects,
            vec![Effect::OpenBrowser {
                title: "Latency chart".to_owned(),
                url: "http://127.0.0.1:41234/t/t1/artifacts/a2/v/1#code=one".to_owned(),
            }]
        );

        // `tab` focuses the Artifacts panel; `enter` opens the first artifact (a1 v2).
        press(&mut app, "<tab>");
        assert!(app.open.as_ref().unwrap().artifacts_open);
        let effects = press(&mut app, "<enter>");
        assert_eq!(
            effects,
            vec![Effect::Ask(Ask::OpenWeb {
                title: "TUI mockups".to_owned(),
                path: "/t/t1/artifacts/a1/v/2".to_owned(),
                once: true,
            })]
        );
        // `esc` leaves the panel without leaving the thread.
        press(&mut app, "<esc>");
        assert!(app.open.is_some());
        assert!(!app.open.as_ref().unwrap().artifacts_open);
    }
}
