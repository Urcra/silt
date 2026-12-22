//! One agent process speaking ACP, driven by the daemon: commands come in
//! over a channel and everything the agent does goes out as [`Event`]s.
//! Silt asks for ACP v2 and speaks v1 to an agent that answers with it
//! (ADR 0050): both come out as the same events.

use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use agent_client_protocol::{ByteStreams, Client};
use futures::io::{AsyncRead, AsyncWrite};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use crate::modes::{Modes, Setting};
use crate::prompt::{Accepts, Attachment};

/// What Silt calls itself to agents.
pub(crate) const NAME: &str = "silt";
const COMPUTER: &str = "computer";

/// How the agent starts Silt's MCP server: the agent's own environment is
/// only what the daemon passes it, so the server is told where Silt's data is.
#[derive(Debug, Clone)]
pub struct McpStart {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// How to start the agent.
#[derive(Debug, Clone)]
pub struct Start {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    /// Silt's MCP server.
    pub mcp: Option<McpStart>,
    /// The computer tools' server, when the workspace allows computer use
    /// (ADR 0161).
    pub computer: Option<McpStart>,
    /// The MCP servers the person set up for agents in the run's workspace,
    /// each a `silt mcp --server` proxy under the server's own name (ADR 0224).
    pub servers: Vec<(String, McpStart)>,
    /// A session to load instead of starting a new one, when the agent can.
    pub load: Option<String>,
    /// A sign-in method of the agent's own to ask it to follow before the
    /// session opens (ADR 0056).
    pub sign_in_first: Option<String>,
    /// Where Claude Code keeps what it remembers of the project, when not
    /// where it would by itself (ADR 0137).
    pub memory: Option<PathBuf>,
    /// What Claude Code is told beside its own prompt, such as the memory
    /// everywhere's index.
    pub instructions: Option<String>,
    /// Files Claude Code's tools are denied, such as the sign-in it keeps in
    /// Silt's sandbox (ADR 0215).
    pub deny_read: Vec<PathBuf>,
    /// How Silt speaks to the agent's process (ADR 0236).
    pub driver: Driver,
}

/// How Silt speaks to an agent's process. Every driver comes out as the same
/// [`Event`]s and takes the same [`Command`]s (ADR 0236).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Driver {
    /// The Agent Client Protocol, v2 where the agent answers it, else v1.
    #[default]
    Acp,
    /// Codex's own JSON-RPC, `codex app-server`.
    CodexAppServer,
    /// Claude Code's stream-json and its control messages, as its Agent
    /// SDK speaks them.
    ClaudeStreamJson,
}

impl Start {
    /// The MCP servers to give the agent, by name.
    pub(crate) fn servers(&self) -> impl Iterator<Item = (&str, &McpStart)> {
        self.mcp
            .iter()
            .map(|mcp| (NAME, mcp))
            .chain(self.computer.iter().map(|computer| (COMPUTER, computer)))
            .chain(self.servers.iter().map(|(name, server)| (name.as_str(), server)))
    }

    /// Starts Copilot, by its registry id, as it needs: kept at the version
    /// it is started at, which it would otherwise replace with its newest
    /// release (ADR 0142), and with the MCP servers on its command line, as
    /// it takes only HTTP servers from an ACP client in `session/new` and
    /// drops a stdio one with a warning.
    pub fn for_agent(mut self, agent: &str) -> Self {
        if agent != crate::registry::COPILOT_AGENT {
            return self;
        }
        self.args.push("--no-auto-update".to_owned());
        if self.servers().next().is_none() {
            return self;
        }
        let servers: serde_json::Map<String, Value> = self
            .servers()
            .map(|(name, mcp)| {
                let env: serde_json::Map<String, Value> =
                    mcp.env.iter().map(|(name, value)| (name.clone(), Value::String(value.clone()))).collect();
                let server = serde_json::json!({
                    "type": "local",
                    "command": mcp.command.to_string_lossy(),
                    "args": mcp.args,
                    "env": env,
                    "tools": ["*"],
                });
                (name.to_owned(), server)
            })
            .collect();
        self.mcp = None;
        self.computer = None;
        self.servers.clear();
        self.args.extend(["--additional-mcp-config".to_owned(), serde_json::json!({"mcpServers": servers}).to_string()]);
        self
    }
}

