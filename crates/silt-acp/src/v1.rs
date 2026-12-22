//! A session with an agent that speaks ACP v1, as Copilot does: a prompt's
//! turn ends when its request is answered.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AuthCapabilities, AuthenticateRequest, CancelNotification, ClientCapabilities, ClientSessionCapabilities, ContentBlock,
    CreateElicitationRequest, CreateElicitationResponse, ElicitationCapabilities, ElicitationFormCapabilities, EnvVariable,
    Implementation, InitializeRequest, LoadSessionRequest, McpServer, McpServerStdio, Meta, NewSessionRequest, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigId,
    SessionConfigValueId, SessionId, SessionModeId, SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
    SetSessionModeRequest, ToolCallContent,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client, ConnectTo, UntypedMessage};
use serde_json::Value;

use crate::copilot::SessionEvent;

use crate::host::{
    Changing, Command, Event, HostError, Located, Milestone, Permission, Question, Shared, StopReason, TaskNews, ToolImage,
    Update, answered, image_of, label,
};
use crate::modes::{commands_of, modes_of, settings_of, with_change};
use crate::prompt::{Accepts, blocks};
use crate::sign_in::{SignInHow, SignInMethod};

type Waiting = Arc<Mutex<HashMap<u64, Responder<RequestPermissionResponse>>>>;
/// What the agent did before its session was ready, held until it is.
type Early = Arc<Mutex<Option<Vec<Event>>>>;

fn pass(early: &Early, events: &tokio::sync::mpsc::UnboundedSender<Event>, followed: Vec<Event>) {
    match early.lock().expect("lock").as_mut() {
        Some(waiting) => waiting.extend(followed),
        None => {
            for event in followed {
                let _ = events.send(event);
            }
        }
    }
}
/// Questions waiting on the person, with which of their fields take several choices.
type Asking = Arc<Mutex<HashMap<u64, (Responder<CreateElicitationResponse>, HashMap<String, bool>)>>>;

/// What Silt says of itself in v1: what its v2 `initialize` says, as v1 has
/// it, so an agent that answers v2's with v1 is kept rather than started
/// again (see `Client::protocol_connector`).
pub(crate) fn initialize() -> Result<InitializeRequest, serde_json::Error> {
    // Silt shows a form of choices and text as a question; it has no browser to send the person to.
    let elicitation = ElicitationCapabilities::new().form(ElicitationFormCapabilities::new());
    // Every v2 client takes boolean settings; Silt leaves out any but choices.
    // It takes suggested prompts only over v2: the SDK reuses a connection
    // only when this says what v2's does as v1, which has no session
    // capabilities of its own to carry them.
    let session: ClientSessionCapabilities = serde_json::from_value(serde_json::json!({"configOptions": {"boolean": {}}}))?;
    // Silt runs an agent's terminal sign-in in a terminal of its own, shown on a card (ADR 0056).
    let capabilities =
        ClientCapabilities::new().elicitation(elicitation).session(session).auth(AuthCapabilities::new().terminal(true));
    Ok(InitializeRequest::new(ProtocolVersion::V1)
        .client_info(Implementation::new(crate::host::NAME, env!("CARGO_PKG_VERSION")))
        .client_capabilities(capabilities))
}

/// The ways to sign the agent in once it needs one. An agent that answered
/// Silt's v2 `initialize` in v1 may have read none of its v2 capabilities,
/// as Antigravity's `agy acp` and Claude's adapter 0.94 don't, and so listed
/// no method run in a terminal, which it lists only to a client that says it
/// runs them; such an agent is asked again with Silt's own v1 `initialize`.
async fn sign_in_methods(connection: &ConnectionTo<Agent>, listed: Vec<SignInMethod>) -> Vec<SignInMethod> {
    if listed.iter().any(|method| method.how != SignInHow::Agent) {
        return listed;
    }
    let Ok(request) = initialize() else {
        return listed;
    };
    match connection.send_request(request).block_task().await {
        Ok(again) => {
            let again = crate::sign_in::methods(&serde_json::to_value(&again.auth_methods).unwrap_or_default());
            let added: Vec<SignInMethod> =
                again.into_iter().filter(|method| listed.iter().all(|known| known.id != method.id)).collect();
            listed.into_iter().chain(added).collect()
        }
        Err(_) => listed,
    }
}

pub(crate) struct V1(pub(crate) Shared);

