//! Codex driven through its own JSON-RPC, `codex app-server` (ADR 0236).
//!
//! Silt opens one thread, or resumes the one it opened before, and speaks
//! for the person in it: each prompt is a turn, with the mode, model and
//! effort chosen, and what Codex says of the thread and of the subagents it
//! starts comes out as the same events the ACP host gives.

mod ask;
mod read;
mod settings;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::AsyncWrite;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::mpsc;

use crate::host::{Command, Event, HostError, Milestone, Shared, Start, StopReason};
use crate::jsonl::Writer;
use crate::prompt::{Accepts, Attachment};
use ask::{AskEvent, Waiting};
use read::Reading;
use settings::Choices;

/// What Codex takes in a prompt besides text: images, as data URLs. Other
/// files go as files.
const ACCEPTS: Accepts = Accepts { image: true, embedded: false };

/// How long Silt waits for Codex to let go of a thread it resumes with a
/// new config, in checks a tenth of a second apart.
const UNLOADING: usize = 50;

type Incoming = mpsc::UnboundedReceiver<Result<Option<Value>, HostError>>;

/// The session with the agent, until it ends or Silt stops it.
pub(crate) async fn serve(shared: Shared, stdin: ChildStdin, stdout: ChildStdout) -> Result<(), HostError> {
    let (lines, incoming) = mpsc::unbounded_channel();
    let mut reader = crate::jsonl::Reader::new(stdout);
    tokio::spawn(async move {
        loop {
            let line = reader.next().await;
            let end = !matches!(line, Ok(Some(_)));
            if lines.send(line).is_err() || end {
                break;
            }
        }
    });
    session(shared, Writer::new(stdin), incoming).await
}

/// The arguments the CLI starts with.
pub(crate) fn args(start: &Start) -> Vec<String> {
    let _ = start;
    vec!["app-server".to_owned()]
}

/// A safe id for a call Silt files work under: `[A-Za-z0-9_-]`, at most
/// 128 characters, not starting with `-`. Codex's ids mostly are already.
pub(super) fn call_id(id: &str) -> String {
    const LONGEST: usize = 128;
    let mut safe: String =
        id.chars().map(|char| if char.is_ascii_alphanumeric() || char == '_' || char == '-' { char } else { '_' }).collect();
    if safe.len() > LONGEST {
        safe = safe.split_off(safe.len() - LONGEST);
    }
    if safe.is_empty() {
        safe.push('m');
    } else if safe.starts_with('-') {
        safe.replace_range(..1, "m");
    }
    safe
}

/// How Silt tells the person to sign Codex in: its own `login`, in a
/// terminal, by a code to enter in a browser anywhere or by a browser here.
fn sign_in_methods(program: &str) -> Vec<crate::SignInMethod> {
    let method = |id: &str, name: &str, description: &str, args: &[&str]| crate::SignInMethod {
        id: id.to_owned(),
        name: name.to_owned(),
        description: Some(description.to_owned()),
        how: crate::SignInHow::Program {
            program: program.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: Vec::new(),
        },
    };
    vec![
        method(
            "chat-gpt-device-code",
            "ChatGPT (device code)",
            "Run `codex login --device-auth` in a terminal",
            &["login", "--device-auth"],
        ),
        method("chat-gpt", "ChatGPT", "Run `codex login` in a terminal", &["login"]),
    ]
}

/// The thread's config: the MCP servers Silt gives it, the context window
/// chosen, and no wait before Codex lets go of it, so it can be resumed
/// with a new config.
fn thread_config(start: &Start, context: Option<u64>) -> Value {
    let mut config = serde_json::Map::new();
    for (name, mcp) in start.servers() {
        let env: serde_json::Map<String, Value> =
            mcp.env.iter().map(|(name, value)| (name.clone(), Value::String(value.clone()))).collect();
        let server = json!({"command": mcp.command.to_string_lossy(), "args": mcp.args, "env": env});
        // Dotted keys add to the person's own servers rather than replace them.
        config.insert(format!("mcp_servers.{}", call_id(name)), server);
    }
    if let Some(context) = context {
        config.insert("model_context_window".to_owned(), json!(context));
    }
    config.insert("thread_unload_delay_secs".to_owned(), json!(0));
    Value::Object(config)
}