impl Start {
    /// Starts the agent as `driver` needs, with the arguments that driver
    /// gives its CLI (ADR 0236).
    pub fn for_driver(mut self, driver: Driver) -> Self {
        self.driver = driver;
        match driver {
            Driver::Acp => {}
            Driver::CodexAppServer => self.args = crate::codex_app::args(&self),
            Driver::ClaudeStreamJson => self.args = crate::claude_stream::args(&self),
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Prompt {
        text: String,
        attachments: Vec<Attachment>,
    },
    /// Stops the turn, and the subagents the agent left running in the
    /// background.
    Cancel,
    /// Stops the turn only: what the agent left running in the background,
    /// subagents and commands, goes on, as far as the agent spares it.
    Interrupt,
    /// Adds `text` to the turn the agent runs, for an agent that takes
    /// steers ([`Event::Ready`]'s `steers`): over `_session/steering`, or as
    /// a prompt to an agent that queues one sent while it works, as Claude
    /// Code does. [`Event::Steered`] says how it went.
    Steer(String),
    /// The person's answer to a permission request: an option id, or none
    /// to refuse.
    Answer {
        id: u64,
        option: Option<String>,
    },
    /// The person's answer to a question: each field's chosen values, or
    /// none to decline it.
    AnswerQuestion {
        id: u64,
        answers: Option<Vec<(String, Vec<String>)>>,
    },
    SetMode(String),
    /// Picks one of a setting's choices, such as a model.
    SetSetting {
        id: String,
        value: String,
    },
    Stop,
}

/// What the agent did, simplified for recording.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    UserText(String),
    AgentText(String),
    Thought(String),
    ToolCall {
        id: String,
        title: String,
        kind: String,
        input: Option<Value>,
        /// The files it acts on, as ACP's locations name them: what a call
        /// that gives no input, as Codex's reads and all of Gemini's, says of itself.
        paths: Vec<String>,
    },
    ToolUpdate {
        id: String,
        status: Option<String>,
        output: Option<String>,
        /// What the call turned out to be, where the agent says more of it
        /// than it did when it announced the call.
        title: Option<String>,
        input: Option<Value>,
        task: Option<Box<TaskNews>>,
        /// The images in the call's content, where this update gives its
        /// content: a screenshot a tool took, say.
        images: Vec<ToolImage>,
    },
    /// The agent's plan: each step and its status.
    Plan(Vec<(String, String)>),
    /// What a subagent did, inside the tool call `parent` that started it.
    Within {
        parent: String,
        update: Box<Update>,
    },
}

/// An image a tool's output carries, decoded from the agent's base64.
#[derive(Clone, PartialEq, Eq)]
pub struct ToolImage {
    /// As the agent says; it's checked against the bytes before it's kept.
    pub mime: String,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for ToolImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolImage").field("mime", &self.mime).field("bytes", &self.data.len()).finish()
    }
}

/// What a call's update says of work it left running beside the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNews {
    /// The agent's id for it, when the update names it.
    pub id: Option<String>,
    /// `subagent` or `background`, when the update says.
    pub kind: Option<String>,
    /// `running`, `completed`, `failed` or `stopped`.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permission {
    pub id: u64,
    pub title: String,
    /// Option ids and what they say.
    pub options: Vec<(String, String)>,
    /// What the tool does, as ACP names it (`edit`, `read`, `execute`…),
    /// when the request says.
    pub tool_kind: Option<String>,
    /// The tool call it asks about, whose own announcement may say its kind.
    pub tool_call_id: String,
    /// Each option's kind, by its id (`allow_once`, `allow_always`,
    /// `reject_once`, `reject_always`).
    pub option_kinds: Vec<(String, String)>,
    /// The files the call is about, as the request or the call's updates
    /// before it named them: the agent waits for the answer before it
    /// changes them.
    pub locations: Vec<PathBuf>,
}

/// The files each running tool call named in its updates, until a
/// permission request for it takes them or it ends.
#[derive(Debug, Default)]
pub(crate) struct Located(Mutex<HashMap<String, Vec<PathBuf>>>);

impl Located {
    /// Notes what an update of the call `id` says: the files it names, and
    /// whether it ended.
    pub(crate) fn note(&self, id: &str, named: Option<Vec<PathBuf>>, ended: bool) {
        let mut located = self.0.lock().expect("lock");
        if ended {
            located.remove(id);
        } else if let Some(named) = named.filter(|named| !named.is_empty()) {
            located.insert(id.to_owned(), named);
        }
    }

