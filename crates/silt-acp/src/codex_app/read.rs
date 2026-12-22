//! What Codex's app-server says of a thread, read as Silt's events: the
//! thread Silt started, and the subagents it starts, whose work is
//! recorded inside the call that started each (ADR 0051). A notification
//! names its thread, so a subagent's own items come apart from its
//! parent's.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use super::ask::CallSaid;
use super::call_id;
use crate::host::{Event, HostError, StopReason, TaskNews, ToolImage, Update, image_of};

/// How much a thread Silt doesn't know yet may say before it's announced,
/// in notifications: a subagent's first may come before the call that
/// started it ends.
const UNANNOUNCED: usize = 500;
/// How many threads Silt doesn't know yet it keeps what they say of.
const UNANNOUNCED_THREADS: usize = 16;

#[derive(Debug, Default)]
pub(super) struct Reading {
    /// The thread Silt started or resumed.
    main: String,
    cwd: String,
    /// The model the thread runs on, for what its turns took.
    pub(super) model: String,
    pub(super) sign_in: Vec<crate::SignInMethod>,
    /// Whether a turn of the thread's runs, as Silt said.
    working: bool,
    /// The thread's turn running, to steer or interrupt.
    turn: Option<String>,
    /// What each message and thought streamed so far, by its item.
    streamed: HashMap<String, String>,
    /// The calls announced.
    calls: HashSet<String>,
    /// What each call said of itself, for an approval of it.
    said: HashMap<String, CallSaid>,
    /// Each running command's output so far.
    printed: HashMap<String, String>,
    /// The commands running, by their calls, with the thread that runs
    /// each and Codex's id for its process.
    running: HashMap<String, (String, Option<String>)>,
    /// Commands a turn left running in the background, by their calls.
    background: HashMap<String, String>,
    /// Commands a cancel is ending, which end with their turn rather than
    /// go on in the background.
    stopping: HashSet<String>,
    /// The subagents, by their threads.
    children: HashMap<String, Child>,
    /// What threads not announced yet said, in order.
    unannounced: HashMap<String, Vec<(String, Value)>>,
    /// Subagents being spawned: each spawn's prompt and model, by its call.
    spawning: HashMap<String, (Option<String>, Option<String>)>,
    /// What the turn took so far, by model.
    spent: Vec<(String, Counts)>,
    /// The thread's context used and its size, as Codex last said.
    context: Option<(u64, u64)>,
    /// The context window a turn of the thread ran on, as Codex said once
    /// it called its model: what a resume says first is the last one it
    /// recorded, which may be another.
    window: Option<u64>,
    /// How many turns of the thread started.
    turns: u64,
}

#[derive(Debug, Default)]
struct Child {
    /// The call its work is recorded in.
    call: String,
    /// Where that call is: the thread's own, or inside a subagent's.
    place: Option<String>,
    title: Option<String>,
    model: Option<String>,
    /// Its turn running.
    turn: Option<String>,
    ended: bool,
    /// What it said last, its answer once it ends.
    said: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
    reasoning: u64,
}

impl Reading {
    pub(super) fn begin(&mut self, thread: &str, cwd: &str, model: &str) {
        thread.clone_into(&mut self.main);
        cwd.clone_into(&mut self.cwd);
        model.clone_into(&mut self.model);
    }

    pub(super) fn thread(&self) -> &str {
        &self.main
    }

    /// The thread's turn running.
    pub(super) fn turn(&self) -> Option<&str> {
        self.turn.as_deref()
    }

    /// The subagents running a turn, each by its thread and turn, which an
    /// interrupt of their own stops.
    pub(super) fn running_children(&self) -> Vec<(String, String)> {
        let mut running: Vec<(String, String)> = self
            .children
            .iter()
            .filter(|(_, child)| !child.ended)
            .filter_map(|(thread, child)| Some((thread.clone(), child.turn.clone()?)))
            .collect();
        running.sort();
        running
    }

    pub(super) fn children_running(&self) -> bool {
        self.children.values().any(|child| !child.ended)
    }

    /// The thread's context used and its size, as Codex last said.
    pub(super) fn context(&self) -> Option<(u64, u64)> {
        self.context
    }

    /// The context window the thread's turns run on, as a turn said.
    pub(super) fn window(&self) -> Option<u64> {
        self.window
    }

    /// The thread was opened again, on a window no turn has said yet.
    pub(super) fn reopened(&mut self) {
        self.window = None;
    }

    /// How many turns of the thread started.
    pub(super) fn turns(&self) -> u64 {
        self.turns
    }

    /// A command Silt answers itself runs as a turn of its own, unless a
    /// turn runs.
    pub(super) fn reply(&mut self, said: String) -> Vec<Event> {
        let mut events = self.started();
        events.push(Event::Update(Update::AgentText(said)));
        if self.turn.is_none() {
            self.working = false;
            events.push(Event::TurnEnded { reason: StopReason::EndTurn });
        }
        events
    }

    /// Codex took a command that may start a turn; it says it works now.
    pub(super) fn working(&mut self) -> Vec<Event> {
        self.started()
    }

    /// The command started no turn after all.
    pub(super) fn idle(&mut self, reason: StopReason) -> Vec<Event> {
        if self.turn.is_some() || !std::mem::replace(&mut self.working, false) {
            return Vec::new();
        }
        vec![Event::TurnEnded { reason }]
    }