/// The input of a turn: the prompt's text, with text files written into
/// it, and its images as data URLs.
fn input_of(text: &str, attachments: &[Attachment]) -> Vec<Value> {
    use agent_client_protocol::v1::schema::ContentBlock;
    crate::prompt::blocks(text, attachments, ACCEPTS)
        .into_iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(json!({"type": "text", "text": text.text, "text_elements": []})),
            ContentBlock::Image(image) => {
                Some(json!({"type": "image", "url": format!("data:{};base64,{}", image.mime_type, image.data)}))
            }
            _ => None,
        })
        .collect()
}

/// An error Codex answered a request with.
#[derive(Debug, Clone)]
struct Refusal(Value);

impl Refusal {
    fn message(&self) -> String {
        self.0.get("message").and_then(Value::as_str).unwrap_or("the agent refused the request").to_owned()
    }

    /// Codex needs a sign-in first.
    fn signs_in(&self) -> bool {
        let info = self.0.pointer("/data/codexErrorInfo").and_then(Value::as_str);
        info == Some("unauthorized") || self.message().to_ascii_lowercase().contains("not logged in")
    }
}

/// The connection to Codex: what Silt writes, what Codex wrote, and what
/// Silt made of it so far.
struct Link<W> {
    writer: Writer<W>,
    incoming: Incoming,
    events: mpsc::UnboundedSender<Event>,
    next: u64,
    reading: Reading,
    /// Requests waiting on the person, by the id Silt gave them.
    waiting: HashMap<u64, Waiting>,
    asked: u64,
    /// Events held back while a steer is answered, so the steer is
    /// recorded before what the agent says after taking it.
    held: Option<Vec<Event>>,
}

impl<W: AsyncWrite + Unpin> Link<W> {
    fn tell(&mut self, events: impl IntoIterator<Item = Event>) {
        if let Some(held) = &mut self.held {
            held.extend(events);
            return;
        }
        for event in events {
            let _ = self.events.send(event);
        }
    }

    async fn notify(&mut self, method: &str) -> Result<(), HostError> {
        self.writer.send(&json!({"method": method})).await
    }

    /// Sends a request and waits for its answer, reading what else Codex
    /// says meanwhile.
    async fn call(&mut self, method: &str, params: Value) -> Result<Result<Value, Refusal>, HostError> {
        self.next += 1;
        let id = self.next;
        self.writer.send(&json!({"id": id, "method": method, "params": params})).await?;
        loop {
            let Some(message) = self.incoming.recv().await.transpose()?.flatten() else {
                return Err(HostError::Driver(format!("the agent ended before it answered {method}")));
            };
            if message.get("method").is_none() && message.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(match message.get("error") {
                    Some(error) => Err(Refusal(error.clone())),
                    None => Ok(message.get("result").cloned().unwrap_or_default()),
                });
            }
            self.read(message).await?;
        }
    }

    /// What Codex said that isn't the answer awaited.
    async fn read(&mut self, message: Value) -> Result<(), HostError> {
        let Some(method) = message.get("method").and_then(Value::as_str).map(str::to_owned) else {
            let id = message.get("id").cloned().unwrap_or_default();
            tracing::debug!(%id, "Codex answered a request no longer awaited");
            return Ok(());
        };
        let params = message.get("params").cloned().unwrap_or_default();
        let Some(rpc) = message.get("id").cloned() else {
            let events = self.reading.notification(&method, &params);
            self.tell(events);
            return Ok(());
        };
        self.asked += 1;
        let reading = &self.reading;
        match ask::asked(self.asked, rpc.clone(), &method, &params, |call| reading.call_said(call)) {
            Some((asked, waiting)) => {
                self.waiting.insert(self.asked, waiting);
                self.tell([match asked {
                    AskEvent::Permission(permission) => Event::Permission(permission),
                    AskEvent::Question(question) => Event::Question(question),
                }]);
                Ok(())
            }
            None => {
                let mut answer = match method.as_str() {
                    // An MCP server sending the person to a page Silt can't show.
                    "mcpServer/elicitation/request" => json!({"result": {"action": "decline", "content": null, "_meta": null}}),
                    _ => json!({"error": {"code": -32601, "message": format!("Silt doesn't serve {method}")}}),
                };
                answer["id"] = rpc;
                self.writer.send(&answer).await
            }
        }
    }

    async fn respond(&mut self, waiting: &Waiting, result: Value) -> Result<(), HostError> {
        self.writer.send(&json!({"id": waiting.rpc, "result": result})).await
    }

    /// Answers all that waits on the person as refused.
    async fn refuse_waiting(&mut self) -> Result<(), HostError> {
        let waiting: Vec<Waiting> = self.waiting.drain().map(|(_, waiting)| waiting).collect();
        for waiting in waiting {
            self.respond(&waiting, waiting.answer(None)).await?;
        }
        Ok(())
    }
}