impl ConnectTo<Agent> for V1 {
    async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), agent_client_protocol::Error> {
        let Shared { start, events, commands } = self.0;
        let replaying = Arc::new(AtomicBool::new(false));
        let waiting: Waiting = Arc::default();
        let asking: Asking = Arc::default();
        let next_id = Arc::new(AtomicU64::new(1));
        let question_ids = next_id.clone();
        let questioned = events.clone();
        let held = asking.clone();
        let mcp_servers: Vec<McpServer> = start
            .servers()
            .map(|(name, mcp)| {
                let env = mcp.env.iter().map(|(name, value)| EnvVariable::new(name, value)).collect();
                McpServer::Stdio(McpServerStdio::new(name, mcp.command.clone()).args(mcp.args.clone()).env(env))
            })
            .collect();

        let updates = events.clone();
        let quiet = replaying.clone();
        let asked = events.clone();
        let parked = waiting.clone();
        let following: Arc<Mutex<Following>> = Arc::default();
        let located: Arc<Located> = Arc::default();
        let locating = located.clone();
        // An update can come before the session's answer is read, as Copilot
        // sends its commands once the session is open; it waits for Ready.
        let early: Early = Arc::new(Mutex::new(Some(Vec::new())));
        let held_back = early.clone();
        let (told, told_quiet, told_following, told_held_back) =
            (events.clone(), replaying.clone(), following.clone(), early.clone());
        Client
            .v1()
            .name(crate::host::NAME)
            .on_receive_notification(
                async move |notification: SessionNotification, _connection| {
                    note_locations(&locating, &notification.update);
                    let exited = shell_exit_of(&notification.update);
                    if !quiet.load(Ordering::SeqCst)
                        && let Some((agent, event)) = event_of(notification.update)
                    {
                        let mut following = following.lock().expect("lock");
                        let mut followed = match exited {
                            Some((shell, code)) => following.shell_ended(&shell, code),
                            None => Vec::new(),
                        };
                        followed.extend(following.follow(agent, event));
                        pass(&held_back, &updates, followed);
                    }
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_notification(
                async move |notification: UntypedMessage, _connection| {
                    if notification.method == crate::copilot::EVENTS_METHOD
                        && !told_quiet.load(Ordering::SeqCst)
                        && let Some(event) = crate::copilot::session_event(&notification.params)
                    {
                        let followed = told_following.lock().expect("lock").told(event);
                        pass(&told_held_back, &told, followed);
                    }
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest, responder, _connection| {
                    let id = next_id.fetch_add(1, Ordering::SeqCst);
                    let options =
                        request.options.iter().map(|option| (option.option_id.to_string(), option.name.clone())).collect();
                    let option_kinds =
                        request.options.iter().map(|option| (option.option_id.to_string(), label(&option.kind))).collect();
                    let title = request.tool_call.fields.title.clone().unwrap_or_else(|| "a tool call".to_owned());
                    let tool_kind = request.tool_call.fields.kind.as_ref().map(label);
                    let tool_call_id = request.tool_call.tool_call_id.to_string();
                    let asked_about = request.tool_call.fields.locations.iter().flatten().map(|at| at.path.clone()).collect();
                    let locations = located.take(&tool_call_id, asked_about);
                    parked.lock().expect("lock").insert(id, responder);
                    let permission = Permission { id, title, options, tool_kind, tool_call_id, option_kinds, locations };
                    let _ = asked.send(Event::Permission(permission));
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: CreateElicitationRequest, responder, _connection| {
                    let id = question_ids.fetch_add(1, Ordering::SeqCst);
                    let raw = serde_json::to_value(&request).unwrap_or_default();
                    match Question::of(id, &raw) {
                        Some(question) => {
                            let multi = question.fields.iter().map(|field| (field.key.clone(), field.multi)).collect();
                            held.lock().expect("lock").insert(id, (responder, multi));
                            let _ = questioned.send(Event::Question(question));
                        }
                        None => responder.respond(answered(None, &HashMap::new()))?,
                    }
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async move |connection: ConnectionTo<Agent>| {
                let request = initialize().map_err(agent_client_protocol::Error::into_internal_error)?;
                let mut init = connection.send_request(request).block_task().await?;
                // Copilot read no capabilities from the v2 `initialize` this connection began with.
                if crate::copilot::is_copilot(&init)
                    && let Ok(request) = crate::copilot::initialize()
                    && let Ok(again) = connection.send_request(request).block_task().await
                {
                    init = again;
                }
                let _ = events.send(Event::Milestone(Milestone::Initialized));
                let steers = crate::steering::supported(init.meta.as_ref());
                let Some(mut commands) = commands.lock().expect("lock").take() else {
                    return Ok(());
                };
                let agent = init.agent_info.as_ref().map_or_else(|| start.program.clone(), |info| info.name.clone());
                let methods = crate::sign_in::methods(&serde_json::to_value(&init.auth_methods).unwrap_or_default());
                if let Some(method) = start.sign_in_first.clone()
                    && let Err(error) = connection.send_request(AuthenticateRequest::new(method)).block_task().await
                {
                    if crate::sign_in::needed(&error) {
                        let _ = events.send(Event::SignIn(sign_in_methods(&connection, methods).await));
                        return Ok(());
                    }
                    return Err(error);
                }
                let takes = &init.agent_capabilities.prompt_capabilities;
                let accepts = Accepts { image: takes.image, embedded: takes.embedded_context };
                let loaded = match start.load.clone().filter(|_| init.agent_capabilities.load_session) {
                    Some(id) => {
                        replaying.store(true, Ordering::SeqCst);
                        let loaded = connection
                            .send_request(
                                LoadSessionRequest::new(SessionId::new(id.clone()), start.cwd.clone())
                                    .mcp_servers(mcp_servers.clone())
                                    .meta(crate::session_meta(&start)),
                            )
                            .block_task()
                            .await;
                        replaying.store(false, Ordering::SeqCst);
                        match loaded {
                            Err(error) if crate::sign_in::needed(&error) => {
                                let _ = events.send(Event::SignIn(sign_in_methods(&connection, methods).await));
                                return Ok(());
                            }
                            // A session made on another machine can't be loaded
                            // here; the daemon primes a new one instead.
                            loaded => loaded.ok().map(|response| (id, response.modes, response.config_options)),
                        }
                    }
                    None => None,
                };
                let session: SessionId = match loaded {
                    Some((id, modes, options)) => {
                        let _ = events.send(Event::Ready {
                            session: id.clone(),
                            loaded: true,
                            agent,
                            modes: modes_of(modes),
                            settings: settings_of(options.unwrap_or_default()),
                            accepts,
                            reports_work: false,
                            steers,
                        });
                        SessionId::new(id)
                    }
                    None => {
                        let created = match connection
                            .send_request(
                                NewSessionRequest::new(start.cwd.clone())
                                    .mcp_servers(mcp_servers.clone())
                                    .meta(crate::session_meta(&start)),
                            )
                            .block_task()
                            .await
                        {
                            Err(error) if crate::sign_in::needed(&error) => {
                                let _ = events.send(Event::SignIn(sign_in_methods(&connection, methods).await));
                                return Ok(());
                            }
                            created => created?,
                        };
                        let _ = events.send(Event::Ready {
                            session: created.session_id.to_string(),
                            loaded: false,
                            agent,
                            modes: modes_of(created.modes),
                            settings: settings_of(created.config_options.unwrap_or_default()),
                            accepts,
                            reports_work: false,
                            steers,
                        });
                        created.session_id
                    }
                };
                for event in early.lock().expect("lock").take().unwrap_or_default() {
                    let _ = events.send(event);
                }
                let mut changing = Changing::default();
                while let Some(command) = commands.recv().await {
                    match command {
                        Command::Prompt { text, attachments } => {
                            changing.settled().await;
                            let request = PromptRequest::new(session.clone(), blocks(&text, &attachments, accepts));
                            let ended = events.clone();
                            let methods = methods.clone();
                            let asking = connection.clone();
                            let _ = events.send(Event::Milestone(Milestone::Prompted));
                            // Sent here rather than in the task, so a mode set
                            // just before reaches the agent first.
                            let sent = connection.send_request(request);
                            connection.spawn(async move {
                                match sent.block_task().await {
                                    Ok(response) => {
                                        let counts = response.usage.as_ref().map(|usage| crate::turn_usage::Counts {
                                            input: usage.input_tokens,
                                            output: usage.output_tokens,
                                            cache_read: usage.cached_read_tokens,
                                            cache_write: usage.cached_write_tokens,
                                            reasoning: usage.thought_tokens,
                                        });
                                        if let Some(used) = crate::turn_usage::event(counts, response.meta.as_ref()) {
                                            let _ = ended.send(used);
                                        }
                                        let _ = ended.send(Event::TurnEnded { reason: stop_reason(response.stop_reason) });
                                    }
                                    Err(error) if crate::sign_in::needed(&error) => {
                                        let _ = ended.send(Event::SignIn(sign_in_methods(&asking, methods).await));
                                        let _ = ended.send(Event::TurnEnded { reason: StopReason::Error });
                                    }
                                    Err(error) => {
                                        let _ = ended.send(Event::Failed(Arc::new(HostError::Protocol(error))));
                                        let _ = ended.send(Event::TurnEnded { reason: StopReason::Error });
                                    }
                                }
                                Ok(())
                            })?;
                        }
                        Command::Cancel | Command::Interrupt => {
                            connection.send_notification(CancelNotification::new(session.clone()))?;
                            // The protocol asks clients to answer every pending
                            // permission request once they cancel.
                            let parked: Vec<_> = waiting.lock().expect("lock").drain().map(|(_, responder)| responder).collect();
                            for responder in parked {
                                responder.respond(RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled))?;
                            }
                            let asked: Vec<_> =
                                asking.lock().expect("lock").drain().map(|(_, (responder, _))| responder).collect();
                            for responder in asked {
                                responder.respond(
                                    serde_json::from_value(serde_json::json!({"action": "cancel"})).expect("a cancel action"),
                                )?;
                            }
                        }
                        Command::Steer(text) => {
                            let request = crate::steering::request(&session.to_string(), &text)?;
                            let told = events.clone();
                            // Ordered: the dispatch loop holds what the agent says
                            // after its answer until the outcome is sent, so the
                            // steer is recorded before the reply to it.
                            connection.send_request(request).on_receiving_result(async move |answer| {
                                let _ = told.send(Event::Steered { text, outcome: crate::steering::outcome(answer) });
                                Ok(())
                            })?;
                        }
                        Command::Answer { id, option } => {
                            let responder = waiting.lock().expect("lock").remove(&id);
                            if let Some(responder) = responder {
                                let outcome = match option {
                                    Some(option) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option)),
                                    None => RequestPermissionOutcome::Cancelled,
                                };
                                responder.respond(RequestPermissionResponse::new(outcome))?;
                            }
                        }
                        Command::AnswerQuestion { id, answers } => {
                            let held = asking.lock().expect("lock").remove(&id);
                            if let Some((responder, multi)) = held {
                                responder.respond(answered(answers, &multi))?;
                            }
                        }
                        Command::SetMode(mode) => {
                            let request = SetSessionModeRequest::new(session.clone(), SessionModeId::new(mode.clone()));
                            let told = events.clone();
                            let answered = changing.asked();
                            let sent = connection.send_request(request);
                            connection.spawn(async move {
                                let event = match sent.block_task().await {
                                    Ok(_) => Event::ModeChanged(mode),
                                    Err(error) => Event::Refused(format!("the agent kept its mode: {error}")),
                                };
                                let _ = told.send(event);
                                drop(answered);
                                Ok(())
                            })?;
                        }
                        Command::SetSetting { id, value } => {
                            let request = SetSessionConfigOptionRequest::new(
                                session.clone(),
                                SessionConfigId::new(id.clone()),
                                SessionConfigValueId::new(value.clone()),
                            );
                            let told = events.clone();
                            let answered = changing.asked();
                            let sent = connection.send_request(request);
                            connection.spawn(async move {
                                let event = match sent.block_task().await {
                                    Ok(response) => {
                                        Event::Settings(with_change(settings_of(response.config_options), &id, &value))
                                    }
                                    Err(error) => Event::Refused(format!("the agent kept its setting: {error}")),
                                };
                                let _ = told.send(event);
                                drop(answered);
                                Ok(())
                            })?;
                        }
                        Command::Stop => break,
                    }
                }
                Ok(())
            })
            .await
    }
}

fn stop_reason(reason: agent_client_protocol::v1::schema::StopReason) -> StopReason {
    use agent_client_protocol::v1::schema::StopReason as Acp;
    match reason {
        Acp::EndTurn => StopReason::EndTurn,
        Acp::MaxTokens => StopReason::MaxTokens,
        Acp::MaxTurnRequests => StopReason::MaxTurnRequests,
        Acp::Refusal => StopReason::Refusal,
        Acp::Cancelled => StopReason::Cancelled,
        other => StopReason::Other(label(&other)),
    }
}

fn text_of(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(text) => text.text.clone(),
        _ => String::new(),
    }
}