    /// What Codex announced of the call `id`.
    pub(super) fn call_said(&self, id: &str) -> Option<CallSaid> {
        self.said.get(id).cloned()
    }

    /// `turn/start` took a prompt as the turn `turn`.
    pub(super) fn prompted(&mut self, turn: &str) -> Vec<Event> {
        self.turn = Some(turn.to_owned());
        self.started()
    }

    fn started(&mut self) -> Vec<Event> {
        if std::mem::replace(&mut self.working, true) { Vec::new() } else { vec![Event::Working] }
    }

    /// What a notification says, as Silt's events.
    pub(super) fn notification(&mut self, method: &str, params: &Value) -> Vec<Event> {
        let Some(thread) = params.get("threadId").and_then(Value::as_str).map(str::to_owned) else {
            return Vec::new();
        };
        if thread != self.main && !self.children.contains_key(&thread) {
            if matches!(method, "thread/status/changed" | "thread/started" | "thread/readState/changed") {
                return Vec::new();
            }
            let room = self.unannounced.len() < UNANNOUNCED_THREADS || self.unannounced.contains_key(&thread);
            let said = self.unannounced.entry(thread).or_default();
            if room && said.len() < UNANNOUNCED {
                said.push((method.to_owned(), params.clone()));
            }
            return Vec::new();
        }
        let item = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        match method {
            "turn/started" => {
                let turn = params.pointer("/turn/id").and_then(Value::as_str).unwrap_or_default().to_owned();
                if thread == self.main {
                    self.turn = Some(turn);
                    self.turns += 1;
                    return self.started();
                }
                self.child_started(&thread, &turn)
            }
            "turn/completed" => {
                let turn = params.get("turn").cloned().unwrap_or_default();
                if thread == self.main {
                    return self.turn_ended(&turn);
                }
                let status = match turn.get("status").and_then(Value::as_str) {
                    Some("completed") => "completed",
                    Some("interrupted") => "stopped",
                    _ => "failed",
                };
                self.child_ended(&thread, status)
            }
            "item/started" | "item/completed" => {
                let item = params.get("item").cloned().unwrap_or_default();
                self.item(&thread, &item, method == "item/completed")
            }
            "item/agentMessage/delta" => {
                let delta = item("delta");
                if let Some(child) = self.children.get_mut(&thread) {
                    child.said.push_str(&delta);
                }
                self.stream(&thread, &item("itemId"), delta, Update::AgentText)
            }
            "item/reasoning/summaryTextDelta" => self.stream(&thread, &item("itemId"), item("delta"), Update::Thought),
            "item/reasoning/summaryPartAdded" => {
                let said = self.streamed.get(&item("itemId")).is_some_and(|said| !said.is_empty());
                if said { self.stream(&thread, &item("itemId"), "\n\n".to_owned(), Update::Thought) } else { Vec::new() }
            }
            "item/commandExecution/outputDelta" => {
                self.printed.entry(call_id(&item("itemId"))).or_default().push_str(&item("delta"));
                Vec::new()
            }
            "item/fileChange/patchUpdated" => {
                let changes = params.get("changes").cloned().unwrap_or_default();
                let id = call_id(&item("itemId"));
                if let Some(said) = self.said.get_mut(&id) {
                    said.paths = paths_of(&changes);
                }
                Vec::new()
            }
            "turn/plan/updated" => {
                let steps = params
                    .get("plan")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|step| {
                        let status = match step.get("status").and_then(Value::as_str)? {
                            "inProgress" => "in_progress",
                            status => status,
                        };
                        Some((step.get("step")?.as_str()?.to_owned(), status.to_owned()))
                    })
                    .collect();
                self.at(&thread, vec![Event::Update(Update::Plan(steps))])
            }
            "thread/tokenUsage/updated" => self.usage(&thread, params),
            _ => Vec::new(),
        }
    }

    /// `events` where the work of `thread` is recorded: as they are for
    /// the thread's own, inside the call that started a subagent.
    fn at(&self, thread: &str, events: Vec<Event>) -> Vec<Event> {
        if thread == self.main {
            return events;
        }
        let parent = self.children.get(thread).map(|child| child.call.clone());
        inside(parent, events)
    }

    fn stream(&mut self, thread: &str, item: &str, delta: String, update: fn(String) -> Update) -> Vec<Event> {
        if delta.is_empty() {
            return Vec::new();
        }
        self.streamed.entry(item.to_owned()).or_default().push_str(&delta);
        self.at(thread, vec![Event::Update(update(delta))])
    }

    /// What `text`, the whole of an item, adds to what it streamed.
    fn rest(&mut self, item: &str, text: &str) -> Option<String> {
        let streamed = self.streamed.remove(item).unwrap_or_default();
        let rest = text.strip_prefix(streamed.as_str()).unwrap_or_default();
        (!rest.is_empty()).then(|| rest.to_owned())
    }

    fn item(&mut self, thread: &str, item: &Value, completed: bool) -> Vec<Event> {
        let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let id = text("id");
        let events = match item.get("type").and_then(Value::as_str).unwrap_or_default() {
            "agentMessage" if completed => {
                let said = text("text");
                if let Some(child) = self.children.get_mut(thread) {
                    child.said.clone_from(&said);
                }
                self.rest(&id, &said).map(|rest| Event::Update(Update::AgentText(rest))).into_iter().collect()
            }
            "reasoning" if completed => {
                let summary: Vec<&str> =
                    item.get("summary").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                self.rest(&id, &summary.join("\n\n")).map(|rest| Event::Update(Update::Thought(rest))).into_iter().collect()
            }
            "plan" if completed => {
                let plan = text("text");
                (!plan.trim().is_empty()).then(|| Event::Update(Update::AgentText(plan))).into_iter().collect()
            }
            "commandExecution" => {
                let command = shown_command(&text("command"));
                let actions = item.get("commandActions").and_then(Value::as_array).cloned().unwrap_or_default();
                let kind = command_kind(&actions);
                let paths = actions.iter().filter_map(|action| action.get("path")?.as_str()).map(str::to_owned).collect();
                let input = json!({"command": command, "cwd": text("cwd")});
                let mut events = self.announce(&id, &command, kind, Some(input), paths);
                let call = call_id(&id);
                let status = ended_status(&text("status"));
                if !completed {
                    let process = item.get("processId").and_then(Value::as_str).map(str::to_owned);
                    self.running.insert(call, (thread.to_owned(), process));
                } else if self.stopping.remove(&call) && !self.running.contains_key(&call) {
                    // Already ended as stopped, with its turn.
                } else if let Some(task) = self.background.remove(&call) {
                    self.running.remove(&call);
                    events.push(background(&call, &task, status));
                } else {
                    self.running.remove(&call);
                    let output = item.get("aggregatedOutput").and_then(Value::as_str).map(str::to_owned);
                    let printed = self.printed.remove(&call);
                    events.push(ended(&id, status, output.or(printed), Vec::new()));
                }
                events
            }
            "fileChange" => {
                let changes = item.get("changes").cloned().unwrap_or_default();
                let paths = paths_of(&changes);
                let (title, kind) = edit_title(&changes, &self.cwd);
                let input = json!({"changes": changes});
                let mut events = self.announce(&id, &title, kind, Some(input), paths);
                if completed {
                    events.push(ended(&id, ended_status(&text("status")), None, Vec::new()));
                }
                events
            }
            "mcpToolCall" => {
                let title = format!("mcp__{}__{}", text("server"), text("tool"));
                let mut events = self.announce(&id, &title, "other", item.get("arguments").cloned(), Vec::new());
                if completed {
                    let error = item.pointer("/error/message").and_then(Value::as_str).map(str::to_owned);
                    let (output, images) = result_of(item.get("result").unwrap_or(&Value::Null));
                    let status = if error.is_some() { "failed" } else { ended_status(&text("status")) };
                    events.push(ended(&id, status, error.or(output), images));
                }
                events
            }
            "dynamicToolCall" => {
                let mut events = self.announce(&id, &text("tool"), "other", item.get("arguments").cloned(), Vec::new());
                if completed {
                    let status = if item.get("success").and_then(Value::as_bool) == Some(false) { "failed" } else { "completed" };
                    let output = item.get("contentItems").filter(|items| !items.is_null()).map(Value::to_string);
                    events.push(ended(&id, status, output, Vec::new()));
                }
                events
            }
            // Announced once it says what it searched, which it doesn't as it starts.
            "webSearch" if completed => {
                let query = text("query");
                let title = if query.is_empty() { "Search the web".to_owned() } else { format!("Search the web: {query}") };
                let input = json!({"query": query, "action": item.get("action")});
                let mut events = self.announce(&id, &title, "fetch", Some(input), Vec::new());
                events.push(ended(&id, "completed", None, Vec::new()));
                events
            }
            "exitedReviewMode" if completed => {
                let review = text("review");
                (!review.trim().is_empty()).then(|| Event::Update(Update::AgentText(review))).into_iter().collect()
            }
            "imageView" if completed => {
                let path = text("path");
                let mut events = self.announce(&id, "View an image", "read", Some(json!({"path": path})), vec![path]);
                events.push(ended(&id, "completed", None, Vec::new()));
                events
            }
            "collabAgentToolCall" => return self.collab(thread, item, completed),
            "subAgentActivity" => {
                let child = text("agentThreadId");
                return match text("kind").as_str() {
                    "started" => {
                        let title = text("agentPath").rsplit('/').find(|part| !part.is_empty()).map(str::to_owned);
                        let model = item.get("model").and_then(Value::as_str).map(str::to_owned);
                        self.announce_child(&child, &id, thread, title, None, model)
                    }
                    "completed" => self.child_ended(&child, "completed"),
                    "interrupted" => self.child_ended(&child, "stopped"),
                    _ => Vec::new(),
                };
            }
            _ => Vec::new(),
        };
        self.at(thread, events)
    }

    /// The call `id` announced, once.
    fn announce(&mut self, id: &str, title: &str, kind: &str, input: Option<Value>, paths: Vec<String>) -> Vec<Event> {
        let id = call_id(id);
        if !self.calls.insert(id.clone()) {
            return Vec::new();
        }
        self.said.insert(id.clone(), CallSaid { title: title.to_owned(), paths: paths.clone() });
        vec![Event::Update(Update::ToolCall { id, title: title.to_owned(), kind: kind.to_owned(), input, paths })]
    }

    /// A call between agents: a spawn, which the subagent it started stands
    /// for, or a message, a wait or a close.
    fn collab(&mut self, thread: &str, item: &Value, completed: bool) -> Vec<Event> {
        let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
        let id = text("id").unwrap_or_default();
        let tool = text("tool").unwrap_or_default();
        let receivers: Vec<String> = item
            .get("receiverThreadIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let status = text("status").unwrap_or_default();
        if tool == "spawnAgent" {
            let spawn = self.spawning.entry(id.clone()).or_default();
            spawn.0 = spawn.0.take().or_else(|| text("prompt"));
            spawn.1 = spawn.1.take().or_else(|| text("model"));
            if !completed {
                return Vec::new();
            }
            let (prompt, model) = self.spawning.remove(&id).unwrap_or_default();
            if status == "completed" && !receivers.is_empty() {
                return receivers
                    .iter()
                    .flat_map(|child| self.announce_child(child, &id, thread, None, prompt.clone(), model.clone()))
                    .collect();
            }
            let mut events = self.announce(&id, "Agent", "other", Some(json!({"prompt": prompt})), Vec::new());
            events.push(ended(&id, "failed", Some("The subagent didn't start".to_owned()), Vec::new()));
            return self.at(thread, events);
        }
        let title = match tool.as_str() {
            "sendInput" | "sendMessage" => "Message a subagent",
            "followupTask" => "Give a subagent a task",
            "resumeAgent" => "Resume a subagent",
            "wait" => "Wait for subagents",
            "closeAgent" => "Close a subagent",
            "interruptAgent" => "Interrupt a subagent",
            "listAgents" => "List subagents",
            _ => "Subagents",
        };
        let agents: Vec<String> = receivers
            .iter()
            .map(|thread| self.children.get(thread).and_then(|child| child.title.clone()).unwrap_or_else(|| thread.clone()))
            .collect();
        let input = json!({"agents": agents, "prompt": text("prompt")});
        let mut events = self.announce(&id, title, "other", Some(input), Vec::new());
        if completed {
            let states = item.get("agentsStates").and_then(Value::as_object);
            let said: Vec<String> = states
                .into_iter()
                .flatten()
                .filter_map(|(_, state)| state.get("message")?.as_str().map(str::to_owned))
                .filter(|message| !message.is_empty())
                .collect();
            let output = (!said.is_empty()).then(|| said.join("\n\n"));
            events.push(ended(&id, ended_status(&status), output, Vec::new()));
        }
        self.at(thread, events)
    }

    /// A subagent `child` started, by `announcer`, as the call `call`: its
    /// work goes inside that call from now on, what it said before it was
    /// announced too.
    fn announce_child(
        &mut self,
        child: &str,
        call: &str,
        announcer: &str,
        title: Option<String>,
        prompt: Option<String>,
        model: Option<String>,
    ) -> Vec<Event> {
        if child.is_empty() || child == self.main {
            return Vec::new();
        }
        let place = if announcer == self.main { None } else { self.children.get(announcer).map(|parent| parent.call.clone()) };
        let known = self.children.entry(child.to_owned()).or_default();
        if !known.call.is_empty() && !known.ended {
            known.model = known.model.take().or(model);
            return Vec::new();
        }
        known.title = title.or(known.title.take());
        known.model = model.or(known.model.take());
        known.place = place;
        let events = self.started_child(child, call, prompt);
        let mut events = events;
        for (method, params) in self.unannounced.remove(child).unwrap_or_default() {
            events.extend(self.notification(&method, &params));
        }
        events
    }

    /// The subagent `child` runs again, as the call `call`.
    fn started_child(&mut self, child: &str, call: &str, prompt: Option<String>) -> Vec<Event> {
        let call = call_id(call);
        let known = self.children.get_mut(child).expect("entered before");
        known.call.clone_from(&call);
        known.ended = false;
        known.said.clear();
        let mut input = serde_json::Map::new();
        for (key, value) in [("title", known.title.clone()), ("prompt", prompt), ("model", known.model.clone())] {
            if let Some(value) = value {
                input.insert(key.to_owned(), Value::String(value));
            }
        }
        let place = known.place.clone();
        self.calls.insert(call.clone());
        let started = vec![
            Event::Update(Update::ToolCall {
                id: call.clone(),
                title: "Agent".to_owned(),
                kind: "other".to_owned(),
                input: Some(Value::Object(input)),
                paths: Vec::new(),
            }),
            news(&call, child, "running", None, None),
        ];
        inside(place, started)
    }

    /// A subagent's turn started: one that had ended runs again, under a
    /// call of its own.
    fn child_started(&mut self, child: &str, turn: &str) -> Vec<Event> {
        let known = self.children.get_mut(child).expect("a known child");
        known.turn = Some(turn.to_owned());
        if !known.ended {
            return Vec::new();
        }
        self.started_child(child, &format!("agent-{turn}"), None)
    }

    /// The subagent `child` ended, as `status` says: its call ends with
    /// what it said last.
    fn child_ended(&mut self, child: &str, status: &str) -> Vec<Event> {
        let Some(known) = self.children.get_mut(child) else { return Vec::new() };
        if known.ended || known.call.is_empty() {
            return Vec::new();
        }
        known.ended = true;
        known.turn = None;
        let said = std::mem::take(&mut known.said);
        let ended_as = if status == "completed" { "completed" } else { "failed" };
        let said = (!said.trim().is_empty()).then_some(said);
        let place = known.place.clone();
        let end = news(&known.call, child, status, Some(ended_as), said);
        let mut events = self.left_running(child);
        events.extend(inside(place, vec![end]));
        events
    }

    fn usage(&mut self, thread: &str, params: &Value) -> Vec<Event> {
        let usage = params.get("tokenUsage").cloned().unwrap_or_default();
        let last = usage.get("last").cloned().unwrap_or_default();
        let count = |key: &str| last.get(key).and_then(Value::as_u64).unwrap_or(0);
        let counts = Counts {
            input: count("inputTokens"),
            cached: count("cachedInputTokens"),
            cache_write: count("cacheWriteInputTokens"),
            output: count("outputTokens"),
            reasoning: count("reasoningOutputTokens"),
        };
        let own = thread == self.main;
        // What the thread itself takes between turns isn't a turn's; its
        // subagents' work in the background is the next turn's.
        if !own || self.working {
            let model = self.children.get(thread).and_then(|child| child.model.clone()).unwrap_or_else(|| self.model.clone());
            match self.spent.iter_mut().find(|(spent, _)| *spent == model) {
                Some((_, spent)) => {
                    spent.input += counts.input;
                    spent.cached += counts.cached;
                    spent.cache_write += counts.cache_write;
                    spent.output += counts.output;
                    spent.reasoning += counts.reasoning;
                }
                None => self.spent.push((model, counts)),
            }
        }
        let size = usage.get("modelContextWindow").and_then(Value::as_u64).filter(|size| *size > 0);
        match size {
            Some(size) if own => {
                self.context = Some((count("totalTokens"), size));
                if self.turn.is_some() && params.get("turnId").and_then(Value::as_str) == self.turn.as_deref() {
                    self.window = Some(size);
                }
                vec![Event::Context { used: count("totalTokens"), size, speed: None }]
            }
            _ => Vec::new(),
        }
    }

    /// The commands still running in a turn, the thread's or its
    /// subagents', which a cancel ends: each by its thread, call and
    /// Codex's id for its process. They end with their turns, as stopped.
    pub(super) fn stop_running(&mut self) -> Vec<(String, String, Option<String>)> {
        let mut stopping: Vec<(String, String, Option<String>)> = self
            .running
            .iter()
            .filter(|(call, _)| !self.background.contains_key(*call))
            .map(|(call, (thread, process))| (thread.clone(), call.clone(), process.clone()))
            .collect();
        stopping.sort();
        self.stopping.extend(stopping.iter().map(|(_, call, _)| call.clone()));
        stopping
    }

    /// The commands `thread` left running as its turn ended, which go on
    /// in the background: Codex doesn't stop them when it interrupts a turn.
    /// Those a cancel ends end with it.
    fn left_running(&mut self, thread: &str) -> Vec<Event> {
        let mut left: Vec<(String, Option<String>)> = self
            .running
            .iter()
            .filter(|(call, (of, _))| of == thread && !self.background.contains_key(*call))
            .map(|(call, (_, process))| (call.clone(), process.clone()))
            .collect();
        left.sort();
        let events = left
            .into_iter()
            .map(|(call, process)| {
                if self.stopping.contains(&call) {
                    self.running.remove(&call);
                    let output = self.printed.remove(&call).unwrap_or_else(|| "Stopped".to_owned());
                    return ended(&call, "failed", Some(output), Vec::new());
                }
                let task = process.unwrap_or_else(|| call.clone());
                self.background.insert(call.clone(), task.clone());
                let news = TaskNews { id: Some(task), kind: Some("background".to_owned()), status: "running".to_owned() };
                Event::Update(Update::ToolUpdate {
                    output: self.printed.remove(&call),
                    id: call,
                    status: Some("completed".to_owned()),
                    title: None,
                    input: None,
                    task: Some(Box::new(news)),
                    images: Vec::new(),
                })
            })
            .collect();
        self.at(thread, events)
    }

    fn turn_ended(&mut self, turn: &Value) -> Vec<Event> {
        self.working = false;
        self.turn = None;
        let main = self.main.clone();
        let mut events = self.left_running(&main);
        let spent = std::mem::take(&mut self.spent);
        if !spent.is_empty() {
            let by_model: Vec<crate::ModelUsage> = spent
                .iter()
                .map(|(model, counts)| crate::ModelUsage {
                    model: model.clone(),
                    // Codex counts cache reads inside its input.
                    input: counts.input.saturating_sub(counts.cached),
                    output: counts.output.max(counts.reasoning),
                    cache_read: counts.cached,
                    cache_write: counts.cache_write,
                    reasoning: counts.reasoning,
                })
                .collect();
            let sum = |of: fn(&crate::ModelUsage) -> u64| by_model.iter().map(of).sum::<u64>();
            events.push(Event::TurnUsage {
                input: sum(|spent| spent.input),
                output: sum(|spent| spent.output),
                cache_read: sum(|spent| spent.cache_read),
                cache_write: sum(|spent| spent.cache_write),
                reasoning: sum(|spent| spent.reasoning),
                by_model,
            });
        }
        let reason = match turn.get("status").and_then(Value::as_str) {
            Some("interrupted") => StopReason::Cancelled,
            Some("failed") => StopReason::Error,
            _ => StopReason::EndTurn,
        };
        if reason == StopReason::Error {
            let error = turn.get("error").cloned().unwrap_or_default();
            if error.get("codexErrorInfo").and_then(Value::as_str) == Some("unauthorized") {
                events.push(Event::SignIn(self.sign_in.clone()));
            } else {
                let message = error.get("message").and_then(Value::as_str).unwrap_or("the turn failed").to_owned();
                events.push(Event::Failed(Arc::new(HostError::Driver(message))));
            }
        }
        events.push(Event::TurnEnded { reason });
        events
    }
}