    /// The files the call `id` is about: those its request names, else
    /// those its updates named.
    pub(crate) fn take(&self, id: &str, asked: Vec<PathBuf>) -> Vec<PathBuf> {
        let named = self.0.lock().expect("lock").remove(id).unwrap_or_default();
        if asked.is_empty() { named } else { asked }
    }
}

/// A question the agent asks the person: an ACP form (elicitation) whose
/// fields are choices or free text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub id: u64,
    pub message: String,
    pub fields: Vec<QuestionField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionField {
    /// The key its answer goes under.
    pub key: String,
    pub title: String,
    pub description: Option<String>,
    /// Its choices; none for free text.
    pub options: Vec<QuestionChoice>,
    /// More than one choice may be taken.
    pub multi: bool,
    /// The form can't be sent without it.
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionChoice {
    /// What the answer sends.
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

impl Question {
    /// Reads a form request's fields, as both protocols write it; a URL
    /// elicitation, which sends the person to a page, isn't one Silt can
    /// show.
    pub(crate) fn of(id: u64, raw: &Value) -> Option<Self> {
        (raw.get("mode")?.as_str()? == "form").then_some(())?;
        let message = raw.get("message").and_then(Value::as_str).unwrap_or_default().to_owned();
        let schema = raw.get("requestedSchema")?;
        let required: Vec<&str> =
            schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let mut fields: Vec<QuestionField> = schema
            .get("properties")?
            .as_object()?
            .iter()
            .map(|(key, property)| {
                let text = |value: &Value, name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
                let multi = property.get("type").and_then(Value::as_str) == Some("array");
                let choices = if multi { property.get("items").unwrap_or(&Value::Null) } else { property };
                QuestionField {
                    key: key.clone(),
                    title: text(property, "title").unwrap_or_else(|| key.clone()),
                    description: text(property, "description"),
                    options: choices_of(choices),
                    multi,
                    required: required.contains(&key.as_str()),
                }
            })
            .collect();
        // Required fields first, in the order the schema names them.
        fields.sort_by_key(|field| required.iter().position(|key| *key == field.key).unwrap_or(usize::MAX));
        Some(Self { id, message, fields })
    }
}

/// A schema's choices: `oneOf`/`anyOf` with titles and descriptions, else a
/// plain `enum`.
fn choices_of(schema: &Value) -> Vec<QuestionChoice> {
    let titled = schema.get("oneOf").or_else(|| schema.get("anyOf")).and_then(Value::as_array);
    if let Some(titled) = titled {
        return titled
            .iter()
            .filter_map(|choice| {
                let value = choice.get("const")?.as_str()?.to_owned();
                let text = |key: &str| choice.get(key).and_then(Value::as_str).map(str::to_owned);
                Some(QuestionChoice {
                    label: text("title").unwrap_or_else(|| value.clone()),
                    description: text("description"),
                    value,
                })
            })
            .collect();
    }
    schema
        .get("enum")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|value| QuestionChoice { value: value.to_owned(), label: value.to_owned(), description: None })
        .collect()
}

/// The response that gives `answers`, or declines, as both protocols
/// write it.
pub(crate) fn answered<Response: DeserializeOwned>(
    answers: Option<Vec<(String, Vec<String>)>>,
    multi: &HashMap<String, bool>,
) -> Response {
    let value = match answers {
        Some(answers) => {
            let content: serde_json::Map<String, Value> = answers
                .into_iter()
                .map(|(key, mut values)| {
                    let value = if multi.get(&key).copied().unwrap_or(false) {
                        Value::from(values)
                    } else {
                        Value::from(values.pop().unwrap_or_default())
                    };
                    (key, value)
                })
                .collect();
            serde_json::json!({"action": "accept", "content": content})
        }
        None => serde_json::json!({"action": "decline"}),
    };
    serde_json::from_value(value).expect("an accept or decline action")
}

/// Why a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    /// The prompt failed; an [`Event::Failed`] says why.
    Error,
    /// A reason from a newer protocol, by its name there.
    Other(String),
}

