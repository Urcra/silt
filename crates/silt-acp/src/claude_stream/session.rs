//! The session with Claude Code as a function of what it writes and what
//! the daemon asks: each line it writes, and each [`Command`], comes out as
//! Silt's [`Event`]s and the lines to write back to it. No I/O here; `serve`
//! does that.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::tools::{self, Plan};
use crate::host::{Command, Event, HostError, Permission, Question, QuestionChoice, QuestionField, StopReason, TaskNews, Update};
use crate::modes::{Choice, Modes, Setting, SlashCommand};
use crate::prompt::{Accepts, Attachment};

/// What the session does: tell the daemon, write to Claude Code, or end.
#[derive(Debug)]
pub(super) enum Out {
    Event(Event),
    Send(Value),
    Fail(HostError),
}

/// What Silt's attachments go to Claude Code as: images and PDFs as its own
/// blocks, text into the prompt.
pub(super) const ACCEPTS: Accepts = Accepts { image: true, embedded: true };

/// The modes Claude Code's permission modes are offered as, by the ids and
/// names its ACP adapter gives them, which the daemon's presets key on.
const MODES: [(&str, &str); 5] = [
    ("default", "Manual"),
    ("acceptEdits", "Accept edits"),
    ("plan", "Plan"),
    ("auto", "Auto"),
    ("bypassPermissions", "Bypass permissions"),
];

/// Commands Claude Code offers that its adapter leaves out, as they need its
/// own terminal or would leave the thread behind, as `clear` would. Those
/// its `init` marks terminal-bound are left out too.
const NOT_OFFERED: [&str; 8] =
    ["clear", "cost", "keybindings-help", "login", "logout", "output-style:new", "release-notes", "todos"];

/// A control request Silt sent, by what it asked.
#[derive(Debug)]
enum Asked {
    Initialize,
    Mode(String),
    Setting {
        id: String,
        value: String,
    },
    /// Interrupts and task stops, whose answers say nothing more.
    Quiet,
    /// `get_context_usage`, for the model's context window before a result says it.
    Window,
}

/// A permission or question waiting on the person, with what answering it
/// needs.
#[derive(Debug)]
struct Waiting {
    request: String,
    input: Value,
    asks: Asks,
}

#[derive(Debug)]
enum Asks {
    /// A tool's permission, with the rules Claude Code suggests keeping
    /// when the person allows it always.
    Tool { suggestions: Value },
    /// ExitPlanMode's: leaving plan mode, for the mode its option names.
    LeavePlan,
    /// AskUserQuestion's questions, by their text, and which take several
    /// choices.
    Question(Vec<(String, bool)>),
}

/// A steer sent to Claude Code. It takes one in at the turn's next request,
/// after a tool's result; one the turn ended before, it runs as a turn of
/// its own right after.
#[derive(Debug)]
struct Steer {
    text: String,
    /// The turn it was sent into still runs.
    during: bool,
    /// Sent to take effect at once: Claude Code ends the request it's in
    /// and goes on with the steer, which isn't the turn's end.
    now: bool,
}

impl Steer {
    fn taken(self) -> Event {
        let outcome = if self.during { crate::Steered::Injected } else { crate::Steered::StartedNewTurn };
        Event::Steered { text: self.text, outcome }
    }
}

/// A tool call Claude Code made, to read its result by.
#[derive(Debug)]
struct Call {
    name: String,
    input: Value,
    /// The call of the subagent that made it, if one did.
    parent: Option<String>,
    ended: bool,
}

/// Work a call left running beside the turn: a subagent, or a command.
#[derive(Debug)]
struct Task {
    call: String,
    kind: &'static str,
    /// Its call ended while it went on: it runs in the background.
    left: bool,
    /// That it runs was told.
    told: bool,
    ended: bool,
}

pub(super) struct Session {
    cwd: PathBuf,
    session: String,
    loaded: bool,
    /// The CLI's program, which a sign-in runs.
    cli: String,
    next_request: u64,
    asked: HashMap<String, Asked>,
    modes: Modes,
    settings: Vec<Setting>,
    next_id: u64,
    waiting: HashMap<u64, Waiting>,
    /// Mode and setting changes not answered yet, which a prompt waits for.
    changing: usize,
    /// Prompts held until those changes are answered.
    held: Vec<Value>,
    working: bool,
    /// A result ended the turn since Claude Code last said it runs, so its
    /// going idle ends nothing: a prompt sent meanwhile may have begun the next.
    resulted: bool,
    /// The turn running was interrupted, so its end is a cancel.
    interrupted: bool,
    /// The last prompt suggestion given, until work takes it back.
    suggested: bool,
    /// Each message's text and thinking so far, by message.
    said: HashMap<String, String>,
    calls: HashMap<String, Call>,
    tasks: HashMap<String, Task>,
    plan: Plan,
    /// Steers sent and not yet taken in, by their message's id.
    steers: HashMap<String, Steer>,
    /// The context the last of the agent's own requests used, and its model.
    context: Option<(String, u64)>,
    /// The request whose context was last told, as each of its blocks says it again.
    context_call: Option<String>,
    /// The commands Claude Code last listed, and those its `init` says work
    /// only in its own terminal.
    listed: Value,
    terminal: Vec<String>,
    /// Each model's context window, as results say it.
    windows: HashMap<String, u64>,
}

impl Session {
    /// The session `args` start, by its id: the one resumed, or the new one
    /// Silt named. It sends `initialize` first, as the SDK does.
    pub(super) fn new(cwd: PathBuf, args: &[String], cli: String) -> (Self, Vec<Out>) {
        let resumed = args.iter().find_map(|arg| arg.strip_prefix("--resume=")).map(str::to_owned);
        let named = args.iter().find_map(|arg| arg.strip_prefix("--session-id=")).map(str::to_owned);
        let mut session = Self {
            cwd,
            loaded: resumed.is_some(),
            session: resumed.or(named).unwrap_or_default(),
            cli,
            next_request: 0,
            asked: HashMap::new(),
            modes: Modes::default(),
            settings: Vec::new(),
            next_id: 1,
            waiting: HashMap::new(),
            changing: 0,
            held: Vec::new(),
            working: false,
            resulted: false,
            interrupted: false,
            suggested: false,
            said: HashMap::new(),
            calls: HashMap::new(),
            tasks: HashMap::new(),
            plan: Plan::default(),
            steers: HashMap::new(),
            context: None,
            context_call: None,
            windows: HashMap::new(),
            listed: Value::Null,
            terminal: Vec::new(),
        };
        let initialize =
            session.ask(Asked::Initialize, json!({"subtype": "initialize", "hooks": null, "forwardSubagentText": true}));
        (session, vec![initialize])
    }