/// `events` inside the call `parent`, or as they are.
fn inside(parent: Option<String>, events: Vec<Event>) -> Vec<Event> {
    let Some(parent) = parent else { return events };
    events
        .into_iter()
        .filter_map(|event| match event {
            Event::Update(update) => Some(Event::Update(Update::Within { parent: parent.clone(), update: Box::new(update) })),
            _ => None,
        })
        .collect()
}

/// The call `id` ended, as `status`.
fn ended(id: &str, status: &str, output: Option<String>, images: Vec<ToolImage>) -> Event {
    Event::Update(Update::ToolUpdate {
        id: call_id(id),
        status: Some(status.to_owned()),
        output,
        title: None,
        input: None,
        task: None,
        images,
    })
}

/// News that the command `call` left running in the background as `task` ended.
fn background(call: &str, task: &str, status: &str) -> Event {
    let news = TaskNews { id: Some(task.to_owned()), kind: Some("background".to_owned()), status: status.to_owned() };
    Event::Update(Update::ToolUpdate {
        id: call.to_owned(),
        status: None,
        output: None,
        title: None,
        input: None,
        task: Some(Box::new(news)),
        images: Vec::new(),
    })
}

/// News of the subagent `child` the call `call` started, and the call's
/// end with its answer where it ended.
fn news(call: &str, child: &str, status: &str, ended: Option<&str>, said: Option<String>) -> Event {
    Event::Update(Update::ToolUpdate {
        id: call.to_owned(),
        status: ended.map(str::to_owned),
        output: said,
        title: None,
        input: None,
        task: Some(Box::new(TaskNews {
            id: Some(child.to_owned()),
            kind: Some("subagent".to_owned()),
            status: status.to_owned(),
        })),
        images: Vec::new(),
    })
}