impl StopReason {
    /// The protocol's name for it.
    pub fn as_str(&self) -> &str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
            Self::Other(name) => name,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("could not start {program}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("the agent broke off the session")]
    Protocol(#[from] agent_client_protocol::Error),
    #[error("the agent exited with {0}")]
    Exited(std::process::ExitStatus),
    #[error("could not wait for the agent")]
    Wait(#[source] std::io::Error),
    #[error("the agent didn't start within {} seconds; check that this machine is online", .0.as_secs())]
    NotStarted(std::time::Duration),
    /// A driver other than ACP's broke off the session: the agent sent what
    /// it can't read, or answered a request with an error.
    #[error("the agent broke off the session: {0}")]
    Driver(String),
    /// A direct driver's turn failed, in the agent's own words, such as its
    /// model's API refusing the request.
    #[error("{0}")]
    Turn(String),
}

#[derive(Debug, Clone)]
pub enum Event {
    /// The session is ready; `loaded` when an earlier one was loaded.
    Ready {
        session: String,
        loaded: bool,
        agent: String,
        modes: Option<Modes>,
        settings: Vec<Setting>,
        accepts: Accepts,
        /// The agent says when it works and when it stops (ACP v2), so work
        /// it takes up by itself, between prompts, starts with
        /// [`Event::Working`] and ends with [`Event::TurnEnded`] too.
        reports_work: bool,
        /// The agent takes [`Command::Steer`], as its `initialize` says.
        steers: bool,
    },
    /// How the agent took a [`Command::Steer`] of `text`.
    Steered {
        text: String,
        outcome: crate::Steered,
    },
    /// The agent works, on a prompt or on something it took up by itself.
    Working,
    Update(Update),
    ModeChanged(String),
    /// The agent's settings as they now stand.
    Settings(Vec<Setting>),
    /// The commands the agent offers as they now stand.
    Commands(Vec<crate::SlashCommand>),
    /// The prompt the agent predicts the person sends next, or none once it
    /// takes it back. Claude's adapter sends one after a turn.
    Suggestion(Option<String>),
    /// The agent turned down a mode or setting.
    Refused(String),
    Permission(Permission),
    Question(Question),
    /// The agent needs a sign-in, in one of the ways it lists, before it
    /// opens its session or takes the prompt it refused (ADR 0056). The
    /// session ended if it hadn't opened.
    SignIn(Vec<crate::SignInMethod>),
    /// What the turn that just ended took, in tokens, when the agent says;
    /// `by_model` splits it by model where the agent does, counting all the
    /// turn's calls, its subagents' too.
    TurnUsage {
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
        reasoning: u64,
        by_model: Vec<crate::ModelUsage>,
    },
    /// How much of its context window the session uses, in tokens, and
    /// how fast its model writes where the agent says (Silt's own, `local`).
    Context {
        used: u64,
        size: u64,
        speed: Option<u32>,
    },
    TurnEnded {
        reason: StopReason,
    },
    /// All the agent took up is done, what it left attached to its session
    /// included: said by an agent that doesn't otherwise say when a turn it
    /// began by itself ends, as Copilot.
    Settled,
    Failed(Arc<HostError>),
    Milestone(Milestone),
    Exited,
}

/// How far the agent's process has come, for the daemon's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Milestone {
    Spawned {
        pid: Option<u32>,
    },
    /// It answered `initialize`.
    Initialized,
    /// A prompt was sent to it.
    Prompted,
    /// Its process is gone. `exited` is how, when it exited by itself rather
    /// than being ended by Silt; `stderr` is the end of what it wrote there.
    Ended {
        exited: Option<std::process::ExitStatus>,
        stderr: String,
    },
}

/// Sends commands to a running agent.
#[derive(Debug, Clone)]
pub struct AgentHandle {
    commands: mpsc::UnboundedSender<Command>,
    stop: Arc<watch::Sender<bool>>,
    /// The agent's process, once started: the one running now, as a direct
    /// driver may start it again.
    pid: Arc<Mutex<Option<u32>>>,
}

impl AgentHandle {
    fn running(&self) -> Option<u32> {
        *self.pid.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the agent is still there to take it.
    pub fn send(&self, command: Command) -> bool {
        // Commands are read once the session is ready; a stop is heard
        // before that too, as an agent can hang while starting.
        if matches!(command, Command::Stop) {
            self.stop.send_replace(true);
        }
        self.commands.send(command).is_ok()
    }

    /// Ends `command`, which the agent left running in the background, and
    /// what it started: of the agent's processes running it, the `nth`
    /// oldest. Answers how many processes it ended, none when nothing of the
    /// agent's runs it. It reads the machine's processes, so it blocks.
    pub fn stop_command(&self, command: &str, nth: usize) -> std::io::Result<usize> {
        let Some(agent) = self.running() else {
            return Ok(0);
        };
        let ended = crate::processes::running(&silt_os::processes()?, agent, command, nth);
        for pid in &ended {
            let _ = silt_os::kill(*pid);
        }
        Ok(ended.len())
    }

    /// Which of `commands`, left running in the background, any of the
    /// agent's processes still runs, each as [`Self::stop_command`] finds
    /// it. Before the agent started, all are taken to run. It reads the
    /// machine's processes, so it blocks.
    pub fn commands_running(&self, commands: &[String]) -> std::io::Result<Vec<bool>> {
        let Some(agent) = self.running() else {
            return Ok(vec![true; commands.len()]);
        };
        let processes = silt_os::processes()?;
        Ok(commands.iter().map(|command| !crate::processes::running(&processes, agent, command, 0).is_empty()).collect())
    }

    /// Ends the agent and everything it started at once, for when nothing
    /// will be left to hear it end, as the daemon exits. It blocks.
    pub fn end_now(&self) {
        if let Some(agent) = self.running() {
            end_tree(agent);
        }
    }
}

/// Ends the agent `group` started with `own_group`, and what it left running
/// in groups of its own, as a command in the background may be, which would
/// outlive its group. It reads the machine's processes, so it blocks.
fn end_tree(group: u32) {
    let left = silt_os::processes().map(|processes| crate::processes::under(&processes, group)).unwrap_or_default();
    silt_os::kill_tree(group);
    for pid in left {
        let _ = silt_os::kill(pid);
    }
}

/// Starts the agent; events arrive on `events` until [`Event::Exited`].
pub fn start(start: Start, events: mpsc::UnboundedSender<Event>) -> AgentHandle {
    let wait = if start.sign_in_first.is_some() { SIGN_IN_WAIT } else { START_WAIT };
    start_within(start, events, wait)
}

/// How long an agent may take to open its session, or to ask for a sign-in.
/// Offline, `npx` and some agents wait on the network with no end, and the
/// thread would show it starting forever. Generous, as `npx` may first
/// download the agent.
const START_WAIT: std::time::Duration = std::time::Duration::from_secs(180);

/// [`START_WAIT`] for an agent asked to sign in first, which waits on the
/// person signing in in a browser.
const SIGN_IN_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

fn start_within(start: Start, events: mpsc::UnboundedSender<Event>, wait: std::time::Duration) -> AgentHandle {
    let (commands, receiver) = mpsc::unbounded_channel();
    let (stop, stopped) = watch::channel(false);
    let pid = Arc::new(Mutex::new(None));
    let started = pid.clone();
    // Everything goes through one channel, so the end comes after what came before it.
    let (told, mut telling) = mpsc::unbounded_channel();
    let (opened, opening) = watch::channel(false);
    tokio::spawn(async move {
        while let Some(event) = telling.recv().await {
            if matches!(event, Event::Ready { .. } | Event::SignIn(_)) {
                opened.send_replace(true);
            }
            let exited = matches!(event, Event::Exited);
            if events.send(event).is_err() || exited {
                break;
            }
        }
    });
    tokio::spawn(async move {
        if let Err(error) = run(start, told.clone(), receiver, stopped, started, opening, wait).await {
            let _ = told.send(Event::Failed(Arc::new(error)));
        }
        let _ = told.send(Event::Exited);
    });
    AgentHandle { commands, stop: Arc::new(stop), pid }
}

/// How long a prompt waits on the agent to take the modes and settings
/// asked for before it, so one that never answers doesn't hold it forever.
const SETTLING: std::time::Duration = std::time::Duration::from_secs(30);

/// The mode and setting changes the agent hasn't answered yet. A prompt
/// waits for them: an agent that handles requests at once, as Copilot does,
/// would otherwise start the turn on what it had, such as its own default
/// model, which the person may not have access to.
#[derive(Default)]
pub(crate) struct Changing(Vec<oneshot::Receiver<()>>);

impl Changing {
    /// A change asked for, taken as answered once the sender it gives is dropped.
    pub(crate) fn asked(&mut self) -> oneshot::Sender<()> {
        let (answered, waited) = oneshot::channel();
        self.0.push(waited);
        answered
    }

    pub(crate) async fn settled(&mut self) {
        let all = futures::future::join_all(self.0.drain(..));
        if tokio::time::timeout(SETTLING, all).await.is_err() {
            tracing::warn!("the agent didn't answer a change of mode or setting; prompting all the same");
        }
    }
}

pub(crate) fn label<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_default()
}

/// An image block's bytes, or none when its base64 doesn't decode.
pub(crate) fn image_of(mime: &str, data: &str) -> Option<ToolImage> {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
    (!data.is_empty()).then(|| ToolImage { mime: mime.to_owned(), data })
}

/// A suggested prompt's text, or none when it says nothing.
pub(crate) fn suggested(text: String) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// What a session in either protocol starts from: how the agent was
/// started, where its events go, and the daemon's commands, which the
/// session the agent settles on takes.
#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) start: Start,
    pub(crate) events: mpsc::UnboundedSender<Event>,
    pub(crate) commands: Arc<Mutex<Option<mpsc::UnboundedReceiver<Command>>>>,
}

type Outgoing = Pin<Box<dyn AsyncWrite + Send>>;
type Incoming = Pin<Box<dyn AsyncRead + Send>>;

async fn run(
    mut start: Start,
    events: mpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedReceiver<Command>,
    mut stopped: watch::Receiver<bool>,
    pid: Arc<Mutex<Option<u32>>>,
    mut opened: watch::Receiver<bool>,
    wait: std::time::Duration,
) -> Result<(), HostError> {
    let commands = Arc::new(Mutex::new(Some(commands)));
    loop {
        let resuming = start.driver == Driver::ClaudeStreamJson && start.load.is_some();
        let (result, stderr) =
            match spawned(start.clone(), events.clone(), commands.clone(), &mut stopped, pid.clone(), &mut opened, wait).await {
                Ok(ended) => ended,
                Err(error) => (Err(error), String::new()),
            };
        // Claude Code can't resume a session made on another machine, and
        // says so only by ending: it starts again on a new one, which the
        // daemon primes as it does any session not loaded.
        let said = match &result {
            Err(error) => format!("{error}\n{stderr}"),
            Ok(()) => stderr,
        };
        if resuming && !*stopped.borrow() && crate::claude_stream::not_resumed(&said) {
            start = crate::claude_stream::fresh(start);
            continue;
        }
        return result;
    }
}

/// One run of the agent's process: how its session ended, and the end of
/// what it wrote to stderr; an error if it didn't start.
async fn spawned(
    start: Start,
    events: mpsc::UnboundedSender<Event>,
    commands: Arc<Mutex<Option<mpsc::UnboundedReceiver<Command>>>>,
    stopped: &mut watch::Receiver<bool>,
    pid: Arc<Mutex<Option<u32>>>,
    opened: &mut watch::Receiver<bool>,
    wait: std::time::Duration,
) -> Result<(Result<(), HostError>, String), HostError> {
    let mut command = tokio::process::Command::new(silt_os::program_in(&start.program, &start.env));
    // Its own process group, so stopping it stops what it started too,
    // such as the agent `npx` runs.
    silt_os::own_group(&mut command);
    let mut child = command
        .args(&start.args)
        // Only what the daemon chose to pass: see `registry::agent_environment`.
        .env_clear()
        .envs(start.env.iter().map(|(key, value)| (key, value)))
        .envs(
            match start.driver {
                Driver::ClaudeStreamJson => &crate::claude_stream::ENV[..],
                Driver::Acp | Driver::CodexAppServer => &[],
            }
            .iter()
            .copied(),
        )
        .current_dir(&start.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|source| HostError::Spawn { program: start.program.clone(), source })?;
    let group = child.id();
    if group.is_some() {
        *pid.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = group;
    }
    let told = events.clone();
    let _ = told.send(Event::Milestone(Milestone::Spawned { pid: group }));
    let tail = Arc::new(Mutex::new(crate::stderr::Tail::default()));
    let passing = child.stderr.take().map(|stderr| crate::stderr::pass_on(stderr, tail.clone()));
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let driver = start.driver;
    let shared = Shared { start, events, commands };
    let session: Pin<Box<dyn std::future::Future<Output = Result<(), HostError>> + Send>> = match driver {
        Driver::Acp => Box::pin(acp(shared, stdin, stdout)),
        Driver::CodexAppServer => Box::pin(crate::codex_app::serve(shared, stdin, stdout)),
        Driver::ClaudeStreamJson => Box::pin(crate::claude_stream::serve(shared, stdin, stdout)),
    };
    // The agent may die without closing the connection cleanly; its exit
    // ends the session either way.
    let (result, exited) = tokio::select! {
        result = session => (result, None),
        status = child.wait() => match status {
            Ok(status) if status.success() => (Ok(()), Some(status)),
            Ok(status) => (Err(HostError::Exited(status)), Some(status)),
            Err(error) => (Err(HostError::Wait(error)), None),
        },
        _ = stopped.wait_for(|stopped| *stopped) => (Ok(()), None),
        () = async {
            if tokio::time::timeout(wait, opened.wait_for(|opened| *opened)).await.is_ok() {
                std::future::pending::<()>().await;
            }
        } => (Err(HostError::NotStarted(wait)), None),
    };
    // An agent not asked to stop is likely exiting as its connection ends:
    // its own exit says more of how it ended than the kill would.
    let exited = match exited {
        None if !*stopped.borrow() => tokio::time::timeout(EXITING, child.wait()).await.ok().and_then(Result::ok),
        exited => exited,
    };
    if let Some(group) = group {
        let _ = tokio::task::spawn_blocking(move || end_tree(group)).await;
    }
    let _ = child.kill().await;
    // What it left running may hold its stderr open past its end.
    if let Some(passing) = passing {
        let _ = tokio::time::timeout(STDERR_DRAINED, passing).await;
    }
    let stderr = tail.lock().unwrap_or_else(std::sync::PoisonError::into_inner).text();
    let _ = told.send(Event::Milestone(Milestone::Ended { exited, stderr: stderr.clone() }));
    Ok((result, stderr))
}

/// The session with an agent that speaks ACP.
async fn acp(shared: Shared, stdin: tokio::process::ChildStdin, stdout: tokio::process::ChildStdout) -> Result<(), HostError> {
    let mut transport: Option<ByteStreams<Outgoing, Incoming>> =
        Some(ByteStreams::new(Box::pin(stdin.compat_write()), Box::pin(stdout.compat())));
    let (v1, v2) = (shared.clone(), shared);
    Client
        .protocol_connector()
        .with_v2(move || crate::v2::V2(v2.clone()))
        .with_v1(move || crate::v1::V1(v1.clone()))
        // Silt's v1 `initialize` says what its v2 one does, so an agent that
        // answers with v1 goes on over the same connection; were it asked
        // for another, nothing would answer it and the session would end.
        .connect_to(move || {
            transport.take().unwrap_or_else(|| {
                ByteStreams::new(Box::pin(futures::io::sink()) as Outgoing, Box::pin(futures::io::empty()) as Incoming)
            })
        })
        .await
        .map_err(HostError::Protocol)
}

/// How long an agent whose connection ended has to exit by itself.
const EXITING: std::time::Duration = std::time::Duration::from_millis(200);
/// How long an agent's end waits for the last of its stderr.
const STDERR_DRAINED: std::time::Duration = std::time::Duration::from_secs(1);

/// The tokens per second an agent tells in a usage update's `_meta`, as
/// `{"silt": {"tokensPerSecond": n}}`.
pub(crate) fn speed_of(meta: Option<&serde_json::Map<String, serde_json::Value>>) -> Option<u32> {
    let speed = meta?.get("silt")?.get("tokensPerSecond")?.as_u64()?;
    u32::try_from(speed).ok().filter(|speed| *speed > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> Start {
        Start {
            program: "npx".into(),
            args: vec!["@github/copilot".into(), "--acp".into()],
            env: Vec::new(),
            cwd: PathBuf::from("/work"),
            mcp: Some(McpStart {
                command: PathBuf::from("/bin/silt"),
                args: vec!["mcp".into(), "--token".into(), "t".into()],
                env: vec![("SILT_HOME".into(), "/data".into())],
            }),
            computer: None,
            servers: Vec::new(),
            load: None,
            sign_in_first: None,
            memory: None,
            instructions: None,
            deny_read: Vec::new(),
            driver: Driver::Acp,
        }
    }

    #[test]
    fn copilot_gets_silts_mcp_server_on_its_command_line() {
        let start = start().for_agent("github-copilot-cli");
        assert!(start.mcp.is_none(), "it would refuse it in session/new");
        let [acp, pinned, flag, config] = &start.args[1..] else { panic!("{:?}", start.args) };
        assert_eq!((acp.as_str(), flag.as_str()), ("--acp", "--additional-mcp-config"));
        assert_eq!(pinned, "--no-auto-update", "it stays the version Silt checked");
        let config: Value = serde_json::from_str(config).expect("json");
        assert_eq!(
            config["mcpServers"]["silt"],
            serde_json::json!({
                "type": "local",
                "command": "/bin/silt",
                "args": ["mcp", "--token", "t"],
                "env": {"SILT_HOME": "/data"},
                "tools": ["*"],
            })
        );
    }

    #[test]
    fn copilot_gets_the_computer_server_and_the_persons_on_its_command_line_too() {
        let computer =
            McpStart { command: PathBuf::from("/bin/silt"), args: vec!["mcp".into(), "--computer".into()], env: Vec::new() };
        let blender = McpStart {
            command: PathBuf::from("/bin/silt"),
            args: vec!["mcp".into(), "--server".into(), "blender".into()],
            env: Vec::new(),
        };
        let start = Start { computer: Some(computer), servers: vec![("blender".into(), blender)], ..start() }
            .for_agent("github-copilot-cli");
        assert!(start.computer.is_none() && start.servers.is_empty(), "none left for session/new");
        let config: Value = serde_json::from_str(start.args.last().expect("config")).expect("json");
        assert_eq!(config["mcpServers"]["computer"]["args"], serde_json::json!(["mcp", "--computer"]));
        assert_eq!(config["mcpServers"]["silt"]["args"], serde_json::json!(["mcp", "--token", "t"]));
        assert_eq!(config["mcpServers"]["blender"]["args"], serde_json::json!(["mcp", "--server", "blender"]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_that_never_opens_its_session_is_given_up_on() {
        let never = Start {
            program: "sleep".into(),
            args: vec!["600".into()],
            env: Vec::new(),
            cwd: std::env::temp_dir(),
            mcp: None,
            ..start()
        };
        let (events, mut received) = mpsc::unbounded_channel();
        let _handle = start_within(never, events, std::time::Duration::from_millis(300));
        let mut next = async || tokio::time::timeout(std::time::Duration::from_secs(10), received.recv()).await.expect("in time");
        assert!(matches!(next().await, Some(Event::Milestone(Milestone::Spawned { pid: Some(_) }))));
        let ended = next().await;
        assert!(matches!(ended, Some(Event::Milestone(Milestone::Ended { exited: None, .. }))), "ended by Silt: {ended:?}");
        let failed = next().await;
        assert!(matches!(failed, Some(Event::Failed(error)) if matches!(*error, HostError::NotStarted(_))));
        assert!(matches!(next().await, Some(Event::Exited)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_that_exits_says_how_with_the_end_of_its_stderr() {
        let failing = Start {
            program: "sh".into(),
            args: vec!["-c".into(), "echo 'no credentials found' >&2; exit 3".into()],
            env: Vec::new(),
            cwd: std::env::temp_dir(),
            mcp: None,
            ..start()
        };
        let (events, mut received) = mpsc::unbounded_channel();
        let _handle = start_within(failing, events, std::time::Duration::from_secs(10));
        let ended = loop {
            match tokio::time::timeout(std::time::Duration::from_secs(10), received.recv()).await.expect("in time") {
                Some(Event::Milestone(Milestone::Ended { exited, stderr })) => break (exited, stderr),
                Some(_) => {}
                None => panic!("it ends"),
            }
        };
        assert_eq!(ended.0.and_then(|status| status.code()), Some(3));
        assert_eq!(ended.1, "no credentials found");
    }

    #[test]
    fn other_agents_get_silts_mcp_server_in_the_session() {
        let start = start().for_agent("claude-acp");
        assert!(start.mcp.is_some());
        assert_eq!(start.args, ["@github/copilot", "--acp"]);
    }
}