    /// Whether prompts wait for changes the agent hasn't answered.
    pub(super) fn holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// The held prompts go, the changes unanswered or not.
    pub(super) fn settle(&mut self) -> Vec<Out> {
        tracing::warn!("Claude Code didn't answer a change of mode or setting; prompting all the same");
        self.changing = 0;
        self.held.drain(..).map(Out::Send).collect()
    }

    fn ask(&mut self, asked: Asked, request: Value) -> Out {
        self.next_request += 1;
        let id = format!("silt-{}", self.next_request);
        self.asked.insert(id.clone(), asked);
        Out::Send(json!({"type": "control_request", "request_id": id, "request": request}))
    }

    /// What a line Claude Code wrote comes out as.
    pub(super) fn read(&mut self, message: &Value) -> Vec<Out> {
        let text = |key: &str| message.get(key).and_then(Value::as_str);
        match text("type").unwrap_or_default() {
            "control_response" => self.answered(message.get("response").unwrap_or(&Value::Null)),
            "control_request" => self.requested(message),
            "control_cancel_request" => {
                let request = text("request_id").unwrap_or_default();
                self.waiting.retain(|_, waiting| waiting.request != request);
                Vec::new()
            }
            "system" => self.system(message),
            "command_lifecycle" => self.lifecycle(message),
            "user" => self.user(message),
            "assistant" => self.assistant(message),
            "stream_event" => self.streamed(message),
            "result" => self.result(message),
            "prompt_suggestion" => {
                let suggested = text("suggestion").or_else(|| text("prompt")).map(str::to_owned);
                let suggestion = suggested.and_then(crate::host::suggested).filter(|_| !self.working);
                self.suggested = suggestion.is_some();
                suggestion.map(|text| event(Event::Suggestion(Some(text)))).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// What the daemon asks comes out as.
    pub(super) fn command(&mut self, command: Command) -> Vec<Out> {
        match command {
            Command::Prompt { text, attachments } => {
                let mut out = self.work();
                out.push(event(Event::Milestone(crate::Milestone::Prompted)));
                let prompt = self.user_message(&text, &attachments).0;
                if self.changing > 0 {
                    self.held.push(prompt);
                } else {
                    out.push(Out::Send(prompt));
                }
                out
            }
            // Claude Code holds a command until the turn ends, however long.
            // Sent to run at once, any but `/goal` would end the work, and
            // `/goal` would end a permission or question the person has open,
            // so it's the daemon's to send as the next prompt.
            Command::Steer(text)
                if text.trim_start().starts_with('/') && (command_name(&text) != Some(GOAL) || !self.waiting.is_empty()) =>
            {
                vec![event(Event::Steered { text, outcome: crate::Steered::PromptRequired })]
            }
            Command::Steer(text) => {
                let (mut message, uuid) = self.user_message(&text, &[]);
                // `/goal` is set at once, and the work goes on toward it.
                let now = command_name(&text) == Some(GOAL) && self.working;
                if now {
                    message["priority"] = json!("now");
                }
                self.steers.insert(uuid, Steer { text, during: self.working, now });
                vec![Out::Send(message)]
            }
            Command::Cancel | Command::Interrupt => {
                if self.working {
                    self.interrupted = true;
                }
                let mut out = vec![self.ask(Asked::Quiet, json!({"subtype": "interrupt"}))];
                if command == Command::Cancel {
                    let running: Vec<String> =
                        self.tasks.iter().filter(|(_, task)| !task.ended).map(|(id, _)| id.clone()).collect();
                    for task in running {
                        out.push(self.ask(Asked::Quiet, json!({"subtype": "stop_task", "task_id": task})));
                    }
                }
                // Claude Code waits on each answer; a cancel refuses what it asked.
                let waiting: Vec<Waiting> = self.waiting.drain().map(|(_, waiting)| waiting).collect();
                out.extend(waiting.into_iter().map(|waiting| refused(&waiting.request, "The person cancelled.", true)));
                out
            }
            Command::Answer { id, option } => {
                let Some(waiting) = self.waiting.remove(&id) else { return Vec::new() };
                vec![answer(waiting, option.as_deref())]
            }
            Command::AnswerQuestion { id, answers } => {
                let Some(waiting) = self.waiting.remove(&id) else { return Vec::new() };
                let Asks::Question(questions) = &waiting.asks else { return Vec::new() };
                let input = answered_input(&waiting.input, questions, answers);
                vec![allowed(&waiting.request, input, None)]
            }
            Command::SetMode(mode) => self.set_mode(mode),
            Command::SetSetting { id, value } if id == "mode" => self.set_mode(value),
            Command::SetSetting { id, value } => {
                let offered = self
                    .settings
                    .iter()
                    .any(|setting| setting.id == id && setting.choices.iter().any(|choice| choice.id == value));
                if !offered {
                    return vec![event(Event::Refused(format!("Claude Code offers no {id} {value}")))];
                }
                let request = match id.as_str() {
                    "model" => json!({"subtype": "set_model", "model": value}),
                    // The flag settings' `null` clears the effort, back to Claude Code's own.
                    _ => {
                        let level = if value == "default" { Value::Null } else { json!(value) };
                        json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": level}})
                    }
                };
                self.changing += 1;
                vec![self.ask(Asked::Setting { id, value }, request)]
            }
            Command::Stop => Vec::new(),
        }
    }

    fn set_mode(&mut self, mode: String) -> Vec<Out> {
        if !self.modes.available.iter().any(|offered| offered.id == mode) {
            return vec![event(Event::Refused(format!("Claude Code has no mode {mode}")))];
        }
        self.changing += 1;
        let request = json!({"subtype": "set_permission_mode", "mode": mode});
        vec![self.ask(Asked::Mode(mode), request)]
    }

    /// A user message with `text` and the attachments Claude Code takes, and
    /// its id, which Claude Code's echo of it gives back.
    fn user_message(&self, text: &str, attachments: &[Attachment]) -> (Value, String) {
        let uuid = uuid::Uuid::new_v4().to_string();
        let message = json!({
            "type": "user",
            "message": {"role": "user", "content": content(text, attachments)},
            "parent_tool_use_id": null,
            "session_id": self.session,
            "uuid": uuid,
        });
        (message, uuid)
    }

    /// The agent works, if it wasn't.
    fn work(&mut self) -> Vec<Out> {
        if self.working {
            return Vec::new();
        }
        self.working = true;
        self.interrupted = false;
        let mut out = vec![event(Event::Working)];
        if std::mem::take(&mut self.suggested) {
            out.push(event(Event::Suggestion(None)));
        }
        out
    }

    /// Claude Code took up work, as what it writes says: any idle it said
    /// before was of the turn before.
    fn new_work(&mut self) -> Vec<Out> {
        self.resulted = false;
        self.work()
    }

    fn answered(&mut self, response: &Value) -> Vec<Out> {
        let request = response.get("request_id").and_then(Value::as_str).unwrap_or_default();
        let Some(asked) = self.asked.remove(request) else { return Vec::new() };
        let error = (response.get("subtype").and_then(Value::as_str) == Some("error"))
            .then(|| response.get("error").and_then(Value::as_str).unwrap_or("refused").to_owned());
        let answer = response.get("response").unwrap_or(&Value::Null);
        let mut out = match (asked, error) {
            (Asked::Initialize, Some(error)) => return vec![Out::Fail(HostError::Driver(error))],
            (Asked::Initialize, None) => return self.ready(answer),
            (Asked::Mode(_), Some(error)) => vec![event(Event::Refused(format!("Claude Code kept its mode: {error}")))],
            (Asked::Mode(mode), None) => {
                let mode = answer.get("mode").and_then(Value::as_str).map(own_mode).unwrap_or(mode);
                self.mode_now(&mode)
            }
            (Asked::Setting { .. }, Some(error)) => {
                vec![event(Event::Refused(format!("Claude Code kept its setting: {error}")))]
            }
            (Asked::Setting { id, value }, None) => {
                let model = id == "model";
                if let Some(setting) = self.settings.iter_mut().find(|setting| setting.id == id) {
                    setting.current = value;
                }
                let mut out = vec![event(Event::Settings(self.settings.clone()))];
                if model {
                    out.push(self.ask_window());
                }
                out
            }
            (Asked::Window, None) => return self.window(answer),
            (Asked::Quiet | Asked::Window, _) => return Vec::new(),
        };
        self.changing = self.changing.saturating_sub(1);
        if self.changing == 0 {
            out.extend(self.held.drain(..).map(Out::Send));
        }
        out
    }

    /// The session is up, as `initialize`'s answer says it.
    fn ready(&mut self, answer: &Value) -> Vec<Out> {
        let models = answer.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
        let auto =
            models.is_empty() || models.iter().any(|model| model.get("supportsAutoMode").and_then(Value::as_bool) == Some(true));
        let available: Vec<Choice> = MODES
            .iter()
            .filter(|(id, _)| auto || *id != "auto")
            .map(|(id, name)| Choice { id: (*id).to_owned(), name: (*name).to_owned(), description: None })
            .collect();
        let current =
            answer.get("current_permission_mode").and_then(Value::as_str).map_or_else(|| "default".to_owned(), own_mode);
        self.modes = Modes { current, available };
        self.settings = settings(&self.modes, &models);
        self.listed = answer.get("commands").cloned().unwrap_or_default();
        let commands = commands(&self.listed, &self.terminal);
        vec![
            event(Event::Milestone(crate::Milestone::Initialized)),
            event(Event::Ready {
                session: self.session.clone(),
                loaded: self.loaded,
                agent: "claude-code".to_owned(),
                modes: Some(self.modes.clone()),
                settings: self.settings.clone(),
                accepts: ACCEPTS,
                reports_work: true,
                steers: true,
            }),
            event(Event::Commands(commands)),
            self.ask_window(),
        ]
    }

    /// Asks Claude Code the context window of the model it runs on, which
    /// it answers without a request to the model.
    fn ask_window(&mut self) -> Out {
        self.ask(Asked::Window, json!({"subtype": "get_context_usage", "detail": "summary"}))
    }

    /// The model's window, as `get_context_usage` answers it; the context,
    /// once more, if it was told against another.
    fn window(&mut self, answer: &Value) -> Vec<Out> {
        let model = answer.get("model").and_then(Value::as_str);
        let size = answer.get("rawMaxTokens").and_then(Value::as_u64).filter(|size| *size > 0);
        let (Some(model), Some(size)) = (model, size) else { return Vec::new() };
        let before = window_of(&self.windows, model);
        self.windows.insert(model.to_owned(), size);
        match &self.context {
            Some((running, used)) if running == model && before != Some(size) => {
                vec![event(Event::Context { used: *used, size, speed: None })]
            }
            _ => Vec::new(),
        }
    }

    /// The context the agent's own request `call` used, told once a request:
    /// its prompt, as Claude Code's `/context` counts it. A local command's
    /// output, such as `/context`'s, comes from a `<synthetic>` model and
    /// used none.
    fn called(&mut self, call: &str, model: Option<&str>, usage: Option<&Value>) -> Vec<Out> {
        let (Some(model), Some(usage)) = (model.filter(|model| !model.starts_with('<')), usage) else { return Vec::new() };
        let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        let used = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"].map(count).iter().sum();
        let same = self.context_call.as_deref() == Some(call) && self.context.as_ref().is_some_and(|(_, told)| *told == used);
        if same || used == 0 {
            return Vec::new();
        }
        self.context_call = Some(call.to_owned());
        self.context = Some((model.to_owned(), used));
        let size = window_of(&self.windows, model).unwrap_or(DEFAULT_WINDOW);
        vec![event(Event::Context { used, size, speed: None })]
    }

    /// The agent's mode is `mode` now: said if it changed.
    fn mode_now(&mut self, mode: &str) -> Vec<Out> {
        if self.modes.current == mode {
            return Vec::new();
        }
        mode.clone_into(&mut self.modes.current);
        if let Some(setting) = self.settings.iter_mut().find(|setting| setting.id == "mode") {
            mode.clone_into(&mut setting.current);
        }
        vec![event(Event::ModeChanged(mode.to_owned())), event(Event::Settings(self.settings.clone()))]
    }

    fn requested(&mut self, message: &Value) -> Vec<Out> {
        let id = message.get("request_id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let request = message.get("request").unwrap_or(&Value::Null);
        match request.get("subtype").and_then(Value::as_str).unwrap_or_default() {
            "can_use_tool" => self.can_use_tool(id, request),
            // Silt registers no hooks of its own; one it didn't register goes on as it would.
            "hook_callback" => vec![success(&id, json!({}))],
            other => vec![Out::Send(json!({
                "type": "control_response",
                "response": {"subtype": "error", "request_id": id, "error": format!("Silt doesn't serve {other}")},
            }))],
        }
    }

    fn can_use_tool(&mut self, request: String, asked: &Value) -> Vec<Out> {
        let text = |key: &str| asked.get(key).and_then(Value::as_str).map(str::to_owned);
        let tool = text("tool_name").unwrap_or_default();
        let input = asked.get("input").cloned().unwrap_or_else(|| json!({}));
        let call = text("tool_use_id").unwrap_or_default();
        let id = self.next_id;
        self.next_id += 1;
        if tool == ASKS {
            let Some((question, asked)) = question(id, &input) else {
                return vec![refused(&request, "AskUserQuestion called with no valid questions.", false)];
            };
            self.waiting.insert(id, Waiting { request, input, asks: Asks::Question(asked) });
            return vec![event(Event::Question(question))];
        }
        let facts = tools::facts(&tool, &input, &self.cwd);
        let mut locations: Vec<PathBuf> = facts.paths.iter().map(PathBuf::from).collect();
        if let Some(blocked) = text("blocked_path") {
            locations.push(blocked.into());
        }
        let suggestions = asked.get("permission_suggestions").cloned().unwrap_or(Value::Null);
        let (options, asks) = if tool == "ExitPlanMode" {
            (self.leave_plan_options(), Asks::LeavePlan)
        } else {
            let mut options = vec![("allow_once", "Yes", "allow_once")];
            if suggestions.as_array().is_some_and(|suggestions| !suggestions.is_empty()) {
                options.push(("allow_always", "Yes, and don't ask again", "allow_always"));
            }
            options.push(("reject_once", "No", "reject_once"));
            (options, Asks::Tool { suggestions })
        };
        let permission = Permission {
            id,
            title: text("title").unwrap_or(facts.title),
            options: options.iter().map(|(id, name, _)| ((*id).to_owned(), (*name).to_owned())).collect(),
            tool_kind: Some(facts.kind.to_owned()),
            tool_call_id: call,
            option_kinds: options.iter().map(|(id, _, kind)| ((*id).to_owned(), (*kind).to_owned())).collect(),
            locations,
        };
        self.waiting.insert(id, Waiting { request, input, asks });
        vec![event(Event::Permission(permission))]
    }

    /// What leaving plan mode offers, as Claude's adapter offers it: each
    /// mode to go on in, or planning on.
    fn leave_plan_options(&self) -> Vec<(&'static str, &'static str, &'static str)> {
        let offers = |mode: &str| self.modes.available.iter().any(|offered| offered.id == mode);
        let mut options = Vec::new();
        if offers("auto") {
            options.push(("auto", "Yes, and use auto mode", "allow_always"));
        } else {
            options.push(("acceptEdits", "Yes, auto-accept edits", "allow_always"));
        }
        options.push(("default", "Yes, manually approve edits", "allow_once"));
        options.push(("reject_once", "No, keep planning", "reject_once"));
        options
    }

    fn system(&mut self, message: &Value) -> Vec<Out> {
        let text = |key: &str| message.get(key).and_then(Value::as_str);
        match text("subtype").unwrap_or_default() {
            "init" => {
                let mut out = text("permissionMode").map(|mode| self.mode_now(&own_mode(mode))).unwrap_or_default();
                let terminal: Vec<String> = message
                    .get("terminal_slash_commands")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                if terminal != self.terminal {
                    self.terminal = terminal;
                    out.push(event(Event::Commands(commands(&self.listed, &self.terminal))));
                }
                out
            }
            "status" => text("permissionMode").map(|mode| self.mode_now(&own_mode(mode))).unwrap_or_default(),
            "compact_boundary" => {
                let after = message.get("compact_metadata").and_then(|meta| meta.get("post_tokens")).and_then(Value::as_u64);
                let (Some(after), Some((model, used))) = (after, self.context.as_mut()) else { return Vec::new() };
                *used = after;
                let size = window_of(&self.windows, model).unwrap_or(DEFAULT_WINDOW);
                vec![event(Event::Context { used: after, size, speed: None })]
            }
            "session_state_changed" => match text("state") {
                Some("running") => self.new_work(),
                // A turn that ended with no result, such as one a command ran.
                Some("idle") if self.working && !self.resulted => self.end(StopReason::EndTurn, Vec::new()),
                _ => Vec::new(),
            },
            "commands_changed" => {
                self.listed = message.get("commands").cloned().unwrap_or_default();
                vec![event(Event::Commands(commands(&self.listed, &self.terminal)))]
            }
            "task_started" => {
                let (Some(task), Some(call)) = (text("task_id"), text("tool_use_id")) else { return Vec::new() };
                let kind = if text("task_type") == Some("local_agent") { "subagent" } else { "background" };
                let left = message.get("is_backgrounded").and_then(Value::as_bool) == Some(true)
                    || self.calls.get(call).is_some_and(|known| known.ended);
                let told = kind == "subagent" || left;
                self.tasks.insert(task.to_owned(), Task { call: call.to_owned(), kind, left, told, ended: false });
                if told {
                    return self.news(call, task, kind, "running");
                }
                Vec::new()
            }
            "task_notification" => {
                let status = match text("status") {
                    Some("completed") => "completed",
                    Some("failed") => "failed",
                    _ => "stopped",
                };
                self.task_ended(text("task_id").unwrap_or_default(), status)
            }
            "task_updated" => {
                let status = message.get("patch").and_then(|patch| patch.get("status")).and_then(Value::as_str);
                match status {
                    Some("completed") => self.task_ended(text("task_id").unwrap_or_default(), "completed"),
                    Some("failed") => self.task_ended(text("task_id").unwrap_or_default(), "failed"),
                    Some("killed" | "stopped") => self.task_ended(text("task_id").unwrap_or_default(), "stopped"),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn task_ended(&mut self, id: &str, status: &str) -> Vec<Out> {
        let Some(task) = self.tasks.get_mut(id).filter(|task| !task.ended) else { return Vec::new() };
        task.ended = true;
        if task.kind != "subagent" && !task.left {
            return Vec::new();
        }
        let (call, kind) = (task.call.clone(), task.kind);
        self.news(&call, id, kind, status)
    }

    /// News of `task`, which `call` started, where the call is recorded.
    fn news(&self, call: &str, task: &str, kind: &str, status: &str) -> Vec<Out> {
        let news = TaskNews { id: Some(task.to_owned()), kind: Some(kind.to_owned()), status: status.to_owned() };
        let update = Update::ToolUpdate {
            id: call.to_owned(),
            status: None,
            output: None,
            title: None,
            input: None,
            task: Some(Box::new(news)),
            images: Vec::new(),
        };
        let parent = self.calls.get(call).and_then(|known| known.parent.clone());
        vec![event(Event::Update(within(parent, update)))]
    }

    fn lifecycle(&mut self, message: &Value) -> Vec<Out> {
        let uuid = message.get("command_uuid").and_then(Value::as_str).unwrap_or_default();
        match message.get("state").and_then(Value::as_str) {
            // A steer starts before the work it brings: as a turn of its own
            // once its turn ended, this comes before Claude Code's echo of it.
            Some("started") => {
                let steered = self.steers.remove(uuid).map(|steer| event(steer.taken()));
                steered.into_iter().chain(self.new_work()).collect()
            }
            Some("cancelled" | "discarded" | "refused") => match self.steers.remove(uuid) {
                Some(steer) => vec![event(Event::Steered { text: steer.text, outcome: crate::Steered::Failed })],
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn user(&mut self, message: &Value) -> Vec<Out> {
        if message.get("isReplay").and_then(Value::as_bool) == Some(true) {
            let uuid = message.get("uuid").and_then(Value::as_str).unwrap_or_default();
            let Some(steer) = self.steers.remove(uuid) else { return Vec::new() };
            return vec![event(steer.taken())];
        }
        let parent = parent_of(message);
        let blocks = message.get("message").and_then(|message| message.get("content")).and_then(Value::as_array);
        let structured = message.get("tool_use_result").unwrap_or(&Value::Null);
        let mut out = Vec::new();
        for block in blocks.into_iter().flatten() {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let call = block.get("tool_use_id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
            out.extend(self.tool_result(call, block.get("content").unwrap_or(&Value::Null), structured, failed, parent.clone()));
        }
        out
    }

    fn tool_result(&mut self, id: String, content: &Value, structured: &Value, failed: bool, parent: Option<String>) -> Vec<Out> {
        let Some(call) = self.calls.get_mut(&id) else { return Vec::new() };
        call.ended = true;
        if call.name == ASKS {
            return Vec::new();
        }
        if tools::plans(&call.name) {
            if call.name == "TodoWrite" || failed {
                return Vec::new();
            }
            let result = if structured.is_object() { structured.clone() } else { content.clone() };
            let (name, input) = (call.name.clone(), call.input.clone());
            return self
                .plan
                .after(&name, &input, &result)
                .map(|steps| event(Event::Update(within(parent, Update::Plan(steps)))))
                .into_iter()
                .collect();
        }
        // A subagent's own report rather than the frame Claude Code puts around it for the model.
        let reported = structured.get("content").map(tools::result_text).filter(|text| !text.is_empty());
        let output =
            reported.filter(|_| matches!(call.name.as_str(), "Agent" | "Task")).unwrap_or_else(|| tools::result_text(content));
        let images = match content {
            Value::Array(blocks) => blocks.iter().filter_map(image).collect(),
            _ => Vec::new(),
        };
        let background = call.input.get("run_in_background").and_then(Value::as_bool) == Some(true);
        let running = self.tasks.iter_mut().find(|(_, task)| task.call == id && !task.ended);
        let task = match running {
            Some((task_id, task)) if !failed => {
                task.left = true;
                (!std::mem::replace(&mut task.told, true)).then(|| (task_id.clone(), task.kind))
            }
            _ if background && !failed && call_kind_runs(&call.name) => {
                // Claude Code may say the command it left running only in its answer.
                let task_id = background_id(&output).unwrap_or_else(|| id.clone());
                let kind = if matches!(call.name.as_str(), "Agent" | "Task") { "subagent" } else { "background" };
                self.tasks.insert(task_id.clone(), Task { call: id.clone(), kind, left: true, told: true, ended: false });
                Some((task_id, kind))
            }
            _ => None,
        };
        let task = task
            .map(|(task, kind)| Box::new(TaskNews { id: Some(task), kind: Some(kind.to_owned()), status: "running".to_owned() }));
        let update = Update::ToolUpdate {
            id,
            status: Some(if failed { "failed" } else { "completed" }.to_owned()),
            output: (!output.is_empty()).then_some(output),
            title: None,
            input: None,
            task,
            images,
        };
        vec![event(Event::Update(within(parent, update)))]
    }

    fn assistant(&mut self, message: &Value) -> Vec<Out> {
        let parent = parent_of(message);
        let body = message.get("message").unwrap_or(&Value::Null);
        let mut out = Vec::new();
        if parent.is_none() {
            out.extend(self.new_work());
            if message.get("error").is_some() || message.get("is_api_error_message").and_then(Value::as_bool) == Some(true) {
                // Claude Code's own words for a failed request, which its result says again.
                return out;
            }
            let call = body.get("id").and_then(Value::as_str).unwrap_or_default();
            out.extend(self.called(call, body.get("model").and_then(Value::as_str), body.get("usage")));
        }
        let message_id = body.get("id").and_then(Value::as_str).unwrap_or_default();
        for block in body.get("content").and_then(Value::as_array).into_iter().flatten() {
            let text = |key: &str| block.get(key).and_then(Value::as_str).unwrap_or_default();
            let update = match text("type") {
                "text" => self.added(format!("text {message_id}"), text("text"), false).map(Update::AgentText),
                "thinking" => self.added(format!("thinking {message_id}"), text("thinking"), false).map(Update::Thought),
                "tool_use" => {
                    let (id, name) = (text("id").to_owned(), text("name").to_owned());
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    let announce = !self.calls.contains_key(&id);
                    let call = Call { name: name.clone(), input: input.clone(), parent: parent.clone(), ended: false };
                    self.calls.insert(id.clone(), call);
                    if !announce {
                        None
                    } else if name == "TodoWrite" {
                        self.plan.after(&name, &input, &Value::Null).map(Update::Plan)
                    } else if tools::plans(&name) || name == ASKS {
                        None
                    } else {
                        let facts = tools::facts(&name, &input, &self.cwd);
                        Some(Update::ToolCall {
                            id,
                            title: facts.title,
                            kind: facts.kind.to_owned(),
                            input: Some(input),
                            paths: facts.paths,
                        })
                    }
                }
                _ => None,
            };
            out.extend(update.map(|update| event(Event::Update(within(parent.clone(), update)))));
        }
        out
    }

    fn streamed(&mut self, message: &Value) -> Vec<Out> {
        let parent = parent_of(message);
        let mut out = if parent.is_none() { self.new_work() } else { Vec::new() };
        let streamed = message.get("event").unwrap_or(&Value::Null);
        // A request's start says what its prompt used, long before its first block ends.
        if parent.is_none() && streamed.get("type").and_then(Value::as_str) == Some("message_start") {
            let started = streamed.get("message").unwrap_or(&Value::Null);
            let call = started.get("id").and_then(Value::as_str).unwrap_or_default();
            out.extend(self.called(call, started.get("model").and_then(Value::as_str), started.get("usage")));
            return out;
        }
        if streamed.get("type").and_then(Value::as_str) != Some("content_block_delta") {
            return out;
        }
        let message_id = message.get("api_message_id").and_then(Value::as_str).unwrap_or_default();
        let delta = streamed.get("delta").unwrap_or(&Value::Null);
        let text = |key: &str| delta.get(key).and_then(Value::as_str).unwrap_or_default();
        let update = match text("type") {
            "text_delta" => self.added(format!("text {message_id}"), text("text"), true).map(Update::AgentText),
            "thinking_delta" => self.added(format!("thinking {message_id}"), text("thinking"), true).map(Update::Thought),
            _ => None,
        };
        out.extend(update.map(|update| event(Event::Update(within(parent, update)))));
        out
    }

    /// What `text` adds to what the message `key` said: a streamed chunk
    /// adds itself, a whole block what it says past what was streamed of it.
    fn added(&mut self, key: String, text: &str, chunk: bool) -> Option<String> {
        let said = self.said.entry(key).or_default();
        let added = if chunk {
            text.to_owned()
        } else {
            let added = text.strip_prefix(said.as_str()).unwrap_or_default().to_owned();
            said.clear();
            added
        };
        if chunk {
            said.push_str(&added);
        }
        (!added.is_empty()).then_some(added)
    }

    fn result(&mut self, message: &Value) -> Vec<Out> {
        let text = |key: &str| message.get(key).and_then(Value::as_str);
        if self.modes.available.is_empty() {
            // Claude Code ended before its session opened, as a resume of a
            // session it doesn't have does.
            let errors = errors(message).unwrap_or_else(|| "Claude Code ended before its session opened".to_owned());
            return vec![Out::Fail(HostError::Driver(errors))];
        }
        let mut out = self.work();
        self.resulted = true;
        let aborted = text("terminal_reason").is_some_and(|reason| reason.starts_with("aborted"));
        // A steer sent to take effect at once ended the request it came
        // into; the turn goes on with it.
        let steered = aborted && !self.interrupted && self.steers.values().any(|steer| steer.now && steer.during);
        if !steered {
            for steer in self.steers.values_mut() {
                steer.during = false;
            }
        }
        let mut ending = Vec::new();
        let rows = usage_rows(message.get("model_usage_since_last_result").or_else(|| message.get("modelUsage")));
        for (model, window) in windows(message.get("modelUsage")) {
            self.windows.insert(model, window);
        }
        if let Some(usage) = turn_usage(rows, message.get("usage")) {
            ending.push(usage);
        }
        if let Some((model, used)) = &self.context {
            let size = window_of(&self.windows, model).unwrap_or(DEFAULT_WINDOW);
            ending.push(Event::Context { used: *used, size, speed: None });
        }
        if steered {
            out.extend(ending.into_iter().map(event));
            return out;
        }
        let failed = message.get("is_error").and_then(Value::as_bool) == Some(true);
        let reason = if aborted || (failed && self.interrupted) {
            StopReason::Cancelled
        } else if text("subtype") == Some("error_max_turns") {
            StopReason::MaxTurnRequests
        } else if failed {
            let error =
                text("result").map(str::to_owned).or_else(|| errors(message)).unwrap_or_else(|| "the turn failed".to_owned());
            if signed_out(message, &error) {
                ending.push(Event::SignIn(crate::sign_in::claude_cli(&self.cli)));
            } else {
                ending.push(Event::Failed(std::sync::Arc::new(HostError::Turn(error))));
            }
            StopReason::Error
        } else {
            match text("stop_reason") {
                Some("max_tokens") => StopReason::MaxTokens,
                Some("refusal") => StopReason::Refusal,
                _ => StopReason::EndTurn,
            }
        };
        out.extend(self.end(reason, ending));
        out
    }

    /// The turn ended, for `reason`, with what it took.
    fn end(&mut self, reason: StopReason, ending: Vec<Event>) -> Vec<Out> {
        self.working = false;
        self.interrupted = false;
        self.said.clear();
        ending.into_iter().chain([Event::TurnEnded { reason }]).map(event).collect()
    }
}

/// The tool Claude Code asks the person with, whose call and answer the
/// daemon records itself, as it does any agent's question.
const ASKS: &str = "AskUserQuestion";

/// Claude Code's command that sets a goal it works toward, which it takes
/// in at once while it works.
const GOAL: &str = "goal";

/// The command a prompt runs, by its name, if it starts with one.
fn command_name(text: &str) -> Option<&str> {
    let name = text.trim_start().strip_prefix('/')?.split_whitespace().next()?;
    (!name.is_empty()).then_some(name)
}

/// The context window assumed until a result says the model's.
const DEFAULT_WINDOW: u64 = 200_000;

fn event(event: Event) -> Out {
    Out::Event(event)
}

/// Claude Code's alias for its default mode.
fn own_mode(mode: &str) -> String {
    if mode == "manual" { "default".to_owned() } else { mode.to_owned() }
}

/// `update` as recorded inside the subagent call `parent`, if a subagent's.
fn within(parent: Option<String>, update: Update) -> Update {
    match parent {
        Some(parent) => Update::Within { parent, update: Box::new(update) },
        None => update,
    }
}

/// The subagent call a message is of, by its id, which is safe to file:
/// Claude's `toolu_…`.
fn parent_of(message: &Value) -> Option<String> {
    let parent = message.get("parent_tool_use_id")?.as_str()?;
    let safe = !parent.is_empty()
        && parent.len() <= 128
        && parent.chars().all(|char| char.is_ascii_alphanumeric() || char == '_' || char == '-');
    safe.then(|| parent.to_owned())
}

/// Tools whose call may go on in the background.
fn call_kind_runs(name: &str) -> bool {
    matches!(name, "Bash" | "PowerShell" | "Agent" | "Task")
}

/// The id Claude Code gives a command it left running, from its answer:
/// "Command running in background with ID: bjc3wn7du. Output is …".
fn background_id(output: &str) -> Option<String> {
    let (_, rest) = output.split_once("with ID: ")?;
    let id: String = rest.chars().take_while(char::is_ascii_alphanumeric).collect();
    (!id.is_empty()).then_some(id)
}

fn image(block: &Value) -> Option<crate::ToolImage> {
    (block.get("type")?.as_str()? == "image").then_some(())?;
    let source = block.get("source")?;
    crate::host::image_of(source.get("media_type")?.as_str()?, source.get("data")?.as_str()?)
}

fn success(request: &str, response: Value) -> Out {
    Out::Send(json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request, "response": response},
    }))
}

fn allowed(request: &str, input: Value, updates: Option<Value>) -> Out {
    let mut response = json!({"behavior": "allow", "updatedInput": input});
    if let Some(updates) = updates {
        response["updatedPermissions"] = updates;
    }
    success(request, response)
}

fn refused(request: &str, message: &str, interrupt: bool) -> Out {
    let mut response = json!({"behavior": "deny", "message": message});
    if interrupt {
        response["interrupt"] = json!(true);
    }
    success(request, response)
}

/// The answer to a permission, by the option the person took.
fn answer(waiting: Waiting, option: Option<&str>) -> Out {
    let Waiting { request, input, asks } = waiting;
    match (asks, option) {
        (Asks::Tool { .. }, Some("allow_once")) => allowed(&request, input, None),
        (Asks::Tool { suggestions }, Some("allow_always")) => allowed(&request, input, Some(suggestions)),
        (Asks::LeavePlan, Some(mode @ ("auto" | "acceptEdits" | "default" | "bypassPermissions"))) => {
            allowed(&request, input, Some(json!([{"type": "setMode", "mode": mode, "destination": "session"}])))
        }
        // Planning goes on, and the turn stops for the person to say how.
        (Asks::LeavePlan, _) => refused(&request, "The person chose to keep planning.", true),
        _ => refused(&request, "The person refused this tool use.", false),
    }
}

/// AskUserQuestion's questions as a form: a field for each, choices and
/// all, and one beside it for an answer of the person's own.
fn question(id: u64, input: &Value) -> Option<(Question, Vec<(String, bool)>)> {
    let questions: Vec<&Value> = input
        .get("questions")?
        .as_array()?
        .iter()
        .filter(|question| question.get("question").and_then(Value::as_str).is_some())
        .filter(|question| question.get("options").and_then(Value::as_array).is_some_and(|options| !options.is_empty()))
        .collect();
    if questions.is_empty() {
        return None;
    }
    let single = questions.len() == 1;
    let mut fields = Vec::new();
    let mut asked = Vec::new();
    for (index, question) in questions.iter().enumerate() {
        let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        let said = text(question, "question").unwrap_or_default();
        let multi = question.get("multiSelect").and_then(Value::as_bool) == Some(true);
        let options = question
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|option| {
                let label = text(option, "label")?;
                Some(QuestionChoice { value: label.clone(), label, description: text(option, "description") })
            })
            .collect();
        fields.push(QuestionField {
            key: format!("question_{index}"),
            title: text(question, "header").unwrap_or_else(|| said.clone()),
            description: (!single).then(|| said.clone()),
            options,
            multi,
            required: false,
        });
        fields.push(QuestionField {
            key: format!("question_{index}_custom"),
            title: "Other".to_owned(),
            description: Some("Type your own answer (optional).".to_owned()),
            options: Vec::new(),
            multi: false,
            required: false,
        });
        asked.push((said, multi));
    }
    let message = if single { asked[0].0.clone() } else { "Please answer the following questions.".to_owned() };
    Some((Question { id, message, fields }, asked))
}

/// AskUserQuestion's input with the person's answers, by question, as its
/// own UI gives them; declined, with none.
fn answered_input(input: &Value, questions: &[(String, bool)], answers: Option<Vec<(String, Vec<String>)>>) -> Value {
    let given: HashMap<String, Vec<String>> = answers.unwrap_or_default().into_iter().collect();
    let mut answered = serde_json::Map::new();
    let mut notes = serde_json::Map::new();
    for (index, (question, multi)) in questions.iter().enumerate() {
        let picks: Vec<String> =
            given.get(&format!("question_{index}")).into_iter().flatten().filter(|pick| !pick.is_empty()).cloned().collect();
        let own = given.get(&format!("question_{index}_custom")).map(|own| own.join(" ").trim().to_owned()).unwrap_or_default();
        let answer = if *multi {
            picks.into_iter().chain((!own.is_empty()).then(|| own.clone())).collect::<Vec<_>>().join(", ")
        } else if picks.is_empty() {
            own.clone()
        } else {
            if !own.is_empty() {
                notes.insert(question.clone(), json!({"notes": own}));
            }
            picks.join(", ")
        };
        if !answer.is_empty() {
            answered.insert(question.clone(), json!(answer));
        }
    }
    let mut input = input.clone();
    input["answers"] = Value::Object(answered);
    if !notes.is_empty() {
        input["annotations"] = Value::Object(notes);
    }
    input
}

/// A prompt's content: its text, then images and PDFs as Claude's own
/// blocks; text files go in as context after it.
fn content(text: &str, attachments: &[Attachment]) -> Value {
    use base64::Engine as _;
    let encode = |data: &[u8]| base64::engine::general_purpose::STANDARD.encode(data);
    let mut blocks = vec![json!({"type": "text", "text": mcp_prompt(text).unwrap_or_else(|| text.to_owned())})];
    let mut context = Vec::new();
    for attachment in attachments.iter().filter(|attachment| ACCEPTS.inline(attachment)) {
        let name = &attachment.name;
        let mime = attachment.mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        if mime.starts_with("image/") {
            blocks.push(
                json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": encode(&attachment.data)}}),
            );
        } else if let Ok(text) = std::str::from_utf8(&attachment.data) {
            blocks.push(json!({"type": "text", "text": format!("attachment:{name}")}));
            context.push(json!({"type": "text", "text": format!("\n<context ref=\"attachment:{name}\">\n{text}\n</context>")}));
        } else {
            blocks.push(json!({"type": "text", "text": format!("attachment:{name}")}));
            blocks.push(
                json!({"type": "document", "source": {"type": "base64", "media_type": mime, "data": encode(&attachment.data)}}),
            );
        }
    }
    blocks.extend(context);
    Value::Array(blocks)
}

/// A prompt that runs an MCP server's prompt as Silt lists it,
/// `/mcp:<server>:<prompt> …`, as Claude Code names it: `/<server>:<prompt> (MCP) …`.
fn mcp_prompt(text: &str) -> Option<String> {
    let rest = text.strip_prefix("/mcp:")?;
    let (command, args) = rest.split_once(char::is_whitespace).map_or((rest, None), |(command, args)| (command, Some(args)));
    let (server, prompt) = command.split_once(':')?;
    if server.is_empty() || prompt.is_empty() {
        return None;
    }
    Some(match args {
        Some(args) => format!("/{server}:{prompt} (MCP) {args}"),
        None => format!("/{server}:{prompt} (MCP)"),
    })
}

/// The settings Claude Code's session offers, by the ids its adapter gives
/// them: its mode, its model, and its effort.
fn settings(modes: &Modes, models: &[Value]) -> Vec<Setting> {
    let choice =
        |id: &str, name: &str, description: Option<String>| Choice { id: id.to_owned(), name: name.to_owned(), description };
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut model_choices: Vec<Choice> = models
        .iter()
        .filter_map(|model| {
            let id = text(model, "value")?;
            let name = text(model, "displayName").unwrap_or_else(|| id.clone());
            Some(choice(&id, &name, text(model, "description")))
        })
        .collect();
    if model_choices.is_empty() {
        model_choices = crate::modes::built_in(crate::registry::CLAUDE_AGENT)
            .and_then(|(_, settings)| settings.into_iter().find(|setting| setting.id == "model"))
            .map(|setting| setting.choices)
            .unwrap_or_default();
    }
    let mut levels: Vec<String> = Vec::new();
    for level in
        models.iter().filter_map(|model| model.get("supportedEffortLevels")?.as_array()).flatten().filter_map(Value::as_str)
    {
        if !levels.iter().any(|known| known == level) {
            levels.push(level.to_owned());
        }
    }
    if levels.is_empty() {
        levels = ["low", "medium", "high", "xhigh", "max"].map(str::to_owned).to_vec();
    }
    let effort = std::iter::once(choice("default", "Default", None))
        .chain(levels.iter().map(|level| choice(level, &effort_name(level), None)))
        .collect();
    vec![
        Setting {
            id: "mode".to_owned(),
            name: "Mode".to_owned(),
            category: Some("mode".to_owned()),
            current: modes.current.clone(),
            choices: modes.available.clone(),
        },
        Setting {
            id: "model".to_owned(),
            name: "Model".to_owned(),
            category: Some("model".to_owned()),
            current: "default".to_owned(),
            choices: model_choices,
        },
        Setting {
            id: "effort".to_owned(),
            name: "Effort".to_owned(),
            category: Some("thought_level".to_owned()),
            current: "default".to_owned(),
            choices: effort,
        },
    ]
}

fn effort_name(level: &str) -> String {
    match level {
        "xhigh" => "XHigh".to_owned(),
        other => {
            let mut chars = other.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
        }
    }
}

/// The commands Claude Code offers that a prompt in Silt can run, each
/// once, by a name with no spaces.
fn commands(listed: &Value, terminal: &[String]) -> Vec<SlashCommand> {
    let mut named = std::collections::HashSet::new();
    listed
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|command| {
            let name = command.get("name")?.as_str()?;
            if NOT_OFFERED.contains(&name) || terminal.iter().any(|bound| bound == name) {
                return None;
            }
            let hint = match command.get("argumentHint") {
                Some(Value::String(hint)) => Some(hint.clone()),
                Some(Value::Array(parts)) => Some(parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
                _ => None,
            };
            let name = match name.strip_suffix(" (MCP)") {
                Some(prompt) => format!("mcp:{prompt}"),
                None => name.to_owned(),
            };
            if name.contains(char::is_whitespace) || !named.insert(name.clone()) {
                return None;
            }
            Some(SlashCommand {
                name,
                description: command.get("description").and_then(Value::as_str).unwrap_or_default().to_owned(),
                hint: hint.filter(|hint| !hint.trim().is_empty()),
            })
        })
        .collect()
}

/// A result's errors, said as one.
fn errors(message: &Value) -> Option<String> {
    let errors: Vec<&str> = message.get("errors")?.as_array()?.iter().filter_map(Value::as_str).collect();
    (!errors.is_empty()).then(|| errors.join("; "))
}

/// Whether a failed result says Claude Code isn't signed in.
fn signed_out(message: &Value, error: &str) -> bool {
    let api_error = message.get("api_error").and_then(Value::as_str);
    matches!(api_error, Some("no_credential" | "authentication_failed")) || error.contains("Please run /login")
}

/// What a turn took on each model, from a result's usage by model.
fn usage_rows(by_model: Option<&Value>) -> Vec<crate::ModelUsage> {
    by_model
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(model, usage)| {
            let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
            let row = crate::ModelUsage {
                model: model.clone(),
                input: count("inputTokens"),
                output: count("outputTokens"),
                cache_read: count("cacheReadInputTokens"),
                cache_write: count("cacheCreationInputTokens"),
                reasoning: count("thinkingTokens"),
            };
            (row.input + row.output + row.cache_read + row.cache_write > 0).then_some(row)
        })
        .collect()
}

fn windows(by_model: Option<&Value>) -> Vec<(String, u64)> {
    by_model
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(model, usage)| Some((model.clone(), usage.get("contextWindow")?.as_u64().filter(|size| *size > 0)?)))
        .collect()
}

/// The window of `model`, whose name a result may give with more to it,
/// such as `claude-sonnet-5[1m]`.
fn window_of(windows: &HashMap<String, u64>, model: &str) -> Option<u64> {
    windows.get(model).copied().or_else(|| {
        windows.iter().find(|(known, _)| known.starts_with(model) || model.starts_with(known.as_str())).map(|(_, size)| *size)
    })
}

/// [`Event::TurnUsage`] from the turn's rows, else from its usage.
fn turn_usage(rows: Vec<crate::ModelUsage>, usage: Option<&Value>) -> Option<Event> {
    let sum = |field: fn(&crate::ModelUsage) -> u64| rows.iter().map(field).sum::<u64>();
    if !rows.is_empty() {
        return Some(Event::TurnUsage {
            input: sum(|row| row.input),
            output: sum(|row| row.output),
            cache_read: sum(|row| row.cache_read),
            cache_write: sum(|row| row.cache_write),
            reasoning: sum(|row| row.reasoning),
            by_model: rows,
        });
    }
    let usage = usage?;
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let counts = ["input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"].map(count);
    (counts.iter().sum::<u64>() > 0).then(|| Event::TurnUsage {
        input: counts[0],
        output: counts[1],
        cache_read: counts[2],
        cache_write: counts[3],
        reasoning: 0,
        by_model: Vec::new(),
    })
}