async fn session<W: AsyncWrite + Unpin>(shared: Shared, writer: Writer<W>, incoming: Incoming) -> Result<(), HostError> {
    let Shared { start, events, commands } = shared;
    let mut link =
        Link { writer, incoming, events, next: 0, reading: Reading::default(), waiting: HashMap::new(), asked: 0, held: None };
    let refused = |refusal: Refusal| HostError::Driver(refusal.message());
    let client = json!({"name": crate::host::NAME, "title": "Silt", "version": env!("CARGO_PKG_VERSION")});
    let init = link
        .call("initialize", json!({"clientInfo": client, "capabilities": {"experimentalApi": true}}))
        .await?
        .map_err(refused)?;
    link.notify("initialized").await?;
    link.tell([Event::Milestone(Milestone::Initialized)]);
    let methods = sign_in_methods(&start.program);
    link.reading.sign_in.clone_from(&methods);
    if let Ok(account) = link.call("account/read", json!({"refreshToken": false})).await?
        && account.get("account").is_none_or(Value::is_null)
        && account.get("requiresOpenaiAuth").and_then(Value::as_bool) == Some(true)
    {
        link.tell([Event::SignIn(methods)]);
        return Ok(());
    }
    let Some(mut commands) = commands.lock().expect("lock").take() else {
        return Ok(());
    };
    let listed = link.call("model/list", json!({})).await?.unwrap_or_default();
    let cache = match init.get("codexHome").and_then(Value::as_str) {
        Some(home) => tokio::fs::read(std::path::Path::new(home).join("models_cache.json"))
            .await
            .ok()
            .and_then(|cache| serde_json::from_slice(&cache).ok())
            .unwrap_or_default(),
        None => Value::Null,
    };
    let models = settings::with_contexts(settings::models_of(&listed), &cache);
    let collaborates = link.call("collaborationMode/list", json!({})).await?.is_ok_and(|listed| {
        let modes = listed.get("data").and_then(Value::as_array);
        modes.is_some_and(|modes| modes.iter().any(|mode| mode.get("mode") == Some(&json!("plan"))))
    });
    let cwd = start.cwd.to_string_lossy().into_owned();
    let instructions = start.instructions.clone();
    let opening = |config: Value| {
        let mut params = json!({"cwd": cwd, "config": config});
        if let Some(instructions) = &instructions {
            params["developerInstructions"] = json!(instructions);
        }
        params
    };
    let resumed = match start.load.clone() {
        Some(thread) => {
            let mut params = opening(thread_config(&start, None));
            params["threadId"] = json!(thread);
            params["excludeTurns"] = json!(true);
            match link.call("thread/resume", params).await? {
                Ok(resumed) => Some(resumed),
                Err(refusal) if refusal.signs_in() => {
                    link.tell([Event::SignIn(methods)]);
                    return Ok(());
                }
                // A thread of another machine's Codex isn't here; the daemon primes a new one.
                Err(refusal) => {
                    tracing::info!(why = %refusal.message(), "Codex couldn't resume the thread; starting a new one");
                    None
                }
            }
        }
        None => None,
    };
    let loaded = resumed.is_some();
    let opened = match resumed {
        Some(resumed) => resumed,
        None => {
            let mut params = opening(thread_config(&start, None));
            params.as_object_mut().expect("an object").extend(settings::thread_mode(settings::START_MODE));
            match link.call("thread/start", params).await? {
                Ok(started) => started,
                Err(refusal) if refusal.signs_in() => {
                    link.tell([Event::SignIn(methods)]);
                    return Ok(());
                }
                Err(refusal) => return Err(refused(refusal)),
            }
        }
    };
    let thread = opened.pointer("/thread/id").and_then(Value::as_str).unwrap_or_default().to_owned();
    if thread.is_empty() {
        return Err(HostError::Driver("Codex opened a thread without an id".to_owned()));
    }
    let model = opened.get("model").and_then(Value::as_str).unwrap_or_default().to_owned();
    let effort = opened.get("reasoningEffort").and_then(Value::as_str);
    let mode = if loaded { settings::mode_of(&opened) } else { settings::START_MODE };
    let mut choices = Choices::new(models, &model, effort, mode, collaborates, None);
    link.reading.begin(&thread, &cwd, &model);
    link.tell([Event::Ready {
        session: thread.clone(),
        loaded,
        agent: "codex".to_owned(),
        modes: Some(choices.modes()),
        settings: choices.settings(),
        accepts: ACCEPTS,
        reports_work: true,
        steers: true,
    }]);
    loop {
        let command = tokio::select! {
            message = link.incoming.recv() => {
                match message.transpose()?.flatten() {
                    Some(message) => link.read(message).await?,
                    None => return Ok(()),
                }
                continue;
            }
            command = commands.recv() => command,
        };
        match command {
            None | Some(Command::Stop) => return Ok(()),
            Some(Command::Prompt { text, attachments }) => {
                if choices.context_changed() && link.reading.turn().is_none() && !link.reading.children_running() {
                    reopen(&mut link, &start, &opening, &mut choices).await?;
                }
                let mut params = json!({"threadId": thread, "input": input_of(&text, &attachments)});
                params.as_object_mut().expect("an object").extend(choices.turn());
                link.tell([Event::Milestone(Milestone::Prompted)]);
                match link.call("turn/start", params).await? {
                    Ok(started) => {
                        let turn = started.pointer("/turn/id").and_then(Value::as_str).unwrap_or_default().to_owned();
                        let events = link.reading.prompted(&turn);
                        link.tell(events);
                    }
                    Err(refusal) => {
                        let told = if refusal.signs_in() {
                            Event::SignIn(link.reading.sign_in.clone())
                        } else {
                            Event::Failed(Arc::new(HostError::Driver(refusal.message())))
                        };
                        link.tell([told, Event::TurnEnded { reason: StopReason::Error }]);
                    }
                }
            }
            Some(Command::Steer(text)) => {
                let Some(turn) = link.reading.turn().map(str::to_owned) else {
                    link.tell([Event::Steered { text, outcome: crate::Steered::PromptRequired }]);
                    continue;
                };
                let params = json!({"threadId": thread, "expectedTurnId": turn, "input": input_of(&text, &[])});
                link.held = Some(Vec::new());
                let answered = link.call("turn/steer", params).await;
                let held = link.held.take().unwrap_or_default();
                let outcome = match answered? {
                    Ok(_) => crate::Steered::Injected,
                    // The turn ended as the steer went.
                    Err(refusal) if refusal.message().contains("no active turn") || link.reading.turn().is_none() => {
                        crate::Steered::PromptRequired
                    }
                    Err(refusal) => crate::Steered::Error(refusal.message()),
                };
                link.tell([Event::Steered { text, outcome }]);
                link.tell(held);
            }
            Some(command @ (Command::Cancel | Command::Interrupt)) => {
                // As the ACP host does: nothing asked stays open once the turn ends,
                // as the daemon forgets it then.
                link.refuse_waiting().await?;
                // Taken before the interrupt, whose turn may end while it's answered.
                let stopping = if command == Command::Cancel { link.reading.stop_running() } else { Vec::new() };
                if let Some(turn) = link.reading.turn().map(str::to_owned)
                    && let Err(refusal) = link.call("turn/interrupt", json!({"threadId": thread, "turnId": turn})).await?
                {
                    tracing::debug!(why = %refusal.message(), "Codex didn't interrupt its turn");
                }
                // A subagent left running outlives its parent's turn; each is stopped by its own.
                if command == Command::Cancel {
                    for (child, turn) in link.reading.running_children() {
                        let _ = link.call("turn/interrupt", json!({"threadId": child, "turnId": turn})).await?;
                    }
                }
                end_commands(&mut link, &stopping).await?;
            }
            Some(Command::Answer { id, option }) => {
                if let Some(waiting) = link.waiting.remove(&id) {
                    link.respond(&waiting, waiting.answer(option.as_deref())).await?;
                }
            }
            Some(Command::AnswerQuestion { id, answers }) => {
                if let Some(waiting) = link.waiting.remove(&id) {
                    link.respond(&waiting, waiting.answer_form(answers)).await?;
                }
            }
            Some(Command::SetMode(mode)) => set(&mut link, &mut choices, settings::MODE, &mode),
            Some(Command::SetSetting { id, value }) => set(&mut link, &mut choices, &id, &value),
        }
    }
}