/// An item's status as a call's end: anything but done failed, declined
/// and interrupted too.
fn ended_status(status: &str) -> &'static str {
    if status == "completed" { "completed" } else { "failed" }
}

/// A command as the person would type it: without the shell Codex wraps
/// it in, `/bin/bash -lc '…'`.
pub(super) fn shown_command(command: &str) -> String {
    let command = command.trim();
    let mut words = command.splitn(3, ' ');
    let (Some(shell), Some(flag), Some(rest)) = (words.next(), words.next(), words.next()) else {
        return command.to_owned();
    };
    let shell = shell.rsplit('/').next().unwrap_or(shell);
    if !matches!(shell, "bash" | "zsh" | "sh") || !matches!(flag, "-lc" | "-c") {
        return command.to_owned();
    }
    let rest = rest.trim();
    if rest.len() >= 2 && rest.starts_with('\'') && rest.ends_with('\'') {
        return rest[1..rest.len() - 1].replace("'\\''", "'");
    }
    if rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"') && !rest[1..rest.len() - 1].contains('"') {
        return rest[1..rest.len() - 1].to_owned();
    }
    rest.to_owned()
}

/// What kind of tool a command is, by what Codex read of it.
fn command_kind(actions: &[Value]) -> &'static str {
    let kinds: Vec<&str> = actions.iter().filter_map(|action| action.get("type")?.as_str()).collect();
    if kinds.is_empty() {
        "execute"
    } else if kinds.iter().all(|kind| *kind == "read") {
        "read"
    } else if kinds.iter().all(|kind| matches!(*kind, "listFiles" | "search")) {
        "search"
    } else {
        "execute"
    }
}

