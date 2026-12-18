//! Dialogs over the screen: permission asks, starting a thread and forking
//! one (ADR 0171).

use std::path::PathBuf;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use silt_daemon::protocol::{AgentChoice, AgentChoices, PermissionAsked};
use silt_proto::view::TurnInfo;

use crate::app::{App, Ask, CHATS, Effect, Load, Notice, Reply, needs_you, project_name, title};
use crate::draft::Draft;
use crate::keymap::Key;
use crate::thread::edit_draft;

/// A modal dialog open over the list or a thread.
pub enum Dialog {
    NewThread(NewThread),
    Fork(ForkDialog),
    Link(LinkDialog),
}

/// A web UI link shown when over SSH or when the local browser failed to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkDialog {
    pub title: String,
    pub url: String,
    pub port: Option<u16>,
    /// True when over SSH; false when a local browser launch failed.
    pub ssh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectChoice {
    pub label: String,
    pub detail: String,
    pub repo: String,
    pub clone: Option<PathBuf>,
    pub chat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewField {
    Project,
    Agent,
    Prompt,
}

pub struct NewThread {
    pub projects: Vec<ProjectChoice>,
    pub agents: Vec<AgentChoice>,
    pub loading: bool,
    pub error: Option<String>,
    pub project: usize,
    pub agent: usize,
    pub focus: NewField,
    pub draft: Draft,
    pub starting: bool,
    preferred_repo: Option<String>,
    preferred_agent: Option<String>,
}

impl NewThread {
    fn new(choices: Option<&AgentChoices>, preferred_repo: Option<String>, preferred_agent: Option<String>) -> Self {
        let mut dialog = Self {
            projects: Vec::new(),
            agents: Vec::new(),
            loading: choices.is_none(),
            error: None,
            project: 0,
            agent: 0,
            focus: NewField::Project,
            draft: Draft::default(),
            starting: false,
            preferred_repo,
            preferred_agent,
        };
        if let Some(choices) = choices {
            dialog.populate(choices);
        }
        dialog
    }

    fn populate(&mut self, choices: &AgentChoices) {
        self.loading = false;
        self.error = None;
        let mut projects: Vec<ProjectChoice> = choices
            .clones
            .iter()
            .map(|clone| ProjectChoice {
                label: project_name(&clone.repo).to_owned(),
                detail: clone.path.display().to_string(),
                repo: clone.repo.clone(),
                clone: Some(clone.path.clone()),
                chat: false,
            })
            .collect();
        projects.sort_by_key(|a| a.label.to_lowercase());
        projects.push(ProjectChoice {
            label: "Chats".to_owned(),
            detail: "no repository".to_owned(),
            repo: CHATS.to_owned(),
            clone: None,
            chat: true,
        });
        self.project =
            self.preferred_repo.as_deref().and_then(|repo| projects.iter().position(|choice| choice.repo == repo)).unwrap_or(0);
        self.projects = projects;
        self.agents = choices.agents.clone();
        self.agent = self
            .preferred_agent
            .as_deref()
            .and_then(|agent| {
                self.agents
                    .iter()
                    .position(|choice| choice.id.eq_ignore_ascii_case(agent) || choice.name.eq_ignore_ascii_case(agent))
            })
            .unwrap_or(0);
    }

    pub fn chosen_project(&self) -> Option<&ProjectChoice> {
        self.projects.get(self.project)
    }

    pub fn chosen_agent(&self) -> Option<&AgentChoice> {
        self.agents.get(self.agent)
    }

    fn next_field(&mut self, back: bool) {
        self.focus = match (self.focus, back) {
            (NewField::Project, false) | (NewField::Prompt, true) => NewField::Agent,
            (NewField::Agent, false) | (NewField::Project, true) => NewField::Prompt,
            (NewField::Prompt, false) | (NewField::Agent, true) => NewField::Project,
        };
    }

    fn move_choice(&mut self, by: isize) {
        match self.focus {
            NewField::Project => {
                let last = self.projects.len().saturating_sub(1);
                self.project = self.project.saturating_add_signed(by).min(last);
            }
            NewField::Agent => {
                let last = self.agents.len().saturating_sub(1);
                self.agent = self.agent.saturating_add_signed(by).min(last);
            }
            NewField::Prompt => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkOption {
    /// 1-based turn number, or none for the thread as it stands now.
    pub turn: Option<usize>,
    pub label: String,
    pub prompt: String,
}

pub struct ForkDialog {
    pub thread: String,
    pub title: String,
    pub repo: String,
    pub agent: String,
    chosen_entry: Option<usize>,
    pub clone: Load<PathBuf>,
    pub turns: Load<Vec<TurnInfo>>,
    pub cursor: usize,
    pub forking: bool,
    pub error: Option<String>,
}

impl ForkDialog {
    fn new(thread: String, title: String, repo: String, agent: String, chosen_entry: Option<usize>) -> Self {
        Self {
            thread,
            title,
            repo,
            agent,
            chosen_entry,
            clone: Load::Loading,
            turns: Load::Loading,
            cursor: 0,
            forking: false,
            error: None,
        }
    }

    /// Latest first, then each turn newest first.
    pub fn options(&self) -> Vec<ForkOption> {
        let mut options = vec![ForkOption { turn: None, label: "Latest".to_owned(), prompt: "from now".to_owned() }];
        if let Load::Ready(turns) = &self.turns {
            for turn in turns.iter().rev() {
                options.push(ForkOption {
                    turn: Some(turn.number),
                    label: format!("Turn {}", turn.number),
                    prompt: first_line(&turn.prompt),
                });
            }
        }
        options
    }

    fn set_turns(&mut self, turns: Vec<TurnInfo>) {
        let chosen = self
            .chosen_entry
            .and_then(|entry| turns.iter().rev().position(|turn| turn.entry == Some(entry)).map(|index| index + 1));
        self.turns = Load::Ready(turns);
        self.cursor = chosen.unwrap_or(0);
    }

    pub fn ready(&self) -> bool {
        matches!(self.clone, Load::Ready(_)) && matches!(self.turns, Load::Ready(_)) && !self.forking
    }
}

impl App {
    /// The permission ask drawn over the thread, when none of the other popups
    /// cover it.
    pub fn active_permission(&self) -> Option<(&str, &PermissionAsked)> {
        if self.dialog.is_some() || self.keys_open || self.line.is_some() {
            return None;
        }
        let view = self.open.as_ref()?;
        Some((view.agent_name(), view.active_permission()?))
    }

    /// Whether another permission ask waits on this thread or another one.
    pub fn other_ask_waiting(&self) -> bool {
        let Some(view) = &self.open else { return false };
        if view.remaining_permissions() > 1 {
            return true;
        }
        self.all().iter().any(|thread| thread.id != view.id && needs_you(thread))
    }

    pub(crate) fn open_new_thread(&mut self) {
        let (preferred_repo, preferred_agent) = match &self.open {
            Some(view) => (Some(view.repo.clone()), Some(view.agent_name().to_owned())),
            None => match &self.scope {
                crate::app::Scope::Project(repo) => (Some(repo.clone()), None),
                _ => (None, None),
            },
        };
        let dialog = NewThread::new(self.choices.as_ref(), preferred_repo, preferred_agent);
        if dialog.loading {
            self.out.push(Effect::Ask(Ask::Agents));
        }
        self.dialog = Some(Dialog::NewThread(dialog));
    }

    pub(crate) fn open_fork(&mut self) {
        let target = match &self.open {
            Some(view) => Some((view.id.clone(), view.title.clone(), view.repo.clone(), view.agent.clone(), view.turn)),
            None if self.focus == crate::app::Focus::Threads => self.chosen().map(|thread| {
                let agent = thread.agent.clone().unwrap_or_default();
                (thread.id.clone(), title(thread).to_owned(), thread.repo.clone(), agent, None)
            }),
            None => None,
        };
        let Some((id, thread_title, repo, agent, chosen_entry)) = target else { return };
        self.dialog = Some(Dialog::Fork(ForkDialog::new(id.clone(), thread_title, repo, agent, chosen_entry)));
        self.out.push(Effect::Ask(Ask::CloneOf(id.clone())));
        self.out.push(Effect::Ask(Ask::Turns(id)));
    }

    /// Moves to the next permission ask waiting: another on this thread, a
    /// dismissed one here, or another thread in Needs you.
    pub(crate) fn next_waiting_ask(&mut self) {
        let Some(view) = &mut self.open else { return };
        if view.remaining_permissions() > 1 {
            view.next_permission();
            return;
        }
        if view.active_permission().is_none() && view.has_permissions() {
            view.restore_permissions();
            return;
        }
        let current = view.id.clone();
        let waiting: Vec<_> = self.all().iter().filter(|thread| needs_you(thread)).cloned().collect();
        if let Some(next) = next_after(&waiting, &current) {
            self.open_thread(&next);
        } else {
            self.notice = Some(Notice { text: "No other ask is waiting".to_owned(), error: false });
        }
    }

    /// Handles a key when a permission dialog is open; false when none is.
    pub(crate) fn permission_key(&mut self, event: KeyEvent) -> bool {
        let Some((id, options)) = self.active_permission().map(|(_, ask)| (ask.id, ask.options.clone())) else {
            return false;
        };
        let key = Key::from_event(event);
        if key == Key::ctrl('c') {
            self.act(crate::keymap::Action::Stop);
            return true;
        }
        match key.code {
            KeyCode::Esc if key.modifiers.is_empty() => {
                if let Some(view) = &mut self.open {
                    view.dismiss_permission(id);
                }
                self.notice = Some(Notice { text: "Left in Needs you · tab to bring it back".to_owned(), error: false });
            }
            KeyCode::Tab | KeyCode::BackTab if key.modifiers.is_empty() => self.next_waiting_ask(),
            KeyCode::Char(c @ '1'..='9') if key.modifiers.is_empty() => {
                let index = usize::from(c as u8 - b'1');
                if let Some((option_id, label)) = options.get(index)
                    && let Some(view) = &mut self.open
                {
                    let thread = view.id.clone();
                    view.dismiss_permission(id);
                    self.notice = Some(Notice { text: format!("Answered: {label}"), error: false });
                    self.out.push(Effect::Ask(Ask::Answer { thread, id, option: Some(option_id.clone()) }));
                }
            }
            _ => {}
        }
        true
    }

    /// Handles a key when a modal dialog (`NewThread` or `Fork`) is open.
    pub(crate) fn dialog_key(&mut self, event: KeyEvent) -> bool {
        let Some(dialog) = &mut self.dialog else { return false };
        let key = Key::from_event(event);
        match dialog {
            Dialog::NewThread(new) => {
                if key == Key::plain(KeyCode::Esc) {
                    self.dialog = None;
                    return true;
                }
                if new.starting || new.loading {
                    return true;
                }
                if key == Key::plain(KeyCode::Tab) {
                    new.next_field(false);
                    return true;
                }
                if key == Key::plain(KeyCode::BackTab) {
                    new.next_field(true);
                    return true;
                }
                match new.focus {
                    NewField::Project | NewField::Agent => match key.code {
                        KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => new.move_choice(1),
                        KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => new.move_choice(-1),
                        KeyCode::Home | KeyCode::Char('g') if key.modifiers.is_empty() => match new.focus {
                            NewField::Project => new.project = 0,
                            NewField::Agent => new.agent = 0,
                            NewField::Prompt => {}
                        },
                        KeyCode::End | KeyCode::Char('G') if key.modifiers.is_empty() => match new.focus {
                            NewField::Project => new.project = new.projects.len().saturating_sub(1),
                            NewField::Agent => new.agent = new.agents.len().saturating_sub(1),
                            NewField::Prompt => {}
                        },
                        KeyCode::Enter if key.modifiers.is_empty() => new.next_field(false),
                        _ => {}
                    },
                    NewField::Prompt => {
                        let newline = key == Key { code: KeyCode::Enter, modifiers: KeyModifiers::ALT }
                            || key == Key { code: KeyCode::Enter, modifiers: KeyModifiers::SHIFT }
                            || key == Key::ctrl('j');
                        if newline {
                            new.draft.insert("\n");
                        } else if key == Key::ctrl('g') {
                            self.out.push(Effect::Edit(new.draft.text.clone()));
                        } else if key == Key::plain(KeyCode::Enter) {
                            let Some(project) = new.chosen_project().cloned() else { return true };
                            let Some(agent) = new.chosen_agent().cloned() else {
                                new.error = Some("No agent can start on this machine".to_owned());
                                return true;
                            };
                            if new.draft.is_empty() {
                                new.error = Some("Write a first prompt to start".to_owned());
                                return true;
                            }
                            new.error = None;
                            new.starting = true;
                            let text = new.draft.text.clone();
                            self.out.push(Effect::Ask(Ask::NewThread {
                                clone: project.clone,
                                chat: project.chat,
                                agent: agent.id,
                                text,
                            }));
                        } else {
                            edit_draft(&mut new.draft, key);
                        }
                    }
                }
            }
            Dialog::Fork(fork) => {
                if key == Key::plain(KeyCode::Esc) {
                    self.dialog = None;
                    return true;
                }
                if fork.forking {
                    return true;
                }
                let last = fork.options().len().saturating_sub(1);
                match key.code {
                    KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => {
                        fork.cursor = (fork.cursor + 1).min(last);
                    }
                    KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => {
                        fork.cursor = fork.cursor.saturating_sub(1);
                    }
                    KeyCode::Home | KeyCode::Char('g') if key.modifiers.is_empty() => fork.cursor = 0,
                    KeyCode::End | KeyCode::Char('G') if key.modifiers.is_empty() => fork.cursor = last,
                    KeyCode::Enter if key.modifiers.is_empty() => {
                        if !fork.ready() {
                            return true;
                        }
                        let Load::Ready(cwd) = &fork.clone else { return true };
                        let turn = fork.options().get(fork.cursor).and_then(|option| option.turn);
                        fork.error = None;
                        fork.forking = true;
                        self.out.push(Effect::Ask(Ask::Fork { thread: fork.thread.clone(), cwd: cwd.clone(), turn }));
                    }
                    _ => {}
                }
            }
            Dialog::Link(_) => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) && key.modifiers.is_empty() {
                    self.dialog = None;
                }
            }
        }
        true
    }

    /// Handles an answer belonging to `NewThread` or `ForkDialog`.
    pub(crate) fn dialog_answer(&mut self, ask: &Ask, answer: &Result<Reply, String>) -> bool {
        match (ask, answer) {
            (Ask::Agents, Ok(Reply::Choices(choices))) => {
                if let Some(Dialog::NewThread(new)) = &mut self.dialog {
                    new.populate(choices);
                }
                false
            }
            (Ask::Agents, Err(error)) => {
                if let Some(Dialog::NewThread(new)) = &mut self.dialog {
                    new.loading = false;
                    new.error = Some(format!("Couldn't load projects and agents: {error}"));
                }
                false
            }
            (Ask::NewThread { agent, text, .. }, Ok(Reply::Started(thread_id))) => {
                let (repo, agent_name) = match self.dialog.take() {
                    Some(Dialog::NewThread(new)) => {
                        let repo = new.chosen_project().map_or_else(|| CHATS.to_owned(), |choice| choice.repo.clone());
                        let name = new.chosen_agent().map_or_else(|| agent.clone(), |choice| choice.name.clone());
                        (repo, name)
                    }
                    other => {
                        self.dialog = other;
                        (CHATS.to_owned(), agent.clone())
                    }
                };
                self.open_created_thread(thread_id.clone(), repo, first_line(text), agent_name);
                self.ask_threads();
                true
            }
            (Ask::NewThread { .. }, Err(error)) => {
                if let Some(Dialog::NewThread(new)) = &mut self.dialog {
                    new.starting = false;
                    new.error = Some(error.clone());
                } else {
                    self.notice = Some(Notice { text: format!("Couldn't start thread: {error}"), error: true });
                }
                true
            }
            (Ask::CloneOf(thread), Ok(Reply::Clone(path))) => {
                if let Some(Dialog::Fork(fork)) = &mut self.dialog
                    && fork.thread == *thread
                {
                    fork.clone = Load::Ready(path.clone());
                }
                true
            }
            (Ask::CloneOf(thread), Err(error)) => {
                if let Some(Dialog::Fork(fork)) = &mut self.dialog
                    && fork.thread == *thread
                {
                    fork.clone = Load::Failed(error.clone());
                }
                true
            }
            (Ask::Turns(thread), Ok(Reply::Turns(turns))) => {
                if let Some(Dialog::Fork(fork)) = &mut self.dialog
                    && fork.thread == *thread
                {
                    fork.set_turns(turns.clone());
                }
                true
            }
            (Ask::Turns(thread), Err(error)) => {
                if let Some(Dialog::Fork(fork)) = &mut self.dialog
                    && fork.thread == *thread
                {
                    fork.turns = Load::Failed(error.clone());
                }
                true
            }
            (Ask::Fork { turn, .. }, Ok(Reply::Forked(resumed))) => {
                let (repo, parent_title, parent_agent) = match self.dialog.take() {
                    Some(Dialog::Fork(fork)) => (fork.repo, fork.title, fork.agent),
                    other => {
                        self.dialog = other;
                        (String::new(), "Fork".to_owned(), String::new())
                    }
                };
                let agent = if resumed.agent.is_empty() { parent_agent } else { resumed.agent.clone() };
                let agent = if agent.is_empty() { "Agent".to_owned() } else { agent };
                self.open_created_thread(resumed.thread.clone(), repo, parent_title, agent);
                self.ask_threads();
                let detail = turn.map_or_else(|| "Forked thread".to_owned(), |n| format!("Forked from turn {n}"));
                self.notice = Some(Notice { text: detail, error: false });
                true
            }
            (Ask::Fork { .. }, Err(error)) => {
                if let Some(Dialog::Fork(fork)) = &mut self.dialog {
                    fork.forking = false;
                    fork.error = Some(error.clone());
                } else {
                    self.notice = Some(Notice { text: format!("Couldn't fork: {error}"), error: true });
                }
                true
            }
            _ => false,
        }
    }
}

fn next_after(items: &[silt_proto::view::ThreadSummary], current: &str) -> Option<silt_proto::view::ThreadSummary> {
    let others: Vec<_> = items.iter().filter(|thread| thread.id != current).collect();
    if others.is_empty() {
        return None;
    }
    if let Some(pos) = items.iter().position(|thread| thread.id == current) {
        for offset in 1..items.len() {
            let candidate = &items[(pos + offset) % items.len()];
            if candidate.id != current {
                return Some(candidate.clone());
            }
        }
    }
    Some(others[0].clone())
}

fn first_line(text: &str) -> String {
    text.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use silt_daemon::protocol::{AgentChoice, AgentChoices, BusEvent, CloneInfo, PermissionAsked, Resumed, TurnInfo};

    use crate::app::{Ask, Effect, Msg, Reply};
    use crate::keymap::Preset;
    use crate::testing::{app, press, status};

    fn permission_ask(id: u64, title: &str) -> PermissionAsked {
        PermissionAsked {
            id,
            title: title.to_owned(),
            options: vec![
                ("allow_once".to_owned(), "Allow once".to_owned()),
                ("allow_always".to_owned(), "Allow always".to_owned()),
                ("deny".to_owned(), "Deny".to_owned()),
            ],
            plan: None,
            tool_call: None,
            unchecked: None,
        }
    }

    fn agent_choice(id: &str, name: &str) -> AgentChoice {
        AgentChoice {
            id: id.to_owned(),
            name: name.to_owned(),
            description: String::new(),
            modes: None,
            settings: Vec::new(),
            takes_images: None,
            takes_files: None,
            commands: Vec::new(),
            accounts: Default::default(),
        }
    }

    fn choices() -> AgentChoices {
        AgentChoices {
            agents: vec![agent_choice("claude", "Claude"), agent_choice("copilot", "Copilot")],
            clones: vec![
                CloneInfo { path: PathBuf::from("/work/silt"), repo: "github.com/Urcra/silt".to_owned() },
                CloneInfo { path: PathBuf::from("/work/hal"), repo: "github.com/ofweb/firmware-hal".to_owned() },
            ],
            cloud_agents: Vec::new(),
        }
    }

    #[test]
    fn permission_ask_answers_by_number_and_restores_on_error() {
        let mut app = app(Preset::Vim, 100, 20);
        // Open t2, which is awaiting permission.
        press(&mut app, "j<enter>");
        let mut st = status("awaiting_permission");
        st.permissions.push(permission_ask(7, "Run cargo test -p silt-tui"));
        app.update(Msg::Bus(BusEvent::Agent { thread: "t2".to_owned(), status: Some(Box::new(st)) }));
        assert!(app.active_permission().is_some());

        let effects = press(&mut app, "1");
        assert!(effects.contains(&Effect::Ask(Ask::Answer {
            thread: "t2".to_owned(),
            id: 7,
            option: Some("allow_once".to_owned()),
        })));
        assert!(app.active_permission().is_none());

        // A failed answer brings the dialog back so the person can retry.
        app.update(Msg::Answer(
            Ask::Answer { thread: "t2".to_owned(), id: 7, option: Some("allow_once".to_owned()) },
            Err("disconnected".to_owned()),
        ));
        assert!(app.active_permission().is_some());
        assert!(app.notice.as_ref().is_some_and(|n| n.error && n.text.contains("disconnected")));
    }

    #[test]
    fn dismissing_an_ask_lets_you_read_and_tab_jumps_or_restores() {
        let mut app = app(Preset::Vim, 100, 20);
        press(&mut app, "j<enter>");
        let mut st = status("awaiting_permission");
        st.permissions.push(permission_ask(3, "Run git push"));
        app.update(Msg::Bus(BusEvent::Agent { thread: "t2".to_owned(), status: Some(Box::new(st)) }));

        // Escape hides the ask without leaving the thread.
        press(&mut app, "<esc>");
        assert!(app.open.is_some());
        assert!(app.active_permission().is_none());

        // With no other thread waiting, Tab brings the dismissed ask back.
        press(&mut app, "<tab>");
        assert!(app.active_permission().is_some());

        // When another thread also needs you, Tab jumps to it.
        app.update(Msg::Bus(BusEvent::Agent { thread: "t1".to_owned(), status: Some(Box::new(status("awaiting_permission"))) }));
        press(&mut app, "<tab>");
        assert_eq!(app.open.as_ref().map(|v| v.id.as_str()), Some("t1"));
    }

    #[test]
    fn new_thread_picks_project_agent_and_prompt_then_opens_it() {
        let mut app = app(Preset::Vim, 100, 24);
        let effects = press(&mut app, "<c-n>");
        assert!(effects.contains(&Effect::Ask(Ask::Agents)));

        app.update(Msg::Answer(Ask::Agents, Ok(Reply::Choices(Box::new(choices())))));
        // Pick second project (silt after firmware-hal alphabetically), next field, second agent, prompt.
        press(&mut app, "j<enter>j<enter>Ship the TUI");
        let effects = press(&mut app, "<enter>");
        assert!(effects.contains(&Effect::Ask(Ask::NewThread {
            clone: Some(PathBuf::from("/work/silt")),
            chat: false,
            agent: "copilot".to_owned(),
            text: "Ship the TUI".to_owned(),
        })));

        let effects = app.update(Msg::Answer(
            Ask::NewThread {
                clone: Some(PathBuf::from("/work/silt")),
                chat: false,
                agent: "copilot".to_owned(),
                text: "Ship the TUI".to_owned(),
            },
            Ok(Reply::Started("t-new".to_owned())),
        ));
        assert!(app.dialog.is_none());
        assert_eq!(app.open.as_ref().map(|v| v.id.as_str()), Some("t-new"));
        assert!(effects.contains(&Effect::Ask(Ask::Threads)));
    }

    #[test]
    fn new_thread_supports_chats_and_editor_handoff() {
        let mut app = app(Preset::Vim, 100, 24);
        press(&mut app, "<c-n>");
        app.update(Msg::Answer(Ask::Agents, Ok(Reply::Choices(Box::new(choices())))));
        // Move to Chats (last project), go to Prompt via tabs, invoke editor.
        press(&mut app, "G<tab><tab>");
        let effects = press(&mut app, "<c-g>");
        assert_eq!(effects, vec![Effect::Edit(String::new())]);

        app.update(Msg::Edited(Ok("Quick question".to_owned())));
        let effects = press(&mut app, "<enter>");
        assert!(effects.contains(&Effect::Ask(Ask::NewThread {
            clone: None,
            chat: true,
            agent: "claude".to_owned(),
            text: "Quick question".to_owned(),
        })));
    }

    #[test]
    fn fork_from_list_and_from_a_chosen_turn_in_an_open_thread() {
        let mut app = app(Preset::Vim, 100, 24);
        let effects = press(&mut app, "F");
        assert!(effects.contains(&Effect::Ask(Ask::CloneOf("t1".to_owned()))));
        assert!(effects.contains(&Effect::Ask(Ask::Turns("t1".to_owned()))));

        app.update(Msg::Answer(Ask::CloneOf("t1".to_owned()), Ok(Reply::Clone(PathBuf::from("/work/silt")))));
        app.update(Msg::Answer(
            Ask::Turns("t1".to_owned()),
            Ok(Reply::Turns(vec![
                TurnInfo { number: 1, prompt: "First ask".to_owned(), entry: Some(0) },
                TurnInfo { number: 2, prompt: "Second ask".to_owned(), entry: Some(3) },
            ])),
        ));
        // Move from Latest to Turn 2, then press Enter.
        let effects = press(&mut app, "j<enter>");
        assert!(effects.contains(&Effect::Ask(Ask::Fork {
            thread: "t1".to_owned(),
            cwd: PathBuf::from("/work/silt"),
            turn: Some(2),
        })));

        let resumed = Resumed {
            thread: "t1-fork".to_owned(),
            checkout: PathBuf::from("/work/silt/.silt/checkouts/fork"),
            agent_cwd: PathBuf::from("/work/silt/.silt/checkouts/fork"),
            session_id: None,
            mount: None,
            agent: "copilot".to_owned(),
            start: None,
            unrestored: Vec::new(),
        };
        app.update(Msg::Answer(
            Ask::Fork { thread: "t1".to_owned(), cwd: PathBuf::from("/work/silt"), turn: Some(2) },
            Ok(Reply::Forked(Box::new(resumed))),
        ));
        assert!(app.dialog.is_none());
        assert_eq!(app.open.as_ref().map(|v| v.id.as_str()), Some("t1-fork"));
    }

    #[test]
    fn fork_in_an_open_thread_preselects_the_chosen_turn() {
        use crate::thread::Page;
        let mut app = app(Preset::Vim, 100, 20);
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
        // Pick the first turn (entry 0), then open Fork.
        press(&mut app, "{F");
        app.update(Msg::Answer(Ask::CloneOf("t1".to_owned()), Ok(Reply::Clone(PathBuf::from("/work/silt")))));
        app.update(Msg::Answer(
            Ask::Turns("t1".to_owned()),
            Ok(Reply::Turns(vec![
                TurnInfo { number: 1, prompt: "First ask".to_owned(), entry: Some(0) },
                TurnInfo { number: 2, prompt: "Second ask".to_owned(), entry: Some(3) },
            ])),
        ));
        // Pressing Enter immediately forks from turn 1.
        let effects = press(&mut app, "<enter>");
        assert!(effects.contains(&Effect::Ask(Ask::Fork {
            thread: "t1".to_owned(),
            cwd: PathBuf::from("/work/silt"),
            turn: Some(1),
        })));
    }
}