/// Picks `value` for the setting `id`, which Codex takes with the next turn.
fn set<W: AsyncWrite + Unpin>(link: &mut Link<W>, choices: &mut Choices, id: &str, value: &str) {
    let mode = choices.mode().to_owned();
    if let Err(why) = choices.set(id, value) {
        link.tell([Event::Refused(why)]);
        return;
    }
    if mode != choices.mode() {
        link.tell([Event::ModeChanged(choices.mode().to_owned())]);
    }
    if id == settings::MODEL {
        value.clone_into(&mut link.reading.model);
    }
    link.tell([Event::Settings(choices.settings())]);
}

/// Ends the commands a cancelled turn left running, each `(thread, call,
/// process)`: Codex keeps a command running past the turn it interrupts, as
/// a background terminal of its thread.
async fn end_commands<W: AsyncWrite + Unpin>(
    link: &mut Link<W>,
    stopping: &[(String, String, Option<String>)],
) -> Result<(), HostError> {
    let mut threads: Vec<&str> = stopping.iter().map(|(thread, _, _)| thread.as_str()).collect();
    threads.dedup();
    for thread in threads {
        let calls: Vec<&(String, String, Option<String>)> = stopping.iter().filter(|(of, _, _)| of == thread).collect();
        // The terminals Codex lists name the item each runs; the item's own
        // process id stands in where it lists none.
        let listed = link.call("thread/backgroundTerminals/list", json!({"threadId": thread})).await?;
        let terminals = listed.ok().and_then(|listed| listed.get("data").and_then(Value::as_array).cloned()).unwrap_or_default();
        let mut processes: Vec<String> = calls
            .iter()
            .filter_map(|(_, call, process)| {
                let listed = terminals
                    .iter()
                    .find(|terminal| terminal.get("itemId").and_then(Value::as_str).is_some_and(|item| call_id(item) == *call));
                listed.and_then(|terminal| terminal.get("processId")?.as_str().map(str::to_owned)).or_else(|| process.clone())
            })
            .collect();
        processes.dedup();
        for process in processes {
            let ended =
                link.call("thread/backgroundTerminals/terminate", json!({"threadId": thread, "processId": process})).await?;
            if let Err(refusal) = ended {
                tracing::warn!(%process, why = %refusal.message(), "Codex didn't end a command its cancelled turn left running");
            }
        }
    }
    Ok(())
}