fn paths_of(changes: &Value) -> Vec<String> {
    changes.as_array().into_iter().flatten().filter_map(|change| change.get("path")?.as_str()).map(str::to_owned).collect()
}

/// A file change's title and kind: what it does to its one file, or how
/// many it edits.
fn edit_title(changes: &Value, cwd: &str) -> (String, &'static str) {
    let changes = changes.as_array().cloned().unwrap_or_default();
    let [change] = changes.as_slice() else {
        return (format!("Edit {} files", changes.len()), "edit");
    };
    let path = change.get("path").and_then(Value::as_str).unwrap_or_default();
    let shown = Path::new(path)
        .strip_prefix(cwd)
        .ok()
        .filter(|_| !cwd.is_empty())
        .map_or_else(|| path.to_owned(), |relative| relative.to_string_lossy().replace('\\', "/"));
    match change.pointer("/kind/type").and_then(Value::as_str) {
        Some("add") => (format!("Write {shown}"), "edit"),
        Some("delete") => (format!("Delete {shown}"), "delete"),
        _ => (format!("Edit {shown}"), "edit"),
    }
}

/// An MCP tool's result: its text, and its images.
fn result_of(result: &Value) -> (Option<String>, Vec<ToolImage>) {
    let content = result.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
    let text: Vec<&str> = content
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text")?.as_str())
        .collect();
    let images = content
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("image"))
        .filter_map(|block| image_of(block.get("mimeType")?.as_str()?, block.get("data")?.as_str()?))
        .collect();
    let output = if text.is_empty() {
        result.get("structuredContent").filter(|structured| !structured.is_null()).map(Value::to_string)
    } else {
        Some(text.join("\n"))
    };
    (output, images)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Codex sent, a recorded session's lines, read in order.
    fn read(reading: &mut Reading, recorded: &str) -> Vec<Event> {
        recorded
            .lines()
            .filter(|line| !line.trim().is_empty())
            .flat_map(|line| {
                let message: Value = serde_json::from_str(line).expect("a recorded line");
                let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
                reading.notification(&method, message.get("params").unwrap_or(&Value::Null))
            })
            .collect()
    }

    fn updates(events: &[Event]) -> Vec<&Update> {
        events.iter().filter_map(|event| if let Event::Update(update) = event { Some(update) } else { None }).collect()
    }

    #[test]
    fn a_spawn_nests_the_subagents_work_inside_its_call() {
        // Codex 0.179.0 on gpt-6.3-astra, asked to spawn one subagent that runs `ls`.
        let mut reading = Reading::default();
        reading.begin("01a29b19-6945-7353-8303-6da6765a1d1b", "/work", "gpt-6.3-astra");
        let events = read(&mut reading, include_str!("../../tests/codex-app/subagent.jsonl"));
        let updates = updates(&events);
        let call = "call_f94279062abc49a5afeaa82bb319a329";
        let Some(Update::ToolCall { title, input, .. }) =
            updates.iter().find(|update| matches!(update, Update::ToolCall { id, .. } if id == call))
        else {
            panic!("the spawn is announced: {updates:#?}")
        };
        assert_eq!(title, "Agent");
        assert_eq!(input.as_ref().and_then(|input| input.get("title")), Some(&json!("listing")));
        let within: Vec<&Update> = updates
            .iter()
            .filter_map(|update| match update {
                Update::Within { parent, update } if parent == call => Some(&**update),
                _ => None,
            })
            .collect();
        assert!(
            within
                .iter()
                .any(|update| matches!(update, Update::ToolCall { title, kind, .. } if title == "ls" && kind == "search")),
            "the subagent's command is inside its call: {within:#?}"
        );
        let ended = updates.iter().find_map(|update| match update {
            Update::ToolUpdate { id, status, output, task: Some(news), .. } if id == call && news.status != "running" => {
                Some((status.clone(), output.clone(), news.status.clone()))
            }
            _ => None,
        });
        assert_eq!(
            ended,
            Some((Some("completed".to_owned()), Some("`ls` listed only `README.md`.".to_owned()), "completed".to_owned())),
            "it ends once, with its answer"
        );
        let ends = updates
            .iter()
            .filter(|update| matches!(update, Update::ToolUpdate { task: Some(news), .. } if news.status == "completed"))
            .count();
        assert_eq!(ends, 1);
        let reasons: Vec<&StopReason> =
            events.iter().filter_map(|event| if let Event::TurnEnded { reason } = event { Some(reason) } else { None }).collect();
        assert_eq!(reasons, [&StopReason::EndTurn], "the subagent's turn isn't the thread's");
        let usage = events.iter().find_map(|event| match event {
            Event::TurnUsage { input, cache_read, output, .. } => Some((*input, *cache_read, *output)),
            _ => None,
        });
        // The thread's three model calls and the subagent's two.
        assert_eq!(usage, Some((37_944 + 28_370 - 21_968 - 21_961, 21_968 + 21_961, 95 + 52)));
    }

    #[test]
    fn a_call_is_announced_once_and_ends_with_its_output() {
        let mut reading = Reading::default();
        reading.begin("t", "/work", "m");
        let started = json!({"threadId": "t", "item": {"type": "commandExecution", "id": "exec-1", "command": "/bin/bash -lc 'echo '\\''hi'\\'''", "cwd": "/work", "status": "inProgress", "commandActions": [{"type": "unknown", "command": "echo hi"}], "aggregatedOutput": null}});
        let mut completed = started.clone();
        completed["item"]["status"] = json!("completed");
        completed["item"]["aggregatedOutput"] = json!("hi\n");
        let mut events = reading.notification("item/started", &started);
        events.extend(reading.notification("item/completed", &completed));
        let updates = updates(&events);
        assert_eq!(updates.len(), 2, "{updates:#?}");
        assert!(
            matches!(updates[0], Update::ToolCall { id, title, kind, .. } if id == "exec-1" && title == "echo 'hi'" && kind == "execute")
        );
        assert!(
            matches!(updates[1], Update::ToolUpdate { status: Some(status), output: Some(output), .. } if status == "completed" && output == "hi\n")
        );
    }

    #[test]
    fn a_command_an_interrupted_turn_leaves_running_goes_on_in_the_background() {
        // Codex 0.179.0 interrupting `sleep 30`: the turn ends, the command doesn't.
        let mut reading = Reading::default();
        reading.begin("t", "/work", "m");
        let command = json!({"type": "commandExecution", "id": "exec-3", "command": "/bin/bash -lc 'sleep 30'", "cwd": "/work",
            "processId": "52941", "status": "inProgress", "commandActions": [], "aggregatedOutput": null});
        reading.notification("turn/started", &json!({"threadId": "t", "turn": {"id": "u"}}));
        reading.notification("item/started", &json!({"threadId": "t", "item": command}));
        let ended =
            reading.notification("turn/completed", &json!({"threadId": "t", "turn": {"id": "u", "status": "interrupted"}}));
        let news = |events: &[Event]| {
            events.iter().find_map(|event| match event {
                Event::Update(Update::ToolUpdate { id, status, task: Some(news), .. }) if id == "exec-3" => {
                    Some((status.clone(), news.id.clone(), news.kind.clone(), news.status.clone()))
                }
                _ => None,
            })
        };
        let background = Some("background".to_owned());
        assert_eq!(
            news(&ended),
            Some((Some("completed".to_owned()), Some("52941".to_owned()), background.clone(), "running".to_owned()))
        );
        assert!(matches!(ended.last(), Some(Event::TurnEnded { reason: StopReason::Cancelled })));
        let mut done = command;
        done["status"] = json!("completed");
        let later = reading.notification("item/completed", &json!({"threadId": "t", "item": done}));
        assert_eq!(news(&later), Some((None, Some("52941".to_owned()), background, "completed".to_owned())));
    }

    #[test]
    fn a_subagent_outliving_its_parents_turn_says_each_word_once() {
        let mut reading = Reading::default();
        reading.begin("t", "/work", "m");
        reading.notification("turn/started", &json!({"threadId": "t", "turn": {"id": "u"}}));
        let started = json!({"type": "subAgentActivity", "id": "call_1", "kind": "started", "agentThreadId": "c", "agentPath": "/root/scout"});
        reading.notification("item/started", &json!({"threadId": "t", "item": started}));
        let mut said =
            reading.notification("item/agentMessage/delta", &json!({"threadId": "c", "itemId": "msg", "delta": "Looking"}));
        reading.notification("turn/completed", &json!({"threadId": "t", "turn": {"id": "u", "status": "completed"}}));
        let message = json!({"type": "agentMessage", "id": "msg", "text": "Looking around"});
        said.extend(reading.notification("item/completed", &json!({"threadId": "c", "item": message})));
        let words: Vec<&str> = updates(&said)
            .into_iter()
            .filter_map(|update| match update {
                Update::Within { parent, update } if parent == "call_1" => match &**update {
                    Update::AgentText(text) => Some(text.as_str()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(words, ["Looking", " around"]);
    }

    #[test]
    fn a_command_a_cancel_ends_ends_with_its_turn_as_stopped() {
        let mut reading = Reading::default();
        reading.begin("t", "/work", "m");
        let command = json!({"type": "commandExecution", "id": "exec-4", "command": "/bin/bash -lc 'sleep 90'", "cwd": "/work",
            "processId": "6912", "status": "inProgress", "commandActions": [], "aggregatedOutput": null});
        reading.notification("turn/started", &json!({"threadId": "t", "turn": {"id": "u"}}));
        reading.notification("item/started", &json!({"threadId": "t", "item": command}));
        assert_eq!(reading.stop_running(), [("t".to_owned(), "exec-4".to_owned(), Some("6912".to_owned()))]);
        let ended =
            reading.notification("turn/completed", &json!({"threadId": "t", "turn": {"id": "u", "status": "interrupted"}}));
        let calls: Vec<&Update> = updates(&ended);
        assert!(
            matches!(calls.as_slice(), [Update::ToolUpdate { id, status: Some(status), task: None, .. }] if id == "exec-4" && status == "failed"),
            "stopped, not left in the background: {calls:#?}"
        );
        let mut done = command;
        done["status"] = json!("failed");
        assert!(reading.notification("item/completed", &json!({"threadId": "t", "item": done})).is_empty(), "it ended once");
        assert!(reading.stop_running().is_empty());
    }

    #[test]
    fn a_file_change_carries_its_paths_and_diff() {
        let mut reading = Reading::default();
        reading.begin("t", "/work", "m");
        let change = json!({"threadId": "t", "item": {"type": "fileChange", "id": "exec-2", "status": "inProgress",
            "changes": [{"path": "/work/src/a.rs", "kind": {"type": "update", "move_path": null}, "diff": "@@ -1 +1 @@\n-a\n+b\n"}]}});
        let events = reading.notification("item/started", &change);
        let [Event::Update(Update::ToolCall { title, kind, input, paths, .. })] = events.as_slice() else { panic!("{events:?}") };
        assert_eq!((title.as_str(), kind.as_str()), ("Edit src/a.rs", "edit"));
        assert_eq!(paths, &["/work/src/a.rs"]);
        assert_eq!(input.as_ref().and_then(|input| input.pointer("/changes/0/diff")), Some(&json!("@@ -1 +1 @@\n-a\n+b\n")));
        assert_eq!(reading.call_said("exec-2").map(|said| said.title), Some("Edit src/a.rs".to_owned()));
    }

    #[test]
    fn shells_are_unwrapped() {
        assert_eq!(shown_command("/bin/bash -lc ls"), "ls");
        assert_eq!(shown_command("/bin/bash -lc 'cargo test -p x'"), "cargo test -p x");
        assert_eq!(shown_command("bash -c \"echo hi\""), "echo hi");
        assert_eq!(shown_command("python3 -c 'print(1)'"), "python3 -c 'print(1)'");
    }
}