fn tool_output(content: &[ToolCallContent]) -> Option<String> {
    let text: Vec<String> = content
        .iter()
        .map(|item| match item {
            ToolCallContent::Content(content) => text_of(&content.content),
            ToolCallContent::Diff(diff) => format!("edited {}", diff.path.display()),
            _ => String::new(),
        })
        .filter(|text| !text.is_empty())
        .collect();
    (!text.is_empty()).then(|| text.join("\n"))
}

/// The images among a call's content, with ones whose base64 doesn't
/// decode left out.
fn tool_images(content: &[ToolCallContent]) -> Vec<ToolImage> {
    content
        .iter()
        .filter_map(|item| match item {
            ToolCallContent::Content(content) => match &content.content {
                ContentBlock::Image(image) => image_of(&image.mime_type, &image.data),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The event an update is, and the subagent it is tagged with, as Copilot
/// tags its subagents' tool calls with `_meta["github.com/copilot"].agentId`.
fn event_of(update: SessionUpdate) -> Option<(Option<String>, Event)> {
    let meta = match &update {
        SessionUpdate::ToolCall(call) => call.meta.as_ref(),
        SessionUpdate::ToolCallUpdate(update) => update.meta.as_ref(),
        SessionUpdate::AgentMessageChunk(chunk) | SessionUpdate::AgentThoughtChunk(chunk) => chunk.meta.as_ref(),
        _ => None,
    };
    let agent = meta.and_then(|meta| meta.get("github.com/copilot")?.get("agentId")?.as_str().map(str::to_owned));
    let event = match update {
        SessionUpdate::CurrentModeUpdate(update) => Event::ModeChanged(update.current_mode_id.0.to_string()),
        SessionUpdate::ConfigOptionUpdate(update) => Event::Settings(settings_of(update.config_options)),
        SessionUpdate::AvailableCommandsUpdate(update) => Event::Commands(commands_of(update.available_commands)),
        SessionUpdate::UsageUpdate(update) => {
            Event::Context { used: update.used, size: update.size, speed: crate::host::speed_of(update.meta.as_ref()) }
        }
        update => Event::Update(simplify(update)?),
    };
    Some((agent, event))
}

/// The shell a tool call's update says exited, as Copilot's shell tools
/// give it beside their words.
fn shell_exit_of(update: &SessionUpdate) -> Option<(String, Option<i64>)> {
    match update {
        SessionUpdate::ToolCallUpdate(update) => crate::copilot::shell_exit(update.fields.raw_output.as_ref()),
        _ => None,
    }
}

/// Work an agent on v1 names in its own words or in events of its own, as
/// Copilot does: the subagents it starts and the shells it leaves running.
#[derive(Debug, Default)]
struct Following {
    /// What each call announced is: its kind, and the shell its input
    /// names, such as a read of one's output.
    calls: HashMap<String, Call>,
    /// The call that started each detached shell, by the shell's id.
    detached: HashMap<String, String>,
    /// Shells whose end was told without an exit code, which a read of
    /// them gives, by the call that started each.
    unread: HashMap<String, String>,
    /// Subagent calls still running, oldest first.
    subagents: Vec<Subagent>,
    /// The calls of subagents that ended, which a message may wake.
    idle: HashMap<String, Ended>,
}

/// A subagent that ended: the call of the subagent that started it, if one
/// did, and the id its updates were tagged with.
#[derive(Debug, Default)]
struct Ended {
    parent: Option<String>,
    agent: Option<String>,
}

#[derive(Debug)]
struct Call {
    kind: String,
    shell: Option<String>,
}

impl Call {
    /// Whether the call is a shell command of its own, whose output may say
    /// it left one running: not a read of a file that quotes those words.
    fn runs_shell(&self) -> bool {
        self.kind == "execute"
    }

    /// Whether its output may tell how `shell` ended.
    fn tells_of(&self, shell: &str) -> bool {
        self.runs_shell() || self.shell.as_deref() == Some(shell)
    }
}

#[derive(Debug)]
struct Subagent {
    call: String,
    /// The id its updates are tagged with, once one is.
    agent: Option<String>,
    /// The agent waits for it, so whatever it says meanwhile is the subagent's.
    waited: bool,
    /// A session event said it started, so one says when it ends.
    announced: bool,
    /// The call of the subagent that started it, when a subagent did rather
    /// than the agent itself: its news goes inside that call.
    parent: Option<String>,
}

impl Subagent {
    /// Whether its call's answer is its end: not for one in the background
    /// whose end an event tells, as its call is answered as it starts.
    fn ends_with_its_call(&self) -> bool {
        self.waited || !self.announced
    }
}

impl Following {
    /// What a session event of Copilot's tells of the work followed.
    fn told(&mut self, event: SessionEvent) -> Vec<Event> {
        match event {
            SessionEvent::SubagentStarted { agent, call } => {
                if let Some(subagent) = self.subagents.iter_mut().find(|subagent| subagent.call == call) {
                    subagent.agent = Some(agent);
                    subagent.announced = true;
                    return Vec::new();
                }
                let Some(Ended { parent, .. }) = self.idle.remove(&call) else {
                    return Vec::new();
                };
                let started = inside(parent.as_deref(), news(&call, &call, "subagent", "running"));
                self.subagents.push(Subagent { call, agent: Some(agent), waited: false, announced: true, parent });
                vec![started]
            }
            SessionEvent::SubagentEnded { call, status } => {
                let Some(at) = self.subagents.iter().position(|subagent| subagent.call == call) else {
                    return Vec::new();
                };
                let ended = self.subagents.remove(at);
                let news = inside(ended.parent.as_deref(), news(&call, &call, "subagent", status));
                self.idle.insert(call, Ended { parent: ended.parent, agent: ended.agent });
                vec![news]
            }
            SessionEvent::SubagentIdle { agent } => {
                let Some(at) = self.subagents.iter().position(|subagent| subagent.agent.as_deref() == Some(&agent)) else {
                    return Vec::new();
                };
                let ended = self.subagents.remove(at);
                let news = inside(ended.parent.as_deref(), news(&ended.call, &ended.call, "subagent", "completed"));
                self.idle.insert(ended.call, Ended { parent: ended.parent, agent: ended.agent });
                vec![news]
            }
            SessionEvent::ShellEnded { shell, code } => self.shell_ended(&shell, code),
            SessionEvent::Idle => vec![Event::Settled],
        }
    }

    /// News that the shell `shell` ended, if it is one followed: as its
    /// exit code says, and as done where none is given, until one is.
    fn shell_ended(&mut self, shell: &str, code: Option<i64>) -> Vec<Event> {
        if let Some(call) = self.detached.remove(shell) {
            if code.is_none() {
                self.unread.insert(shell.to_owned(), call.clone());
            }
            let status = if code.is_none_or(|code| code == 0) { "completed" } else { "failed" };
            return vec![news(&call, shell, "background", status)];
        }
        if code.is_none() {
            return Vec::new();
        }
        match self.unread.remove(shell) {
            Some(call) if code != Some(0) => vec![news(&call, shell, "background", "failed")],
            _ => Vec::new(),
        }
    }

    fn follow(&mut self, agent: Option<String>, event: Event) -> Vec<Event> {
        if let Some(agent) = agent {
            // The first update of a subagent comes after the call that started it.
            let mut woken = Vec::new();
            let subagent = match self.subagents.iter().position(|subagent| subagent.agent.as_deref() == Some(&agent)) {
                Some(at) => Some(at),
                // A message woke a subagent that ended: Copilot tells no start
                // of the run, only its updates, tagged as before.
                None => {
                    match self.idle.iter().find(|(_, ended)| ended.agent.as_deref() == Some(&agent)).map(|(call, _)| call.clone())
                    {
                        Some(call) => {
                            let ended = self.idle.remove(&call).unwrap_or_default();
                            woken.push(inside(ended.parent.as_deref(), news(&call, &call, "subagent", "running")));
                            self.subagents.push(Subagent {
                                call,
                                agent: Some(agent.clone()),
                                waited: false,
                                announced: true,
                                parent: ended.parent,
                            });
                            Some(self.subagents.len() - 1)
                        }
                        None => self.subagents.iter().position(|subagent| subagent.agent.is_none()),
                    }
                }
            };
            let Some(at) = subagent else { return vec![event] };
            self.subagents[at].agent = Some(agent);
            let parent = self.subagents[at].call.clone();
            // A subagent may start subagents of its own: their work goes
            // inside the call that started them, within their parent's.
            let mut events = woken;
            events.push(within(&parent, event.clone()));
            if let Some(nested) = started_subagent(&event) {
                let (call, waited) = nested;
                events.push(within(&parent, news(&call, &call, "subagent", "running")));
                self.subagents.push(Subagent { call, agent: None, waited, announced: false, parent: Some(parent) });
            } else if let Some((call, status)) = ended_call(&event)
                && let Some(at) = self.subagents.iter().position(|subagent| subagent.call == call && subagent.parent.is_some())
                && self.subagents[at].ends_with_its_call()
            {
                self.subagents.remove(at);
                events.push(within(&parent, news(&call, &call, "subagent", &status)));
                self.idle.insert(call, Ended { parent: Some(parent), agent: None });
            }
            return events;
        }
        if let Some((call, waited)) = started_subagent(&event) {
            let started = news(&call, &call, "subagent", "running");
            self.subagents.push(Subagent { call, agent: None, waited, announced: false, parent: None });
            return vec![event, started];
        }
        match &event {
            // The agent waits on a subagent it started itself, not on one a
            // subagent started.
            Event::Update(Update::AgentText(_) | Update::Thought(_)) => {
                match self.subagents.iter().rev().find(|subagent| subagent.waited && subagent.parent.is_none()) {
                    Some(subagent) => vec![within(&subagent.call, event)],
                    None => vec![event],
                }
            }
            Event::Update(Update::ToolUpdate { id, status: Some(status), task: None, .. })
                if matches!(status.as_str(), "completed" | "failed")
                    && self
                        .subagents
                        .iter()
                        .any(|subagent| subagent.call == *id && subagent.parent.is_none() && subagent.ends_with_its_call()) =>
            {
                let agent =
                    self.subagents.iter().find(|subagent| subagent.call == *id).and_then(|subagent| subagent.agent.clone());
                self.subagents.retain(|subagent| subagent.call != *id);
                let ended = news(id, id, "subagent", status);
                self.idle.insert(id.clone(), Ended { parent: None, agent });
                vec![event, ended]
            }
            _ => self.follow_detached(event),
        }
    }

    /// News of shells an agent left running: "<command started in detached
    /// background with shellId: 0>", "<command started in background
    /// with shellId: 0>" for an async one, or "<command with shellId: 0
    /// moved to background for a new user message. …>" for one a steer took
    /// the turn from, and, when it reads one that ended, "<detached command
    /// with shellId: 0 completed with exit code 0>", "<shellId: 0 completed
    /// with exit code 0>" or "<command with id: 0 exited with exit code 0>",
    /// or "<command with id: 0 stopped>" when it ends one. The news of its
    /// end is the call's that started it.
    fn follow_detached(&mut self, mut event: Event) -> Vec<Event> {
        if let Event::Update(Update::ToolCall { id, kind, input, .. }) = &event {
            let shell = input.as_ref().and_then(|input| input.get("shellId")?.as_str().map(str::to_owned));
            self.calls.insert(id.clone(), Call { kind: kind.clone(), shell });
        }
        let Event::Update(Update::ToolUpdate { id, status: Some(status), output: Some(output), task, .. }) = &mut event else {
            return vec![event];
        };
        if status != "completed" || task.is_some() {
            return vec![event];
        }
        // A call announced as anything else, such as a file read, only
        // quotes these words; one never announced is taken at its word.
        let call = self.calls.remove(id.as_str());
        let starts = call.as_ref().is_none_or(Call::runs_shell);
        let tells = |shell: &String| call.as_ref().is_none_or(|call| call.tells_of(shell));
        if let Some(shell) = shell_id(output, "started in detached background with shellId: ")
            .or_else(|| shell_id(output, "<command started in background with shellId: "))
            .or_else(|| shell_id(output, "<command with shellId: ").filter(|_| output.contains(" moved to background")))
            .filter(|_| starts)
        {
            self.unread.remove(&shell);
            self.detached.insert(shell.clone(), id.clone());
            *task =
                Some(Box::new(TaskNews { id: Some(shell), kind: Some("background".to_owned()), status: "running".to_owned() }));
            return vec![event];
        }
        // Ended by the agent: "<command with id: 0 stopped>".
        if let Some(shell) =
            shell_id(output, "<command with id: ").filter(|shell| output.contains(&format!("id: {shell} stopped>")))
            && tells(&shell)
            && let Some(call) = self.detached.remove(&shell)
        {
            return vec![news(&call, &shell, "background", "stopped"), event];
        }
        let Some(shell) = shell_id(output, "detached command with shellId: ")
            .or_else(|| {
                shell_id(output, "<shellId: ").filter(|shell| output.contains(&format!("<shellId: {shell} completed with")))
            })
            .or_else(|| {
                shell_id(output, "<command with id: ").filter(|shell| output.contains(&format!("id: {shell} exited with")))
            })
            .filter(|shell| tells(shell))
        else {
            return vec![event];
        };
        let code = output
            .split_once(" with exit code ")
            .and_then(|(_, code)| code.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
        // An end that names no code it can be read from didn't go well.
        let mut ended = self.shell_ended(&shell, Some(code.unwrap_or(1)));
        ended.push(event);
        ended
    }
}

/// The subagent a call starts, and whether the caller waits for it, when
/// `event` announces such a call.
fn started_subagent(event: &Event) -> Option<(String, bool)> {
    match event {
        Event::Update(Update::ToolCall { id, input: Some(input), .. }) if input.get("agent_type").is_some() => {
            Some((id.clone(), input.get("mode").and_then(Value::as_str) != Some("background")))
        }
        _ => None,
    }
}

/// The call `event` says ended, and how.
fn ended_call(event: &Event) -> Option<(String, String)> {
    match event {
        Event::Update(Update::ToolUpdate { id, status: Some(status), task: None, .. })
            if matches!(status.as_str(), "completed" | "failed") =>
        {
            Some((id.clone(), status.clone()))
        }
        _ => None,
    }
}

/// `event`, inside the call `call` when there is one.
fn inside(call: Option<&str>, event: Event) -> Event {
    match call {
        Some(call) => within(call, event),
        None => event,
    }
}

/// `event` as what the subagent the call `call` started did.
fn within(call: &str, event: Event) -> Event {
    match event {
        Event::Update(update) => Event::Update(Update::Within { parent: call.to_owned(), update: Box::new(update) }),
        other => other,
    }
}

/// News of work the call `call` left running beside the turn.
fn news(call: &str, task: &str, kind: &str, status: &str) -> Event {
    let news = TaskNews { id: Some(task.to_owned()), kind: Some(kind.to_owned()), status: status.to_owned() };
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

/// The shell id `output` names right after `before`.
fn shell_id(output: &str, before: &str) -> Option<String> {
    let (_, rest) = output.split_once(before)?;
    let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (!id.is_empty()).then_some(id)
}

/// Claude's adapter says in `_meta.claudeCode` which subagent call an
/// update is inside, as `parentToolUseId`.
fn parent_of(meta: Option<&Meta>) -> Option<String> {
    meta?.get("claudeCode")?.get("parentToolUseId")?.as_str().map(str::to_owned)
}

/// What a call's update says it left running or saw end: Claude's adapter
/// passes the tool's structured result as `_meta.claudeCode.toolResponse`,
/// naming the subagent (`agentId`) or background command
/// (`backgroundTaskId`) it started or the finished subagent `SendMessage`
/// set running again (`resumedAgentId`), and the exit of a background command as
/// `_meta.terminal_exit` once it ends. Claude Code gives that no exit code:
/// the command ran its course.
fn task_of(meta: Option<&Meta>) -> Option<TaskNews> {
    let meta = meta?;
    let response = meta.get("claudeCode").and_then(|claude| claude.get("toolResponse"));
    let field = |key: &str| response.and_then(|response| response.get(key)).and_then(Value::as_str).map(str::to_owned);
    if let Some(agent) = field("agentId").or_else(|| field("resumedAgentId")) {
        let status = match field("status").as_deref() {
            None | Some("async_launched") => "running".to_owned(),
            Some(status) => status.to_owned(),
        };
        return Some(TaskNews { id: Some(agent), kind: Some("subagent".into()), status });
    }
    if let Some(background) = field("backgroundTaskId") {
        return Some(TaskNews { id: Some(background), kind: Some("background".into()), status: "running".into() });
    }
    let exit = meta.get("terminal_exit")?;
    let code = exit.get("exit_code").and_then(Value::as_i64);
    let status = if code.is_none_or(|code| code == 0) { "completed" } else { "failed" };
    Some(TaskNews { id: None, kind: None, status: status.to_owned() })
}

fn simplify(update: SessionUpdate) -> Option<Update> {
    let parent = match &update {
        SessionUpdate::AgentMessageChunk(chunk) | SessionUpdate::AgentThoughtChunk(chunk) => parent_of(chunk.meta.as_ref()),
        SessionUpdate::ToolCall(call) => parent_of(call.meta.as_ref()),
        SessionUpdate::ToolCallUpdate(update) => parent_of(update.meta.as_ref()),
        _ => None,
    };
    let simple = simplify_own(update)?;
    Some(match parent {
        Some(parent) => Update::Within { parent, update: Box::new(simple) },
        None => simple,
    })
}

/// Notes the files a tool call's update names, for a permission request
/// that doesn't repeat them.
fn note_locations(located: &Located, update: &SessionUpdate) {
    let paths = |locations: &[agent_client_protocol::v1::schema::ToolCallLocation]| {
        locations.iter().map(|at| at.path.clone()).collect::<Vec<_>>()
    };
    match update {
        SessionUpdate::ToolCall(call) => {
            located.note(&call.tool_call_id.to_string(), Some(paths(&call.locations)), ended(Some(&call.status)));
        }
        SessionUpdate::ToolCallUpdate(update) => located.note(
            &update.tool_call_id.to_string(),
            update.fields.locations.as_deref().map(paths),
            ended(update.fields.status.as_ref()),
        ),
        _ => {}
    }
}

fn ended(status: Option<&agent_client_protocol::v1::schema::ToolCallStatus>) -> bool {
    use agent_client_protocol::v1::schema::ToolCallStatus;
    matches!(status, Some(ToolCallStatus::Completed | ToolCallStatus::Failed))
}

fn simplify_own(update: SessionUpdate) -> Option<Update> {
    Some(match update {
        SessionUpdate::UserMessageChunk(chunk) => Update::UserText(text_of(&chunk.content)),
        SessionUpdate::AgentMessageChunk(chunk) => Update::AgentText(text_of(&chunk.content)),
        SessionUpdate::AgentThoughtChunk(chunk) => Update::Thought(text_of(&chunk.content)),
        SessionUpdate::ToolCall(call) => Update::ToolCall {
            id: call.tool_call_id.to_string(),
            title: call.title,
            kind: label(&call.kind),
            input: call.raw_input,
            paths: call.locations.iter().map(|at| at.path.display().to_string()).collect(),
        },
        SessionUpdate::ToolCallUpdate(update) => Update::ToolUpdate {
            task: task_of(update.meta.as_ref()).map(Box::new),
            images: update.fields.content.as_deref().map(tool_images).unwrap_or_default(),
            id: update.tool_call_id.to_string(),
            status: update.fields.status.as_ref().map(label),
            output: update.fields.content.as_deref().and_then(tool_output).or_else(|| {
                update.fields.raw_output.as_ref().map(|output| match output {
                    // A message, as Claude's tools answer, rather than data to show as JSON.
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
            }),
            title: update.fields.title,
            input: update.fields.raw_input,
        },
        SessionUpdate::Plan(plan) => {
            Update::Plan(plan.entries.into_iter().map(|entry| (entry.content, label(&entry.status))).collect())
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use agent_client_protocol::v1::schema::{ContentChunk, ToolCall, ToolCallUpdate, ToolCallUpdateFields};
    use serde_json::json;

    use super::*;

    fn meta(value: Value) -> Option<Meta> {
        value.as_object().cloned()
    }

    #[test]
    fn a_tools_image_comes_with_its_result() {
        let update = json!({"sessionUpdate": "tool_call_update", "toolCallId": "shot", "status": "completed", "content": [
            {"type": "content", "content": {"type": "text", "text": "took it"}},
            {"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": "iVBORw0K"}},
            {"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": "not base64!"}}
        ]});
        let Some(Update::ToolUpdate { output, images, .. }) = simplify(serde_json::from_value(update).expect("an update")) else {
            panic!("a tool update");
        };
        assert_eq!(output.as_deref(), Some("took it"));
        assert_eq!(images, [ToolImage { mime: "image/png".into(), data: b"\x89PNG\r\n".to_vec() }]);
    }

    /// As Copilot (1.0.105) lists its commands, once its session opens.
    #[test]
    fn the_commands_an_agent_offers_are_named_with_what_they_take() {
        let update = json!({"sessionUpdate": "available_commands_update", "availableCommands": [
            {"name": "add-dir", "description": "Allow file access to a directory", "input": {"hint": "directory"}},
            {"name": "compact", "description": "Summarize the conversation", "input": null}
        ]});
        let Some((None, Event::Commands(commands))) = event_of(serde_json::from_value(update).expect("an update")) else {
            panic!("the commands");
        };
        let said: Vec<(&str, Option<&str>)> =
            commands.iter().map(|command| (command.name.as_str(), command.hint.as_deref())).collect();
        assert_eq!(said, [("add-dir", Some("directory")), ("compact", None)]);
    }

    #[test]
    fn a_subagent_s_updates_are_kept_inside_the_call_that_started_it() {
        let mut call = ToolCall::new("t2", "Read");
        call.meta = meta(json!({"claudeCode": {"parentToolUseId": "t1", "toolName": "Read"}}));
        let Some(Update::Within { parent, update }) = simplify(SessionUpdate::ToolCall(call)) else {
            panic!("inside its call");
        };
        assert_eq!(parent, "t1");
        assert!(matches!(*update, Update::ToolCall { ref id, .. } if id == "t2"));
        let mut chunk = ContentChunk::new(ContentBlock::from("found it"));
        chunk.meta = meta(json!({"claudeCode": {"parentToolUseId": "t1"}}));
        assert!(matches!(simplify(SessionUpdate::AgentMessageChunk(chunk)), Some(Update::Within { .. })));
        let own = ContentChunk::new(ContentBlock::from("mine"));
        assert_eq!(simplify(SessionUpdate::AgentMessageChunk(own)), Some(Update::AgentText("mine".into())));
    }

    /// Copilot (1.0.104) detaching a shell and reading it once it ended, as recorded.
    #[test]
    fn a_shell_an_agent_detached_runs_until_it_reads_that_it_ended() {
        let completed = |id: &str, output: &str| {
            Event::Update(Update::ToolUpdate {
                id: id.into(),
                status: Some("completed".into()),
                output: Some(output.into()),
                title: None,
                input: None,
                task: None,
                images: Vec::new(),
            })
        };
        let news = |event: &Event| match event {
            Event::Update(Update::ToolUpdate { id, task: Some(task), .. }) => {
                Some((id.clone(), task.id.clone(), task.status.clone()))
            }
            _ => None,
        };
        let mut following = Following::default();
        let started = following.follow(None, completed("t1", "<command started in detached background with shellId: 0>"));
        assert_eq!(news(&started[0]), Some(("t1".into(), Some("0".into()), "running".into())));
        let read = following
            .follow(None, completed("r1", "Output:\nCOPILOT_BG\n<detached command with shellId: 0 completed with exit code 0>"));
        assert_eq!(news(&read[0]), Some(("t1".into(), Some("0".into()), "completed".into())), "the news is the starting call's");
        assert!(matches!(&read[1], Event::Update(Update::ToolUpdate { id, task: None, .. }) if id == "r1"));
        let failed = following.follow(None, completed("t2", "<command started in detached background with shellId: 3>"));
        assert_eq!(failed.len(), 1);
        let ended = following.follow(None, completed("r2", "<detached command with shellId: 3 completed with exit code 2>"));
        assert_eq!(news(&ended[0]).map(|news| news.2), Some("failed".into()));
        let unknown = following.follow(None, completed("r3", "<detached command with shellId: 9 completed with exit code 0>"));
        assert_eq!(unknown.len(), 1, "a shell it never saw start is left alone");
        // Copilot (1.0.112) ending one with stop_bash.
        following.follow(None, completed("t3", "<command started in detached background with shellId: webdev>"));
        let stopped = following.follow(None, completed("s1", "<command with id: webdev stopped>"));
        assert_eq!(news(&stopped[0]), Some(("t3".into(), Some("webdev".into()), "stopped".into())));
        assert_eq!(following.follow(None, completed("s2", "<command with id: webdev stopped>")).len(), 1, "it ends once");
        // Copilot's async shells, which aren't detached, as recorded.
        let started = following.follow(None, completed("t4", "<command started in background with shellId: gate8>"));
        assert_eq!(news(&started[0]), Some(("t4".into(), Some("gate8".into()), "running".into())));
        let still = following.follow(None, completed("r4", "Running gate\n"));
        assert_eq!(still.len(), 1, "reading it while it runs ends nothing");
        let read = following.follow(None, completed("r5", "ok\n<command with id: gate8 exited with exit code 0>"));
        assert_eq!(news(&read[0]), Some(("t4".into(), Some("gate8".into()), "completed".into())));
        following.follow(None, completed("t5", "<command started in background with shellId: 29>"));
        let piped = following.follow(None, completed("r6", ":\n<command with id: 29 exited with exit code 141>"));
        assert_eq!(news(&piped[0]).map(|news| news.2), Some("failed".into()));
    }

    /// Copilot (1.0.126), as recorded: a file read whose text quotes the
    /// words a shell left running is told by starts nothing, and a read of a
    /// shell's output ends only the shell it reads.
    #[test]
    fn only_a_shell_s_own_calls_tell_of_shells() {
        let mut following = Following::default();
        let update = |json: Value| event_of(serde_json::from_value(json).expect("an update")).expect("an event");
        let shell_news = |event: &Event| match event {
            Event::Update(Update::ToolUpdate { id, task: Some(task), .. }) => {
                Some((id.clone(), task.id.clone(), task.status.clone()))
            }
            _ => None,
        };
        let call = |following: &mut Following, id: &str, kind: &str, input: Value, output: &str| {
            let (agent, announced) = update(
                json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": id, "kind": kind, "status": "pending", "rawInput": input}),
            );
            following.follow(agent, announced);
            let (agent, done) = update(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": output}}]}),
            );
            following.follow(agent, done)
        };
        let quoted =
            "656. /// News of shells an agent left running: \"<command started in detached background with shellId: 0>\"";
        let read = call(&mut following, "view-1", "read", json!({"path": "/w/v1.rs"}), quoted);
        assert!(read.iter().all(|event| shell_news(event).is_none()), "a file's words: {read:?}");
        let started = call(
            &mut following,
            "bash-1",
            "execute",
            json!({"command": "sleep 9"}),
            "<command started in background with shellId: 7>",
        );
        assert_eq!(shell_news(&started[0]).map(|news| news.2), Some("running".into()));
        let other = call(&mut following, "read-1", "read", json!({"shellId": "8"}), "<shellId: 7 completed with exit code 0>");
        assert!(other.iter().all(|event| shell_news(event).is_none()), "it reads another shell");
        let ended = call(&mut following, "read-2", "read", json!({"shellId": "7"}), "<shellId: 7 completed with exit code 0>");
        assert_eq!(shell_news(&ended[0]), Some(("bash-1".into(), Some("7".into()), "completed".into())));
    }

    /// Copilot (1.0.104) running an explore subagent, as recorded: its tool
    /// calls are tagged with its own id, and its words aren't tagged at all.
    #[test]
    fn a_subagent_copilot_tags_by_its_own_id_is_kept_inside_the_call_that_started_it() {
        let mut following = Following::default();
        let update = |json: Value| event_of(serde_json::from_value(json).expect("an update")).expect("an event");
        let (agent, call) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "task-1", "title": "Count README lines", "kind": "other", "status": "pending", "rawInput": {"name": "readme-lines", "prompt": "How many lines?", "agent_type": "explore", "description": "Count README lines"}}),
        );
        let started = following.follow(agent, call);
        assert!(
            matches!(&started[1], Event::Update(Update::ToolUpdate { id, task: Some(task), .. }) if id == "task-1" && task.kind.as_deref() == Some("subagent") && task.status == "running")
        );
        let tagged = json!({"github.com/copilot": {"agentId": "715dcc7e"}});
        let (agent, run) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "wc-1", "title": "Count lines", "kind": "execute", "status": "pending", "rawInput": {"command": "wc -l README.md"}, "_meta": tagged}),
        );
        assert_eq!(agent.as_deref(), Some("715dcc7e"));
        assert!(
            matches!(&following.follow(agent, run)[..], [Event::Update(Update::Within { parent, .. })] if parent == "task-1")
        );
        let (agent, said) = update(
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "README.md has 3 lines."}}),
        );
        assert!(
            matches!(&following.follow(agent, said)[..], [Event::Update(Update::Within { parent, .. })] if parent == "task-1"),
            "the agent waits on it"
        );
        let (agent, done) = update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "task-1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "README.md has 3 lines."}}]}),
        );
        let ended = following.follow(agent, done);
        assert!(matches!(&ended[1], Event::Update(Update::ToolUpdate { task: Some(task), .. }) if task.status == "completed"));
        let (agent, own) =
            update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "lines counted"}}));
        assert!(matches!(&following.follow(agent, own)[..], [Event::Update(Update::AgentText(text))] if text == "lines counted"));
    }

    fn task_news(event: &Event) -> Option<(&str, &str, &str)> {
        match event {
            Event::Update(Update::ToolUpdate { id, task: Some(task), .. }) => {
                Some((id.as_str(), task.kind.as_deref().unwrap_or_default(), task.status.as_str()))
            }
            _ => None,
        }
    }

    /// Copilot (1.0.126) running two subagents in the background, as
    /// recorded: each call is answered at once, the subagents' calls and
    /// words are tagged with their ids, and session events say which call
    /// started each and when each ended.
    #[test]
    fn subagents_copilot_runs_in_the_background_run_until_its_events_say_they_ended() {
        let mut following = Following::default();
        let update = |json: Value| event_of(serde_json::from_value(json).expect("an update")).expect("an event");
        let told = |json: Value| crate::copilot::session_event(&json).expect("an event followed");
        let within = |events: &[Event]| match events {
            [Event::Update(Update::Within { parent, .. })] => Some(parent.clone()),
            _ => None,
        };
        for (call, name) in [("toolu_alpha", "alpha"), ("toolu_beta", "beta")] {
            let (agent, event) = update(
                json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": name, "kind": "other", "status": "pending", "rawInput": {"agent_type": "explore", "mode": "background", "name": name, "prompt": "Run it"}}),
            );
            assert_eq!(task_news(&following.follow(agent, event)[1]), Some((call, "subagent", "running")));
        }
        // Beta's event comes first: by their order alone, it would be taken for alpha.
        for (call, agent) in [("toolu_beta", "315fbf7e"), ("toolu_alpha", "960d1d26")] {
            let started = told(
                json!({"type": "subagent.started", "agentId": agent, "data": {"toolCallId": call, "agentName": "explore", "executionMode": "background"}}),
            );
            assert!(following.told(started).is_empty());
        }
        for call in ["toolu_alpha", "toolu_beta"] {
            let (agent, event) = update(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "Agent started in background with agent_id: 960d1d26. You'll be notified when it completes."}}]}),
            );
            let answered = following.follow(agent, event);
            assert!(answered.iter().all(|event| task_news(event).is_none()), "it runs on: {answered:?}");
        }
        let (agent, ran) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "call_b", "title": "sleep 7 && echo BETA", "kind": "execute", "status": "pending", "rawInput": {"command": "sleep 7 && echo BETA"}, "_meta": {"github.com/copilot": {"agentId": "315fbf7e"}}}),
        );
        assert_eq!(within(&following.follow(agent, ran)).as_deref(), Some("toolu_beta"));
        let (agent, said) = update(
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ALPHA"}, "_meta": {"github.com/copilot": {"agentId": "960d1d26"}}}),
        );
        assert_eq!(within(&following.follow(agent, said)).as_deref(), Some("toolu_alpha"));
        let (agent, own) =
            update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "started"}}));
        assert!(matches!(&following.follow(agent, own)[..], [Event::Update(Update::AgentText(_))]), "the agent's own words");
        let completed = told(json!({"type": "subagent.completed", "agentId": "960d1d26", "data": {"toolCallId": "toolu_alpha"}}));
        assert_eq!(task_news(&following.told(completed.clone())[0]), Some(("toolu_alpha", "subagent", "completed")));
        assert!(following.told(completed).is_empty(), "it ends once");
        let failed =
            told(json!({"type": "subagent.failed", "agentId": "315fbf7e", "data": {"toolCallId": "toolu_beta", "error": "no"}}));
        assert_eq!(task_news(&following.told(failed)[0]), Some(("toolu_beta", "subagent", "failed")));
        // A message wakes alpha, which runs again under the call that started it.
        let woken = told(json!({"type": "subagent.started", "agentId": "960d1d26", "data": {"toolCallId": "toolu_alpha"}}));
        assert_eq!(task_news(&following.told(woken)[0]), Some(("toolu_alpha", "subagent", "running")));
        let unknown = told(json!({"type": "subagent.started", "agentId": "x", "data": {"toolCallId": "toolu_nested"}}));
        assert!(following.told(unknown).is_empty(), "a call Silt never saw start a subagent");
    }

    /// Copilot (1.0.126) running a subagent that runs one of its own, as
    /// recorded: the nested one's call is tagged with its parent's id, and
    /// its own work and words with its own.
    #[test]
    fn a_subagent_s_own_subagent_is_kept_inside_the_call_that_started_it() {
        let mut following = Following::default();
        let update = |json: Value| event_of(serde_json::from_value(json).expect("an update")).expect("an event");
        let told = |json: Value| crate::copilot::session_event(&json).expect("an event followed");
        let (agent, call) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_parent", "title": "Build", "kind": "other", "status": "pending", "rawInput": {"agent_type": "general-purpose", "mode": "background", "prompt": "Build it"}}),
        );
        following.follow(agent, call);
        let started = told(json!({"type": "subagent.started", "agentId": "f1c6", "data": {"toolCallId": "toolu_parent"}}));
        assert!(following.told(started).is_empty());
        let (agent, nested) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_nested", "title": "Review", "kind": "other", "status": "pending", "rawInput": {"agent_type": "code-review", "mode": "sync", "prompt": "Review it"}, "_meta": {"github.com/copilot": {"agentId": "f1c6"}}}),
        );
        let opened = following.follow(agent, nested);
        assert!(matches!(&opened[0], Event::Update(Update::Within { parent, .. }) if parent == "toolu_parent"));
        assert!(matches!(&opened[1], Event::Update(Update::Within { parent, update }) if parent == "toolu_parent"
                && task_news(&Event::Update((**update).clone())) == Some(("toolu_nested", "subagent", "running"))));
        let started = told(json!({"type": "subagent.started", "agentId": "ed7f", "data": {"toolCallId": "toolu_nested"}}));
        assert!(following.told(started).is_empty());
        let (agent, found) = update(
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "I found two issues."}, "_meta": {"github.com/copilot": {"agentId": "ed7f"}}}),
        );
        assert!(
            matches!(&following.follow(agent, found)[..], [Event::Update(Update::Within { parent, .. })] if parent == "toolu_nested"),
            "not the agent's own words"
        );
        let (agent, own) =
            update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Waiting."}}));
        assert!(
            matches!(&following.follow(agent, own)[..], [Event::Update(Update::AgentText(_))]),
            "the agent doesn't wait on a subagent's subagent"
        );
        let completed = told(json!({"type": "subagent.completed", "agentId": "ed7f", "data": {"toolCallId": "toolu_nested"}}));
        let ended = following.told(completed);
        assert!(matches!(&ended[..], [Event::Update(Update::Within { parent, update })] if parent == "toolu_parent"
                && task_news(&Event::Update((**update).clone())) == Some(("toolu_nested", "subagent", "completed"))));
    }

    /// Copilot (1.0.126), as recorded: a message to a subagent that ended
    /// wakes it with no event saying it started; its updates come tagged as
    /// before, and a notice that it went idle ends the run.
    #[test]
    fn a_subagent_a_message_wakes_runs_again_inside_its_call_until_it_goes_idle() {
        let mut following = Following::default();
        let update = |json: Value| event_of(serde_json::from_value(json).expect("an update")).expect("an event");
        let told = |json: Value| crate::copilot::session_event(&json).expect("an event followed");
        let (agent, call) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_driver", "title": "Build", "kind": "other", "status": "pending", "rawInput": {"agent_type": "general-purpose", "mode": "background", "prompt": "Build it"}}),
        );
        following.follow(agent, call);
        following.told(told(json!({"type": "subagent.started", "agentId": "f1c6", "data": {"toolCallId": "toolu_driver"}})));
        following.told(told(json!({"type": "subagent.completed", "agentId": "f1c6", "data": {"toolCallId": "toolu_driver"}})));
        let (agent, ran) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "fix-1", "title": "cargo test", "kind": "execute", "status": "pending", "rawInput": {"command": "cargo test"}, "_meta": {"github.com/copilot": {"agentId": "f1c6"}}}),
        );
        let woken = following.follow(agent, ran);
        assert_eq!(task_news(&woken[0]), Some(("toolu_driver", "subagent", "running")), "{woken:?}");
        assert!(matches!(&woken[1], Event::Update(Update::Within { parent, .. }) if parent == "toolu_driver"));
        let idle = told(
            json!({"type": "system.notification", "data": {"content": "Agent idle", "kind": {"type": "agent_idle", "agentId": "f1c6"}}}),
        );
        let ended = following.told(idle.clone());
        assert_eq!(task_news(&ended[0]), Some(("toolu_driver", "subagent", "completed")));
        assert!(following.told(idle).is_empty(), "it ends once");
    }

    /// Copilot (1.0.126) waiting on a subagent, as recorded: its event says
    /// it ended just before its call is answered.
    #[test]
    fn a_subagent_copilot_waits_for_ends_once_by_its_event() {
        let mut following = Following::default();
        let update = |json: Value| event_of(serde_json::from_value(json).expect("an update")).expect("an event");
        let (agent, call) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_1", "title": "Count", "kind": "other", "status": "pending", "rawInput": {"agent_type": "explore", "mode": "sync", "prompt": "How many?"}}),
        );
        following.follow(agent, call);
        let started = json!({"type": "subagent.started", "agentId": "276d7f78", "data": {"toolCallId": "toolu_1"}});
        following.told(crate::copilot::session_event(&started).expect("followed"));
        let completed = json!({"type": "subagent.completed", "agentId": "276d7f78", "data": {"toolCallId": "toolu_1"}});
        let ended = following.told(crate::copilot::session_event(&completed).expect("followed"));
        assert_eq!(task_news(&ended[0]), Some(("toolu_1", "subagent", "completed")));
        let (agent, answered) = update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "toolu_1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "1 line"}}]}),
        );
        let answered = following.follow(agent, answered);
        assert!(matches!(&answered[..], [event] if task_news(event).is_none()), "{answered:?}");

        // Should no event say it ended, its call's answer does.
        let (agent, call) = update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "toolu_2", "title": "Count", "kind": "other", "status": "pending", "rawInput": {"agent_type": "explore", "mode": "sync", "prompt": "How many?"}}),
        );
        following.follow(agent, call);
        let started = json!({"type": "subagent.started", "agentId": "8a1", "data": {"toolCallId": "toolu_2"}});
        following.told(crate::copilot::session_event(&started).expect("followed"));
        let (agent, failed) = update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "toolu_2", "status": "failed"}));
        assert_eq!(task_news(&following.follow(agent, failed)[1]), Some(("toolu_2", "subagent", "failed")));
    }

    /// Copilot (1.0.126), as recorded: a steer takes the turn from the
    /// command it runs, which runs on in the background until a read of it
    /// says how it exited; and a detached shell's end is told by a session
    /// event with no exit code, which the read Copilot makes next gives.
    #[test]
    fn a_shell_copilot_leaves_running_ends_as_its_exit_or_its_notice_says() {
        let mut following = Following::default();
        let completed = |id: &str, output: &str, raw: Value| {
            let update = json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": output}}], "rawOutput": raw});
            let update: SessionUpdate = serde_json::from_value(update).expect("an update");
            (shell_exit_of(&update), event_of(update).expect("an event").1)
        };
        let follow = |following: &mut Following, (exited, event): (Option<(String, Option<i64>)>, Event)| {
            let mut followed = exited.map(|(shell, code)| following.shell_ended(&shell, code)).unwrap_or_default();
            followed.extend(following.follow(None, event));
            followed
        };
        let moved = "<command with shellId: 0 moved to background for a new user message. It is still running. You will be automatically notified when it completes. Read the new message and act on it; use read_bash with shellId 0 if you need this command's output.>";
        let steered =
            follow(&mut following, completed("t1", moved, json!({"content": moved, "structuredContent": {"shellId": "0"}})));
        assert_eq!(task_news(&steered[0]), Some(("t1", "background", "running")));
        let exit = |shell: &str, code: i64| json!({"contents": [{"type": "shell_exit", "shellId": shell, "exitCode": code}]});
        let read = follow(&mut following, completed("r1", "FIRST_DONE\n<shellId: 0 completed with exit code 0>", exit("0", 0)));
        assert_eq!(task_news(&read[0]), Some(("t1", "background", "completed")));
        assert_eq!(read.len(), 2, "told once, by what the tool gives beside its words: {read:?}");
        let plain = follow(&mut following, completed("t2", "ok\n<shellId: 1 completed with exit code 0>", exit("1", 0)));
        assert_eq!(plain.len(), 1, "a command the turn waited for was never left running");
        // Without the structured result, its words say the same.
        follow(&mut following, completed("t3", "<command started in background with shellId: 2>", Value::Null));
        let read = follow(&mut following, completed("r3", "no\n<shellId: 2 completed with exit code 3>", Value::Null));
        assert_eq!(task_news(&read[0]), Some(("t3", "background", "failed")));

        follow(&mut following, completed("t4", "<command started in detached background with shellId: 3>", Value::Null));
        let notice =
            json!({"type": "system.notification", "data": {"kind": {"type": "shell_detached_completed", "shellId": "3"}}});
        let ended = following.told(crate::copilot::session_event(&notice).expect("followed"));
        assert_eq!(task_news(&ended[0]), Some(("t4", "background", "completed")), "done, until something says how");
        let output = "Output:\nno\n<detached command with shellId: 3 completed with exit code 2>";
        let read = follow(&mut following, completed("r4", output, exit("3", 2)));
        assert_eq!(task_news(&read[0]), Some(("t4", "background", "failed")));
        assert_eq!(follow(&mut following, completed("r5", output, exit("3", 2))).len(), 1, "it ends once");
        follow(&mut following, completed("t5", "<command started in background with shellId: 4>", Value::Null));
        let notice =
            json!({"type": "system.notification", "data": {"kind": {"type": "shell_completed", "shellId": "4", "exitCode": 1}}});
        let ended = following.told(crate::copilot::session_event(&notice).expect("followed"));
        assert_eq!(task_news(&ended[0]), Some(("t5", "background", "failed")));
    }

    #[test]
    fn a_call_with_no_input_keeps_the_files_it_names() {
        // As Gemini announces a read: a title and locations, never an input.
        let call: SessionUpdate = serde_json::from_value(json!({"sessionUpdate": "tool_call", "toolCallId": "g1", "title": "src/main.rs", "kind": "read", "status": "in_progress", "locations": [{"path": "/w/src/main.rs"}]})).expect("a tool call");
        match simplify(call) {
            Some(Update::ToolCall { input: None, paths, .. }) => assert_eq!(paths, ["/w/src/main.rs"]),
            other => panic!("a call, not {other:?}"),
        }
    }

    #[test]
    fn a_call_s_update_names_what_it_left_running_and_when_that_ended() {
        let news = |value: Value| {
            let mut update = ToolCallUpdate::new("t1", ToolCallUpdateFields::new());
            update.meta = meta(value);
            match simplify(SessionUpdate::ToolCallUpdate(update)) {
                Some(Update::ToolUpdate { task, .. }) => task,
                other => panic!("an update, not {other:?}"),
            }
        };
        let background = TaskNews { id: Some("b3r".into()), kind: Some("background".into()), status: "running".into() };
        assert_eq!(
            news(json!({"claudeCode": {"toolResponse": {"backgroundTaskId": "b3r", "stdout": ""}}})),
            Some(Box::new(background))
        );
        let subagent = news(json!({"claudeCode": {"toolResponse": {"agentId": "ad7", "status": "completed"}}}));
        assert_eq!(subagent.map(|news| (news.kind, news.status)), Some((Some("subagent".into()), "completed".into())));
        let resumed = news(json!({"claudeCode": {"toolResponse": {"success": true, "resumedAgentId": "ad7"}}}));
        assert_eq!(resumed.map(|news| (news.id, news.status)), Some((Some("ad7".into()), "running".into())));
        let exited = news(json!({"terminal_exit": {"exit_code": 1, "terminal_id": "t1"}}));
        assert_eq!(exited.map(|news| news.status), Some("failed".into()));
        let ran = news(json!({"terminal_exit": {"exit_code": null, "signal": null, "terminal_id": "t1"}}));
        assert_eq!(ran.map(|news| news.status), Some("completed".into()), "Claude Code gives a background command no code");
        assert_eq!(news(json!({"claudeCode": {"toolName": "Bash"}})), None);
    }
}