/// Resumes the thread with the context window chosen: Codex reads a
/// thread's config as it loads it, so it lets go of it first.
async fn reopen<W: AsyncWrite + Unpin>(
    link: &mut Link<W>,
    start: &Start,
    opening: &impl Fn(Value) -> Value,
    choices: &mut Choices,
) -> Result<(), HostError> {
    let thread = link.reading.thread().to_owned();
    if let Err(refusal) = link.call("thread/unsubscribe", json!({"threadId": thread})).await? {
        link.tell([Event::Refused(format!("Codex kept the thread's context window: {}", refusal.message()))]);
        return Ok(());
    }
    let mut unloaded = false;
    for _ in 0..UNLOADING {
        let loaded = link.call("thread/loaded/list", json!({})).await?.unwrap_or_default();
        let ids = loaded.get("data").and_then(Value::as_array);
        if !ids.is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(thread.as_str()))) {
            unloaded = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let mut params = opening(thread_config(start, choices.context()));
    params["threadId"] = json!(thread);
    params["excludeTurns"] = json!(true);
    match link.call("thread/resume", params).await? {
        Ok(_) if unloaded => choices.context_applied(),
        Ok(_) => link.tell([Event::Refused(
            "Codex kept the thread's context window; it changes once nothing runs in the thread".to_owned(),
        )]),
        Err(refusal) => {
            return Err(HostError::Driver(format!("Codex couldn't take the thread up again: {}", refusal.message())));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
