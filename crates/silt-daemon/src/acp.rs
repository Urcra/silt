//! Agents the web UI starts over ACP (ADR 0014): one per thread, run in the
//! thread's checkout on this machine and recorded as a session of the `acp`
//! adapter, so history, search, forks and handoffs treat it like any other.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use silt_acp::registry::{self, AgentInfo};
use silt_acp::{Accepts, AgentHandle, Attachment, Command, Permission, Question, Start, Update};
use silt_agents::{TaskStatus, acp};
use silt_log::{Author, ConvOp, Op, SessionFile};
use silt_proto::AgentState;
use silt_store::CheckoutId;
use silt_types::ThreadId;
use tokio::sync::mpsc;
use tracing::warn;

use crate::core::{Core, CoreError, Event};
use crate::protocol::{
    AgentChoice, AgentChoices, AgentStatus, CloneInfo, ContextUse, PermissionAsked, Preset, PromptAttachment, StartOptions,
    TextKind,
};
use crate::sessions::NewSession;

mod lifecycle;
mod sign_in;
mod transcript;

pub(crate) use lifecycle::without_urls;
pub(crate) use sign_in::AccountSignIn;

/// Outcome of [`Core::prepare_thread_prompt`]: either delivered to a running
/// agent or ready to restart the thread's stopped agent via `start_agent`.
pub(crate) enum PreparedPrompt {
    Done(crate::protocol::ThreadPromptReply),
    Start { thread: String, agent: String, options: Box<StartOptions> },
}

fn run_start_error(run: &AcpRun) -> Option<silt_proto::StartErrorKind> {
    if run.sign_in.is_some() {
        return Some(silt_proto::StartErrorKind::SignInRequired);
    }
    if run.state == AgentState::Error || (!run.ready_once && run.state == AgentState::Stopped && run.error.is_some()) {
        return run.error.as_deref().map(|err| silt_proto::classify_start_error(err, false));
    }
    None
}

pub(crate) struct AcpRun {
    run: u64,
    pub(crate) info: AgentInfo,
    /// The account it runs on (ADR 0230).
    pub(crate) account: silt_workspace::AccountName,
    /// How it was started ([`Launch::source`]), which what it offers is
    /// kept with; empty until it is.
    source: String,
    /// What it said since its last tool call: at its turn's end, its last
    /// message, which an asked agent reports back (ADR 0120).
    pub(crate) last_said: String,
    /// What its sandbox reaches and the run's token, when it runs in Silt's
    /// sandbox, for starting it again the same way (ADR 0093).
    pub(crate) sandbox: Option<(silt_workspace::Reach, String, String)>,
    /// The Copilot sign-in chosen for its sandbox's gateway, which a restart
    /// for a granted folder or an added MCP server keeps rather than asking
    /// again. It goes when the agent stops, a session token with it.
    copilot: Option<sign_in::CopilotAuth>,
    /// Whether its thread had added computer use when it started, which it
    /// keeps until it starts again (ADR 0161).
    pub(crate) computer: bool,
    /// The folders granted to it that its sandbox was started with
    /// (ADR 0102).
    pub(crate) folders: std::collections::BTreeMap<String, bool>,
    /// The ports granted to it that its sandbox was started with (ADR 0234).
    pub(crate) ports: crate::folders::Ports,
    /// The run's token, for its MCP server and its gateway.
    pub(crate) token: String,
    /// The workspace it started in, whose environment it starts with again.
    workspace: silt_workspace::WorkspaceId,
    /// Auto's check of its calls, where it has no auto mode of its own
    /// (ADR 0132).
    pub(crate) auto: crate::judges::AutoState,
    /// What to tell it once it's restarted with other folders.
    resume_note: Option<String>,
    checkout_id: CheckoutId,
    pub(crate) checkout: PathBuf,
    handle: Option<AgentHandle>,
    /// Commands given before the agent was up.
    queued: Vec<Command>,
    /// The local model Claude Code runs on, chosen when it started (ADR 0092).
    local_model: Option<silt_llm::ModelId>,
    session: Option<String>,
    /// An earlier session of the same agent to load, by its own id.
    load: Option<(String, String)>,
    /// The conversation so far, for the first prompt of a session that
    /// could not be loaded.
    primer: Option<String>,
    state: AgentState,
    text: String,
    thought: String,
    /// When the thought being streamed began, which its record keeps.
    thought_ms: i64,
    pub(crate) asking: Vec<Permission>,
    /// Questions the agent asked and waits on.
    questions: Vec<Question>,
    /// When each of `asking` and `questions` was put to the person.
    waits: lifecycle::Waits,
    context: Option<ContextUse>,
    /// Whether this run has completed ACP initialization at least once (ADR 0220).
    ready_once: bool,
    error: Option<String>,
    /// Each running tool call's output so far, to tell browsers what's new.
    tool_output: HashMap<String, String>,
    /// The images the last update of each running call that gave any gave,
    /// kept with its result when it ends.
    tool_images: HashMap<String, Vec<silt_acp::ToolImage>>,
    /// What to tell the agent once the turn being cancelled for it ends,
    /// with the files it came with.
    steering: Option<(String, Given)>,
    /// The agent adds a steer to the turn it runs, over `_session/steering`
    /// or, as Claude Code, by queueing a prompt sent while it works, so a
    /// steer needn't cancel it (ADR 0111, ADR 0138).
    pub(crate) steers: bool,
    /// Steers that found no turn running, each to send as a prompt in turn.
    steered: Vec<String>,
    /// The person's steers on their way to the agent, until it takes them
    /// in, which the thread shows waiting.
    waiting_steers: Vec<String>,
    /// Steers a cancel left to send once the turn ends, before the agent
    /// took them in: what it says of them after is its last word on them.
    resent_steers: Vec<String>,
    /// Files steered in, by the text the agent was sent: a steer carries
    /// only text, so they go as saved files it's told of.
    steer_files: HashMap<String, SteerFiles>,
    /// Each tool call's kind as the agent announced it, for permission
    /// requests that don't repeat it.
    tool_kinds: HashMap<String, String>,
    /// Each tool call's title and input as last recorded, so an update
    /// that says no more is left out.
    tool_said: HashMap<String, (String, Option<serde_json::Value>)>,
    /// A subagent's message so far, by the call that started it; it is
    /// recorded apart from the agent's own.
    within: Option<(String, String)>,
    modes: Option<silt_acp::Modes>,
    settings: Vec<silt_acp::Setting>,
    commands: Vec<silt_acp::SlashCommand>,
    /// The prompt the agent predicts the person sends next, until they
    /// prompt or it works again.
    suggestion: Option<String>,
    /// Settings chosen before the agent was up, by id and value, set once it
    /// says which it offers.
    chosen_settings: Vec<(String, String)>,
    /// The turn running is a Plan first one.
    planning: bool,
    /// The agent puts its plan to the person itself, so a turn it ends
    /// while planning isn't one to approve.
    presents_plans: bool,
    /// The mode Plan first switched away from, to go back to once the plan
    /// is approved.
    back_to: Option<String>,
    /// The prompt to send once the agent is ready.
    first: Option<First>,
    accepts: Accepts,
    /// The merge request whose change guide this turn writes, and what the
    /// agent has said in it so far (ADR 0025).
    guiding: Option<(silt_types::DeltaId, String)>,
    /// The agent says when it works and stops (ACP v2), so work it takes up
    /// by itself runs like a prompt's turn (ADR 0050).
    reports_work: bool,
    /// An agent that doesn't say when it works went on by itself: it works
    /// until it has been quiet a while, as nothing else says it stopped.
    own_turn: bool,
    /// The agent says when all it took up is done, as Copilot: a turn of
    /// its own ends then, and a pause in it doesn't end it.
    settles: bool,
    /// When the agent last said something.
    said_at: Option<Instant>,
    /// How many entries the history had when what `text` or `thought` holds
    /// began.
    said_after: Option<usize>,
    /// When browsers were last told how the agent stands in full, which
    /// words streamed tell them only now and then.
    status_told_at: Option<Instant>,
    /// Tool calls the agent started and hasn't finished.
    calls_running: HashSet<String>,
    /// The docs and sheets the agent wrote this turn, each kept as a version
    /// when the turn ends (ADR 0077).
    pub(crate) edited: std::collections::BTreeSet<String>,
    /// What each call is, as a person names it: its command, or its
    /// subagent's description, by the call.
    labels: HashMap<String, String>,
    /// What ended between turns, such as a command left in the background,
    /// which is likely what the agent goes on about when it goes on by
    /// itself.
    woke_by: Vec<String>,
    /// Commands left running in the background, by the agent's id for each.
    background: HashMap<String, Background>,
    /// Subagents running, by the call that started each, which may go on
    /// after the turn.
    subagents: HashMap<String, Subagent>,
    /// How many commands and subagents the thread list was last told of.
    background_listed: usize,
    /// When its background commands were last looked for among its
    /// processes.
    background_checked: Instant,
    /// Background commands the person stopped, by the call that started
    /// each: the agent's later news of their end is no news.
    stopped_tasks: HashSet<String>,
    /// Subagents and background commands the person had Silt stop counting
    /// as running, by the call that started each: the agent's later news of
    /// them is no news.
    ignored_tasks: HashSet<String>,
    /// The agent's own log of the session, where Silt reads that agent's:
    /// for compactions, and the ends of background commands Claude's
    /// adapter doesn't report.
    transcript: Option<transcript::Transcript>,
    /// When the transcript was last read.
    transcript_read: Instant,
    /// Background commands whose end the transcript told, by the call that
    /// started each: the agent's later news of it is no news.
    read_ended: HashSet<String>,
    /// A command the person stopped has ended since the agent last went on,
    /// by what it ran: the agent going on now goes on about that, which
    /// they've seen to.
    hush: Option<String>,
    /// The person stopped the agent and hasn't prompted it since: what it
    /// left running in the background doesn't get to start it again.
    stopped: bool,
    /// The agent needs signing in before it goes on (ADR 0056).
    sign_in: Option<sign_in::SignIn>,
    /// The last prompt sent, as the agent was given it.
    last_prompt: Option<(String, Vec<Attachment>)>,
    /// A prompt the agent refused for want of a sign-in, to send once it is
    /// up again.
    resend: Option<(String, Vec<Attachment>)>,
}

/// A command the agent left running in the background.
struct Background {
    /// The call that started it.
    call: String,
    /// The call that started the subagent it runs for, if one does.
    parent: Option<String>,
    started: Instant,
    /// What it runs, as the agent gave it.
    command: String,
}

/// A subagent that is running.
struct Subagent {
    /// The agent's id for it, where it gave one.
    agent: Option<String>,
    /// The call that started it, if a subagent started it.
    parent: Option<String>,
}

/// How long an agent that went on by itself, and won't say when it stops,
/// is quiet, with no tool call running and nothing asked, before its turn
/// is taken to have ended. Copilot and Claude pause 2–4s between steps.
const OWN_TURN_QUIET: Duration = Duration::from_secs(5);

/// [`OWN_TURN_QUIET`] for an agent that says when it is done, should it
/// never say so: a model's answer can take this long to begin.
const OWN_TURN_SILENT: Duration = Duration::from_secs(120);

/// How often, and how long after it started, a command an agent that won't
/// say when it ends left in the background is looked for among its
/// processes.
const BACKGROUND_CHECK: Duration = Duration::from_secs(3);

/// A prompt an agent was started with.
struct First {
    prompt: String,
    plan: bool,
    attachments: Given,
    /// Who the prompt is from when it isn't the person: the agent that
    /// asked this one (ADR 0120).
    author: Option<String>,
}

/// The files a prompt came with: sent in it, or uploaded first (ADR 0121).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Given {
    pub(crate) sent: Vec<Attachment>,
    pub(crate) uploaded: Vec<crate::media::Uploaded>,
}

impl Given {
    fn is_empty(&self) -> bool {
        self.sent.is_empty() && self.uploaded.is_empty()
    }
}

/// A prompt's files as the conversation and the agent take them.
struct Files {
    /// Their names beside the session.
    attached: Vec<String>,
    media: Vec<silt_proto::view::ImageView>,
    /// Those sent in the prompt itself.
    inline: Vec<Attachment>,
    /// Those saved for the agent to read: name, type and path.
    saved: Vec<(String, String, PathBuf)>,
}

/// What a steer with files shows as, once the agent takes it.
#[derive(Debug, Clone)]
struct SteerFiles {
    said: String,
    attached: Vec<String>,
    media: Vec<silt_proto::view::ImageView>,
}

/// What the fork's agent is asked for a change guide.
const GUIDE_PROMPT: &str = "Write a change guide for the reviewers of the merge request offered from this thread: \
                            walk through what changed and why, in the order that's easiest to read, naming files and \
                            the reasons behind each choice. Don't change any files; answer with the guide alone.";

/// What a Plan first prompt starts with when the agent has no plan mode.
const PLAN_FIRST: &str = "Before you change anything, write a plan for this and stop: don't edit files or run commands \
                          that change them until I approve the plan.";

impl AcpRun {
    /// The state shown for the run: a working agent with a request or a
    /// question open waits on the person (ADR 0022).
    fn shown(&self) -> AgentState {
        if self.sign_in.is_some() {
            return AgentState::AwaitingPermission;
        }
        match self.state {
            // Awaiting input stays the plan's to approve.
            AgentState::Working if !self.asking.is_empty() || !self.questions.is_empty() || self.auto.waits_on_person() => {
                AgentState::AwaitingPermission
            }
            other => other,
        }
    }

    /// Which of the thread's runs this is.
    pub(crate) fn run_number(&self) -> u64 {
        self.run
    }

    /// Leaves `permission` for the person to answer.
    pub(crate) fn ask_person(&mut self, permission: Permission) {
        self.waits.asked(lifecycle::Asked::Permission, permission.id, Instant::now());
        self.asking.push(permission);
    }

    fn ask_question(&mut self, question: Question) {
        self.waits.asked(lifecycle::Asked::Question, question.id, Instant::now());
        self.questions.push(question);
    }

    /// Logs how long the request `id` waited on the person, now `outcome`.
    fn wait_ended(&mut self, thread: ThreadId, asked: lifecycle::Asked, id: u64, outcome: &str) {
        if let Some(waited) = self.waits.ended(asked, id, Instant::now()) {
            lifecycle::waited(&self.info.id, thread, asked, outcome, waited);
        }
    }

    /// Logs how long the permission requests still open waited, as the
    /// agent no longer waits on them.
    fn permissions_dropped(&mut self, thread: ThreadId) {
        self.asking.clear();
        for waited in self.waits.all_ended(lifecycle::Asked::Permission, Instant::now()) {
            lifecycle::waited(&self.info.id, thread, lifecycle::Asked::Permission, "cancelled", waited);
        }
    }

    /// The model it runs on, by its id and name, where it says.
    pub(crate) fn model(&self) -> Option<(String, String)> {
        let setting = self.settings.iter().find(|setting| is_model(&setting.category, &setting.id))?;
        let name =
            setting.choices.iter().find(|choice| choice.id == setting.current).map_or(&setting.current, |choice| &choice.name);
        Some((setting.current.clone(), name.clone()))
    }

    /// The model its usage is priced as: the local model it runs, else the
    /// one its model setting names.
    fn usage_model(&self) -> Option<String> {
        if let Some(model) = &self.local_model {
            return Some(model.as_str().to_owned());
        }
        let setting = self.settings.iter().find(|setting| is_model(&setting.category, &setting.id))?;
        let choice = setting.choices.iter().find(|choice| choice.id == setting.current);
        Some(model_named_by(&setting.current, choice))
    }

    /// Whether it has an auto mode of its own, which Auto moves it into
    /// rather than Silt's check (ADR 0114, ADR 0132).
    pub(crate) fn has_own_auto(&self) -> bool {
        self.modes.as_ref().is_some_and(|modes| modes.available.iter().any(|mode| mode_key(&mode.id) == "auto"))
    }

    /// How many commands and subagents it left running.
    fn in_background(&self) -> usize {
        self.background.len() + self.subagents.len()
    }

    fn plan_mode(&self) -> Option<&str> {
        self.modes.as_ref().and_then(silt_acp::plan_mode).map(|mode| mode.id.as_str())
    }

    /// Whether `mode` is the agent's default (ADR 0118).
    fn is_default(&self, mode: &str) -> bool {
        is_default_mode(mode, self.modes.as_ref().map(mode_ids).as_deref())
    }

    /// The default mode to go back to from one of the agent's own, such as
    /// Autopilot, when a preset is chosen that has no mode of its own.
    fn leaving_own_mode(&self) -> Option<String> {
        let modes = self.modes.as_ref()?;
        let ids = mode_ids(modes);
        own_mode(&modes.current, &ids, self.plan_mode()).then(|| default_mode(&ids).map(str::to_owned)).flatten()
    }

    /// Whether the agent is still where Plan first put it: in its plan
    /// mode, or told by the prompt to plan when it has none.
    fn still_planning(&self) -> bool {
        match self.plan_mode() {
            Some(plan) => self.modes.as_ref().is_some_and(|modes| modes.current == plan),
            None => true,
        }
    }
}

/// What a running agent reports, tagged with its run so a stopped one's
/// late events are ignored.
pub enum AcpEvent {
    /// The agent's handle and how it was started ([`Launch::source`]), or
    /// why it couldn't be.
    Started(Result<(AgentHandle, String), String>),
    CopilotSignIn {
        saved: bool,
        failed: bool,
    },
    Agent(silt_acp::Event),
    /// What the sign-in `token` reports (ADR 0056).
    Login {
        token: u64,
        event: silt_agents::sign_in::LoginEvent,
    },
}

/// A question as browsers and other devices are told it.
pub(crate) fn question_asked(question: &Question) -> crate::protocol::QuestionAsked {
    use crate::protocol::{ChoiceAsked, QuestionFieldAsked};
    crate::protocol::QuestionAsked {
        id: question.id,
        message: question.message.clone(),
        fields: question
            .fields
            .iter()
            .map(|field| QuestionFieldAsked {
                key: field.key.clone(),
                title: field.title.clone(),
                description: field.description.clone(),
                options: field
                    .options
                    .iter()
                    .map(|choice| ChoiceAsked {
                        value: choice.value.clone(),
                        label: choice.label.clone(),
                        description: choice.description.clone(),
                    })
                    .collect(),
                multi: field.multi,
                required: field.required,
            })
            .collect(),
    }
}

/// The tool call id a question is recorded under.
/// Why a thread can't add computer use in `workspace` (ADR 0161).
fn computer_off(workspace: &str) -> String {
    format!(
        "computer use is off in {workspace}'s rules; an owner of the workspace can allow it in Settings › Workspaces, or with `silt workspace policy {workspace} --computer virtual`"
    )
}

/// What tells `local` it has a computer (ADR 0161): the format the rules
/// chose, else `auto` for its model's own, which only it can tell, the
/// daemon's socket its calls go to outside a sandbox, and whether it may
/// ask for the person's desktop.
pub(crate) fn local_computer_env(
    chosen: Option<silt_workspace::ComputerProfile>,
    most: silt_workspace::Desktop,
    socket: &Path,
) -> Vec<(String, String)> {
    let mut env = vec![
        ("SILT_COMPUTER".to_owned(), chosen.map_or("auto", silt_workspace::ComputerProfile::as_str).to_owned()),
        ("SILT_COMPUTER_SOCKET".to_owned(), socket.to_string_lossy().into_owned()),
    ];
    if most == silt_workspace::Desktop::Host {
        env.push(("SILT_COMPUTER_HOST".to_owned(), "1".to_owned()));
    }
    env
}

fn question_call(id: u64) -> String {
    format!("question-{id}")
}

/// A question as Claude Code's `AskUserQuestion` records one, so it reads
/// back alike whichever agent asked it.
fn question_input(question: &Question) -> serde_json::Value {
    let asked: Vec<serde_json::Value> = question
        .fields
        .iter()
        .filter(|field| !optional_text(field))
        .map(|field| {
            serde_json::json!({
                "header": field.title,
                "question": asked_text(question, field),
                "multiSelect": field.multi,
                "options": field
                    .options
                    .iter()
                    .map(|choice| serde_json::json!({"label": choice.label, "description": choice.description}))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::json!({"questions": asked})
}

/// The answers to `question` as Claude Code words them in its result, by
/// each choice's label; refused when a field isn't asked or a value isn't
/// offered.
fn answer_text(question: &Question, answers: &[(String, Vec<String>)]) -> Result<String, CoreError> {
    if let Some((key, _)) = answers.iter().find(|(key, _)| !question.fields.iter().any(|field| field.key == *key)) {
        return Err(CoreError::Invalid(format!("the agent didn't ask for {key}")));
    }
    let mut said: Vec<(String, Vec<String>)> = Vec::new();
    for (index, field) in question.fields.iter().enumerate() {
        let Some((_, values)) = answers.iter().find(|(key, _)| *key == field.key) else {
            continue;
        };
        if !field.multi && values.len() > 1 {
            return Err(CoreError::Invalid(format!("{} takes one answer", field.title)));
        }
        let labels = values
            .iter()
            .map(|value| match field.options.iter().find(|choice| choice.value == *value) {
                Some(choice) => Ok(choice.label.clone()),
                None if field.options.is_empty() => Ok(value.clone()),
                None => Err(CoreError::Invalid(format!("the agent didn't offer {value} for {}", field.title))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        // A box of one's own answers the question before it.
        let of = match index.checked_sub(1).map(|before| &question.fields[before]) {
            Some(before) if optional_text(field) && !optional_text(before) => before,
            _ => field,
        };
        let asked = asked_text(question, of);
        match said.last_mut() {
            Some((last, given)) if *last == asked => given.extend(labels),
            _ => said.push((asked, labels)),
        }
    }
    let said: Vec<String> = said.iter().map(|(asked, given)| format!("\"{asked}\"=\"{}\"", given.join(", "))).collect();
    Ok(format!("User has answered your questions: {}. You can now continue with the user's answers in mind.", said.join(", ")))
}

/// What `field` asks: the form's message when it's the only question.
fn asked_text(question: &Question, field: &silt_acp::QuestionField) -> String {
    let questions = question.fields.iter().filter(|each| !optional_text(each)).count();
    if questions == 1 && !optional_text(field) {
        question.message.clone()
    } else {
        field.description.clone().unwrap_or_else(|| field.title.clone())
    }
}

/// A box for an answer of one's own beside a question, as Claude's adapter
/// follows each with, rather than a question itself.
fn optional_text(field: &silt_acp::QuestionField) -> bool {
    !field.required && field.options.is_empty()
}

/// An answer in the person's own words, as Claude Code words a result.
/// Interrupts the agent's turn to say `said` once it ends, after what earlier
/// steers left to say. What it left running in the background goes on.
fn cancel_to_say(run: &mut AcpRun, said: String, files: Given) {
    run.steering = Some(match run.steering.take() {
        Some((before, mut given)) => {
            given.sent.extend(files.sent);
            given.uploaded.extend(files.uploaded);
            (format!("{before}\n\n{said}"), given)
        }
        None => (said, files),
    });
    send(run, Command::Interrupt);
}

fn own_answer(question: &Question, text: &str) -> String {
    format!(
        "User has answered your questions: \"{}\"=\"{}\". You can now continue with the user's answers in mind.",
        question.message,
        text.trim()
    )
}

pub(crate) fn silt_exe() -> PathBuf {
    silt_os::current_exe().unwrap_or_else(|_| PathBuf::from("silt"))
}

impl AcpRun {
    /// Whether its agent is busy, or someone is to answer it: stopping it
    /// now would lose that. An idle one is started again on the next prompt.
    pub(crate) fn working(&self) -> bool {
        self.handle.is_some()
            && matches!(
                self.state,
                AgentState::Starting | AgentState::Working | AgentState::AwaitingPermission | AgentState::AwaitingInput
            )
    }

    /// Why its last turn failed, if it did.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// Takes a `local:<id>` model out of what Claude Code starts with: its
/// adapter knows only Anthropic's, so the model goes in the run's
/// environment instead (ADR 0092).
fn take_local_model(agent: &str, settings: &mut Vec<(String, String)>) -> Option<silt_llm::ModelId> {
    if silt_workspace::agent_key(agent).as_str() != "claude" {
        return None;
    }
    let at = settings.iter().position(|(id, value)| id == "model" && silt_llm::local_model(value).is_some())?;
    silt_llm::local_model(&settings.remove(at).1)
}

/// Adds the models here to Claude Code's model setting, as `local:<id>`.
fn offer_local_models(settings: &mut [crate::protocol::AgentSetting], models: &[silt_llm::Installed]) {
    let Some(setting) = settings.iter_mut().find(|setting| setting.category.as_deref() == Some("model")) else {
        return;
    };
    setting.choices.retain(|choice| silt_llm::local_model(&choice.id).is_none());
    setting.choices.extend(models.iter().map(|model| crate::protocol::AgentChoiceItem {
        id: format!("local:{}", model.id),
        name: format!("{} (local)", model.name),
        description: Some("On this machine, through Silt".to_owned()),
    }));
}

/// The agents this machine can start: those installed here, then Silt's
/// own, last so it's never the one a new thread starts with unasked.
pub(crate) fn agents_here(data_dir: &Path) -> Vec<AgentInfo> {
    let mut agents = registry::installed_here(data_dir);
    agents.push(registry::local_agent(&silt_exe()));
    agents
}

impl Core {
    /// What `local` offers: its modes, and the models downloaded here. It
    /// isn't asked, as the daemon knows.
    fn local_offer(&self) -> Seen {
        let models = self.models.installed_now();
        let choices: Vec<crate::protocol::AgentChoiceItem> = models
            .iter()
            .map(|model| crate::protocol::AgentChoiceItem {
                id: model.id.to_string(),
                name: model.name.clone(),
                description: None,
            })
            .collect();
        let available = silt_local::MODES
            .iter()
            .map(|(id, name, description)| crate::protocol::AgentChoiceItem {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                description: Some((*description).to_owned()),
            })
            .collect();
        Seen {
            modes: Some(crate::protocol::AgentModes { current: silt_local::FIRST_MODE.to_owned(), available, plan: None }),
            settings: choices
                .first()
                .map(|first| crate::protocol::AgentSetting {
                    id: "model".to_owned(),
                    name: "Model".to_owned(),
                    category: Some("model".to_owned()),
                    current: first.id.clone(),
                    choices: choices.clone(),
                })
                .into_iter()
                .collect(),
            takes: None,
            seen_ms: 0,
            presents_plans: false,
            commands: Vec::new(),
            sign_in: Vec::new(),
            source: String::new(),
        }
    }

    /// What `local` needs to reach the gateway with its run's token.
    pub(crate) async fn local_env(&self, token: &str) -> Result<Vec<(String, String)>, CoreError> {
        let mut env = vec![
            ("SILT_MODEL_URL".to_owned(), self.models.gateway().await?),
            ("SILT_MODEL_TOKEN".to_owned(), token.to_owned()),
            ("SILT_LOCAL_HOME".to_owned(), self.data_dir.join("local").to_string_lossy().into_owned()),
        ];
        env.extend(crate::models::no_proxy());
        Ok(env)
    }

    /// The agents the web UI can start. The registry's copy is brought up to
    /// date in the background the first time someone looks, not whenever a
    /// daemon starts; the bundled one answers meanwhile, and always does
    /// offline.
    pub(crate) fn acp_agents(&mut self) -> AgentChoices {
        if !self.registry_checked {
            self.registry_checked = true;
            if crate::network::allowed(&self.data_dir).agent_registry {
                tokio::spawn(registry::refresh(self.data_dir.clone()));
            }
        }
        let mut clones: Vec<CloneInfo> =
            self.clones.iter().map(|(repo, path)| CloneInfo { repo: repo.clone(), path: path.clone() }).collect();
        // A multi-repo project starts its threads in its folder (ADR 0225).
        clones.extend(
            self.multi_projects
                .values()
                .filter_map(|record| Some(CloneInfo { repo: record.project.clone(), path: record.folder.clone()? })),
        );
        clones.sort_by(|a, b| a.repo.cmp(&b.repo));
        let mut seen = read_seen(&self.data_dir);
        let now = now_ms();
        let installed = agents_here(&self.data_dir);
        // What each offers as last seen here, else as Silt knows it; one not asked lately, or started another way since, is asked again, behind the answer.
        let asking = std::env::var_os("SILT_ASK_AGENTS").is_none_or(|value| value != "0");
        while self.probes.try_join_next().is_some() {}
        let programs = asking.then(programs_here);
        let to_ask: Vec<(&AgentInfo, Launch, String)> = installed
            .iter()
            .filter(|agent| agent.id != registry::LOCAL_AGENT)
            .filter_map(|agent| {
                let programs = programs.as_ref()?;
                let launch = Launch::of(agent, &self.data_dir);
                let source = launch.source(agent, programs);
                ask_now(seen.get(&agent.id), &source, self.asked.get(&agent.id), now).then_some((agent, launch, source))
            })
            .collect();
        let round = std::sync::Arc::new(std::sync::Mutex::new(lifecycle::Round::new(to_ask.len(), Instant::now())));
        for (agent, launch, source) in to_ask {
            self.asked.insert(agent.id.clone(), (now, source.clone()));
            let (events, info, data_dir, ending) =
                (self.events.clone(), agent.clone(), self.data_dir.clone(), self.ending.subscribe());
            self.probes.spawn(probe_agent(events, info, (launch, source), data_dir, ending, round.clone()));
        }
        AgentChoices {
            agents: installed
                .into_iter()
                .map(|agent| {
                    let accounts = account_offers(&seen, &agent.id);
                    let offered =
                        if agent.id == registry::LOCAL_AGENT { Some(self.local_offer()) } else { seen.remove(&agent.id) };
                    let Seen { modes, mut settings, takes, commands, .. } = offered.unwrap_or_else(|| {
                        silt_acp::built_in(&agent.id).map_or_else(Seen::default, |(modes, settings)| Seen {
                            modes: Some((&modes).into()),
                            settings: settings.iter().map(Into::into).collect(),
                            takes: None,
                            seen_ms: 0,
                            presents_plans: false,
                            commands: Vec::new(),
                            sign_in: Vec::new(),
                            source: String::new(),
                        })
                    });
                    if silt_workspace::agent_key(&agent.id).as_str() == "claude" {
                        offer_local_models(&mut settings, &self.models.installed_now());
                    }
                    // Only the public registry lists it, at a version Silt hasn't checked (ADR 0142).
                    let description = if agent.unverified {
                        format!("Not checked by Silt yet. {}", agent.description).trim_end().to_owned()
                    } else {
                        agent.description
                    };
                    AgentChoice {
                        id: agent.id,
                        name: agent.name,
                        description,
                        modes,
                        settings,
                        takes_images: takes.map(|takes| takes.images),
                        takes_files: takes.map(|takes| takes.files),
                        commands,
                        accounts,
                    }
                })
                .collect(),
            clones,
            cloud_agents: crate::cloud::cloud_agents(),
        }
    }

    /// Keeps what an agent said it offers when asked, and tells the web UI.
    pub(crate) fn agent_probed(&mut self, agent: String, offered: Option<Offered>) {
        let Some(Offered { modes, settings, accepts, source }) = offered else {
            return;
        };
        let seen = Seen {
            modes: modes.as_ref().map(Into::into),
            settings: settings.iter().map(Into::into).collect(),
            takes: Some(accepts.into()),
            seen_ms: now_ms(),
            presents_plans: false,
            commands: Vec::new(),
            sign_in: Vec::new(),
            source,
        };
        self.keep_seen(agent, seen);
        self.announce(crate::protocol::BusEvent::Agents);
    }

    fn keep_seen(&self, agent: String, mut kept: Seen) {
        let mut seen = read_seen(&self.data_dir);
        // Asking what an agent offers shows neither how it plans nor its commands.
        if let Some(old) = seen.get(&agent) {
            kept.presents_plans |= old.presents_plans;
            if kept.commands.is_empty() {
                kept.commands.clone_from(&old.commands);
            }
            if kept.sign_in.is_empty() {
                kept.sign_in.clone_from(&old.sign_in);
            }
        }
        seen.insert(agent, kept);
        let written = serde_json::to_vec_pretty(&seen)
            .map_err(std::io::Error::other)
            .and_then(|json| std::fs::write(self.data_dir.join(SEEN), json));
        if let Err(error) = written {
            warn!(%error, "could not keep the agent's modes and settings");
        }
    }

    /// Keeps the thread's agent's modes and settings as it lists them now, for
    /// a new thread to offer before that agent runs again.
    fn remember_seen(&self, thread: ThreadId) {
        let Some(run) = self.acp.get(&thread) else {
            return;
        };
        let seen = Seen {
            modes: run.modes.as_ref().map(Into::into),
            settings: run.settings.iter().map(Into::into).collect(),
            takes: Some(run.accepts.into()),
            seen_ms: now_ms(),
            presents_plans: run.presents_plans,
            commands: run.commands.iter().map(Into::into).collect(),
            sign_in: Vec::new(),
            source: run.source.clone(),
        };
        // An account's plan may offer other models than another's (ADR 0230).
        self.keep_seen(seen_key(&run.info.id, &run.account), seen);
    }

    /// Starts `agent` in the thread's checkout, making one from a known
    /// clone if this machine has none, or in a new thread of `clone`.
    pub(crate) async fn acp_start(
        &mut self,
        thread: Option<&str>,
        clone: Option<&Path>,
        agent: &str,
        options: StartOptions,
    ) -> Result<String, CoreError> {
        let plan = self.acp_start_plan(thread, clone, agent, options)?;
        let placed = match self.placed_already(&plan.place).await? {
            Some(placed) => placed,
            None => self.place_agent(plan.place.clone()).await?,
        };
        self.acp_start_placed(plan, placed).await
    }

    /// Finds an ACP agent by exact registry id, CLI alias (e.g. `claude`,
    /// `agy`, `codex`), or display name (ADR 0220).
    pub(crate) fn resolve_acp_agent(&self, wanted: &str) -> Option<registry::AgentInfo> {
        let all: Vec<registry::AgentInfo> =
            std::iter::once(registry::local_agent(&silt_exe())).chain(registry::all(&self.data_dir)).collect();
        let trimmed = wanted.trim();
        let lower = trimmed.to_ascii_lowercase();
        all.iter()
            .find(|candidate| candidate.id == trimmed)
            .or_else(|| all.iter().find(|candidate| candidate.id.eq_ignore_ascii_case(&lower)))
            .or_else(|| all.iter().find(|candidate| candidate.clis.iter().any(|cli| cli.eq_ignore_ascii_case(&lower))))
            .or_else(|| all.iter().find(|candidate| candidate.name.eq_ignore_ascii_case(&lower)))
            .cloned()
    }

    /// The agent's side's first part of starting an agent: what's asked is
    /// checked, and where the agent is to run is named for the files' side
    /// to make ready (ADR 0169).
    pub(crate) fn acp_start_plan(
        &mut self,
        thread: Option<&str>,
        clone: Option<&Path>,
        agent: &str,
        mut options: StartOptions,
    ) -> Result<StartPlan, CoreError> {
        let info = self.resolve_acp_agent(agent).ok_or_else(|| CoreError::Invalid(format!("no agent called {agent}")))?;
        if options.prompt.as_ref().is_some_and(|prompt| prompt.trim().is_empty()) {
            return Err(CoreError::Invalid("the first prompt is empty".into()));
        }
        if options.prompt.is_none() && !options.attachments.is_empty() {
            return Err(CoreError::Invalid("attached files go with the first prompt".into()));
        }
        if options.labels.len() > silt_log::MAX_LABELS {
            return Err(CoreError::Invalid(format!("at most {} labels per thread", silt_log::MAX_LABELS)));
        }
        for (key, value) in &options.labels {
            if !silt_log::is_valid_label_key(key) {
                return Err(CoreError::Invalid(format!(
                    "invalid label key {key:?}; use 1-32 chars of [a-z0-9._-] starting with [a-z0-9]"
                )));
            }
            if !silt_log::is_valid_label_value(value) {
                return Err(CoreError::Invalid(format!(
                    "invalid label value {value:?}; use 1-64 non-whitespace chars without commas"
                )));
            }
        }
        let workspace = self.start_workspace(thread, clone, options.workspace.as_deref())?;
        let chosen = options.preset.is_some();
        let asked = options.preset.or_else(|| match (thread, options.chat) {
            (Some(selector), _) => self.find_thread(selector).ok().map(|thread| self.preset(thread)),
            (None, true) => Some(crate::chats::settings(&self.data_dir).preset),
            (None, false) => Some(Preset::default()),
        });
        let on_local_model = options.settings.iter().any(|(id, value)| id == "model" && silt_llm::local_model(value).is_some());
        let sandbox = options.sandbox.or_else(|| {
            thread.and_then(|selector| self.find_thread(selector).ok()).and_then(|thread| self.sandbox_choice(thread))
        });
        let named = match crate::accounts::named(options.account.as_deref())? {
            Some(name) => Some(name),
            None => thread.and_then(|selector| self.find_thread(selector).ok()).and_then(|thread| self.thread_account(thread)),
        };
        let (allowed, reach, account) = self.check_acp_start(
            &workspace,
            &info,
            asked,
            chosen,
            options.mode.as_deref(),
            on_local_model,
            sandbox,
            named.as_ref(),
        )?;
        if options.computer == Some(true)
            && !silt_workspace::ComputerRules::of(&self.effective_policy(&workspace)).allows_adding()
        {
            return Err(CoreError::Invalid(computer_off(&workspace.name)));
        }
        let isolated = thread
            .and_then(|selector| self.find_thread(selector).ok())
            .is_some_and(|thread| self.research.role(thread).isolated());
        // A Deep Research run's own thread reaches only what its part needs (ADR 0164).
        let reach = if isolated { reach.map(crate::research::isolated_reach) } else { reach };
        if allowed != asked {
            options.preset = allowed;
        }
        let attachments = decode(std::mem::take(&mut options.attachments), &self.data_dir)?;
        let continues = options.continues.as_deref().map(|selector| self.find_thread(selector)).transpose()?;
        if continues.is_some_and(|chat| !self.is_chat(chat)) {
            return Err(CoreError::Invalid("only a chat continues in a project".into()));
        }
        if options.copy_to.is_some() && continues.is_none() {
            return Err(CoreError::Invalid("files are copied from the chat a thread continues".into()));
        }
        let copy_to = options.copy_to.as_deref().map(copy_target).transpose()?;
        if options.chat && (thread.is_some() || clone.is_some() || options.base.is_some() || options.here || continues.is_some())
        {
            return Err(CoreError::Invalid("a chat starts in a folder of its own, not in a thread or clone".into()));
        }
        let place = match (thread, clone) {
            (Some(selector), _) => {
                if options.base.is_some() || options.here || options.visibility.is_some() || continues.is_some() {
                    return Err(CoreError::Invalid(
                        "a thread keeps its checkout and visibility; those are for a new thread".into(),
                    ));
                }
                let thread = self.find_thread(selector)?;
                if self.acp.get(&thread).is_some_and(|run| run.state.running()) {
                    return Err(CoreError::Invalid("an agent is already running in this thread".into()));
                }
                Place::Thread(thread)
            }
            (None, Some(clone)) => Place::Clone { clone: clone.to_owned(), here: options.here, base: options.base.clone() },
            (None, None) if options.chat => {
                if options.preset.is_none() {
                    options.preset = Some(crate::chats::settings(&self.data_dir).preset);
                }
                Place::Chat { prompt: options.prompt.clone().unwrap_or_default(), workspace: workspace.id.as_str().to_owned() }
            }
            (None, None) => return Err(CoreError::Invalid("pick a thread or a clone to start the agent in".into())),
        };
        Ok(StartPlan { info, options, workspace, attachments, continues, copy_to, reach, place, account })
    }

    /// The files' side's part of starting an agent: the thread's checkout,
    /// with what changed in it meanwhile taken in, or a new thread's.
    pub(crate) async fn place_agent(&mut self, place: Place) -> Result<AgentPlaced, CoreError> {
        self.files_side()?;
        let (thread, checkout_id, checkout) = match place {
            Place::Thread(thread) => {
                let (checkout_id, checkout) = self.checkout_for_agent(thread).await?;
                self.take_in_what_changed_meanwhile(checkout_id).await?;
                (thread, checkout_id, checkout)
            }
            Place::Clone { clone, here, base } => {
                let created = self.create_thread(&clone, !here, false, base.as_deref()).await?;
                if let Some(commit) = created.head {
                    self.record_bundle(created.family, created.thread, &created.repo, commit, &[]).await?;
                }
                (created.thread, created.checkout_id, created.checkout)
            }
            Place::Chat { prompt, workspace } => {
                let folder = crate::chats::new_folder_in(&self.data_dir, &prompt, Some(workspace.as_str()))?;
                let created = self.create_thread(&folder, false, false, None).await?;
                (created.thread, created.checkout_id, created.checkout)
            }
        };
        Ok(AgentPlaced { thread, checkout_id, checkout })
    }

    /// The agent's place when it's a checkout the thread already has here,
    /// which the agent's side of a daemon knows of and asks no one for.
    pub(crate) async fn placed_already(&mut self, place: &Place) -> Result<Option<AgentPlaced>, CoreError> {
        let Place::Thread(thread) = place else {
            return Ok(None);
        };
        let Some(checkout) = self.checkouts.values().find(|checkout| checkout.record.thread == *thread) else {
            return Ok(None);
        };
        let (checkout_id, checkout) = (checkout.record.id, checkout.record.path.clone());
        self.take_in_what_changed_meanwhile(checkout_id).await?;
        Ok(Some(AgentPlaced { thread: *thread, checkout_id, checkout }))
    }

    /// The agent's side's second part: the agent started where the files'
    /// side made ready.
    pub(crate) async fn acp_start_placed(&mut self, plan: StartPlan, placed: AgentPlaced) -> Result<String, CoreError> {
        let StartPlan { info, mut options, workspace, attachments, continues, copy_to, reach, place, account } = plan;
        let AgentPlaced { thread, checkout_id, checkout } = placed;
        if let Some(title) = options.title.as_deref().map(str::trim).filter(|title| !title.is_empty())
            && let Some(family) = self.threads.get(&thread).map(|record| record.family)
        {
            self.append_conv(family, thread, silt_log::Author::User, silt_log::ConvOp::Title(title.to_owned())).await?;
        }
        if !options.labels.is_empty()
            && let Some(family) = self.threads.get(&thread).map(|record| record.family)
        {
            for (key, value) in std::mem::take(&mut options.labels) {
                self.append_conv(family, thread, silt_log::Author::User, silt_log::ConvOp::Label { key, value: Some(value) })
                    .await?;
            }
        }
        let isolated = self.research.role(thread).isolated();
        if let (Place::Clone { clone, .. }, Some(visibility)) = (&place, options.visibility.clone()) {
            self.register_thread_now(thread).await?;
            self.set_visibility(clone, Some(&thread.to_string()), visibility).await?;
        }
        if let Some(chat) = continues
            && let (Some(to), Some(from)) = (&copy_to, self.chat_folder_here(chat))
        {
            copy_chat_files(&from, &checkout.join(to))?;
        }
        let primer = continues.and_then(|chat| {
            self.primer(chat, &info.id).map(|transcript| {
                format!("This thread continues chat {} in this project. The chat so far:\n\n{transcript}", chat.short())
            })
        });
        if let Some(preset) = options.preset {
            self.keep_choice(thread, |record| record.preset = preset.as_str().to_owned()).await?;
        }
        if let Some(sandbox) = options.sandbox {
            let json = serde_json::to_string(&sandbox).map_err(|error| CoreError::Invalid(error.to_string()))?;
            self.keep_choice(thread, |record| record.sandbox = Some(json)).await?;
        }
        if let Some(mode) = options.mode.clone() {
            // The preset follows the mode chosen, as it does once the agent runs (ADR 0048).
            let seen = read_seen(&self.data_dir).remove(&info.id).and_then(|seen| seen.modes);
            let planning = seen.as_ref().and_then(|modes| modes.plan.as_deref()) == Some(mode.as_str());
            let ids = seen.as_ref().map(|modes| modes.available.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>());
            let follows = preset_following(&mode, planning, is_default_mode(&mode, ids.as_deref()), self.preset(thread));
            self.keep_choice(thread, |record| {
                record.mode = Some(mode);
                record.preset = follows.as_str().to_owned();
            })
            .await?;
        }
        if let Some(record) = self.agent_runs.get(&thread).filter(|record| record.agent == info.name) {
            options.settings = with_kept(std::mem::take(&mut options.settings), &record.settings);
        }
        self.next_token += 1;
        let run = self.next_token;
        // An earlier session of another account is in that account's home.
        let load = self.earlier_session(thread, &info.id).filter(|(id, _)| self.session_ran_on(thread, id, &account));
        let account_env = self.account_env(&info.id, &account)?;
        let local_model = match take_local_model(&info.id, &mut options.settings) {
            Some(model) => Some(self.models.installed(&model).await?),
            None => None,
        };
        let project = self.threads.get(&thread).map(|record| record.repo.clone());
        let token = self.mint_run_token(thread, &workspace.id, project.as_deref(), reach.is_some()).await?;
        let run_token = token.clone();
        let policy = self.workspace_policy(workspace.id.as_str());
        if let Some(computer) = options.computer {
            self.set_computer(thread, computer).await?;
        }
        let added = self.computer_added(thread);
        let computer = crate::workspaces::computer_profile(crate::workspaces::acp_computer(
            policy.as_ref(),
            &info.id,
            reach.is_some(),
            added,
        ));
        let started_as = RunStart {
            agent: &info.id,
            token: &token,
            workspace: &workspace,
            local_model: local_model.as_ref(),
            computer,
            isolated,
            account_env: &account_env,
        };
        let start = self.agent_start(thread, &checkout, load.as_ref().map(|(_, native)| native.clone()), started_as).await?;
        let presents_plans =
            silt_acp::presents_plans(&info.id) || read_seen(&self.data_dir).get(&info.id).is_some_and(|seen| seen.presents_plans);
        let kept = reach.clone().map(|reach| (reach, token.clone(), workspace.id.as_str().to_owned()));
        let relayed = match &reach {
            Some(reach) => self.relayed_for(thread, reach).await?,
            None => Vec::new(),
        };
        let (folders, ports) = if isolated { Default::default() } else { self.grants_for(thread, &token, workspace.id.as_str()) };
        let sandbox = reach.map(|reach| AcpSandbox {
            copilot: None,
            reach: crate::folders::widened(reach, &folders, &ports),
            token,
            scratch: run_scratch(&self.data_dir, thread, run),
            workspace: workspace.id.as_str().to_owned(),
            thread: thread.to_string(),
            relayed,
            isolated,
        });
        spawn_agent(self.events.clone(), thread, run, info.clone(), self.data_dir.clone(), start, Confined { sandbox, isolated });
        self.acp.insert(
            thread,
            AcpRun {
                run,
                info,
                account,
                source: String::new(),
                last_said: String::new(),
                sandbox: kept,
                copilot: None,
                computer: added,
                folders,
                ports,
                token: run_token,
                workspace: workspace.id.clone(),
                auto: crate::judges::AutoState::default(),
                resume_note: None,
                checkout_id,
                checkout,
                handle: None,
                queued: Vec::new(),
                local_model: local_model.map(|model| model.id),
                session: None,
                load,
                primer,
                state: AgentState::Starting,
                text: String::new(),
                thought: String::new(),
                thought_ms: 0,
                asking: Vec::new(),
                questions: Vec::new(),
                waits: lifecycle::Waits::default(),
                context: None,
                ready_once: false,
                error: None,
                tool_output: HashMap::new(),
                tool_images: HashMap::new(),
                steering: None,
                steers: false,
                steered: Vec::new(),
                waiting_steers: Vec::new(),
                resent_steers: Vec::new(),
                steer_files: HashMap::new(),
                tool_kinds: HashMap::new(),
                tool_said: HashMap::new(),
                within: None,
                modes: None,
                settings: Vec::new(),
                commands: Vec::new(),
                suggestion: None,
                chosen_settings: options.settings,
                planning: false,
                presents_plans,
                back_to: None,
                first: options.prompt.map(|prompt| First { prompt, plan: options.plan, attachments, author: None }),
                accepts: Accepts::default(),
                guiding: None,
                reports_work: false,
                own_turn: false,
                settles: false,
                said_at: None,
                said_after: None,
                status_told_at: None,
                calls_running: HashSet::new(),
                edited: std::collections::BTreeSet::new(),
                labels: HashMap::new(),
                woke_by: Vec::new(),
                background: HashMap::new(),
                subagents: HashMap::new(),
                background_listed: 0,
                background_checked: Instant::now(),
                transcript_read: Instant::now(),
                stopped_tasks: HashSet::new(),
                ignored_tasks: HashSet::new(),
                transcript: None,
                read_ended: HashSet::new(),
                hush: None,
                stopped: false,
                sign_in: None,
                last_prompt: None,
                resend: None,
            },
        );
        self.agent_changed(thread).await;
        Ok(thread.to_string())
    }

    /// How the thread's agent starts in `checkout` as the run `run`
    /// describes: with Silt's MCP server, and loading its session `load`
    /// when there is one. Its first start and every restart come from here,
    /// so a restart keeps its token and environment.
    async fn agent_start(
        &self,
        thread: ThreadId,
        checkout: &Path,
        load: Option<String>,
        run: RunStart<'_>,
    ) -> Result<Start, CoreError> {
        // The workspace's variables may hold what a run's isolated thread mustn't see.
        let mut env: Vec<(String, String)> = if run.isolated {
            Vec::new()
        } else {
            run.workspace.env.iter().map(|(name, value)| (name.clone(), value.clone())).collect()
        };
        // Which sign-in it runs on, isolated or not.
        env.extend(run.account_env.iter().cloned());
        if let Some(model) = run.local_model {
            env.extend(crate::models::claude_env(&self.models.gateway().await?, run.token, model));
        }
        if run.agent == registry::LOCAL_AGENT {
            env.extend(self.local_env(run.token).await?);
            let local_only = self.workspace_policy(run.workspace.id.as_str()).unwrap_or_default().local_only;
            env.push(crate::local_web::variable(&self.data_dir, local_only));
            if let Some((_, most)) = run.computer {
                let policy = self.workspace_policy(run.workspace.id.as_str()).unwrap_or_default();
                let socket = crate::paths::socket_path_in(&self.data_dir);
                env.extend(local_computer_env(silt_workspace::ComputerRules::of(&policy).profile, most, &socket));
            }
        }
        Ok(Start {
            program: String::new(),
            args: Vec::new(),
            env,
            cwd: checkout.to_path_buf(),
            mcp: Some(silt_acp::McpStart {
                command: silt_exe(),
                args: vec![
                    "mcp".into(),
                    "--thread".into(),
                    thread.to_string(),
                    "--checkout".into(),
                    checkout.to_string_lossy().into_owned(),
                    "--ui".into(),
                    "--token".into(),
                    run.token.to_owned(),
                ],
                env: mcp_env(&self.data_dir),
            }),
            computer: run.computer.map(|computer| silt_acp::McpStart {
                command: silt_exe(),
                args: crate::workspaces::computer_args(&thread.to_string(), computer, run.token),
                env: mcp_env(&self.data_dir),
            }),
            servers: if run.isolated { Vec::new() } else { self.agent_servers(run.workspace) }
                .into_iter()
                .map(|name| {
                    let args = crate::mcp_servers::proxy_args(&name, run.token);
                    (name, silt_acp::McpStart { command: silt_exe(), args, env: mcp_env(&self.data_dir) })
                })
                .collect(),
            load,
            sign_in_first: None,
            memory: None,
            instructions: None,
            deny_read: Vec::new(),
            driver: silt_acp::Driver::Acp,
        })
    }

    /// The branches a new thread of a clone this machine knows can start from.
    pub(crate) fn branches(&self, clone: &Path) -> Result<Vec<String>, CoreError> {
        if !self.clones.values().any(|known| known == clone) {
            return Err(CoreError::Invalid(format!("this machine knows no clone at {}", clone.display())));
        }
        Ok(silt_git::Repo::discover(clone)?.branches()?)
    }

    pub(crate) async fn checkout_for_agent(&mut self, thread: ThreadId) -> Result<(CheckoutId, PathBuf), CoreError> {
        if let Some(checkout) = self.checkouts.values().find(|checkout| checkout.record.thread == thread) {
            return Ok((checkout.record.id, checkout.record.path.clone()));
        }
        if self.is_chat(thread) {
            return self.check_out_chat(thread).await;
        }
        let record = &self.threads[&thread];
        let clone = self
            .clones
            .get(&record.repo)
            .cloned()
            .or_else(|| (!record.repo_root.as_os_str().is_empty()).then(|| record.repo_root.clone()))
            .ok_or_else(|| {
                CoreError::Invalid(format!("this machine knows no clone of {}; run `silt open` in one first", record.repo))
            })?;
        self.check_out_managed(thread, &clone).await
    }

    /// The last session `agent` recorded in the thread: Silt's id for it and
    /// the agent's own. A session a revert rewound past is none, as the agent
    /// would load it with the rewound turns.
    fn earlier_session(&self, thread: ThreadId, agent: &str) -> Option<(String, String)> {
        let family = self.threads.get(&thread)?.family;
        self.local_log(family)
            .iter()
            .rev()
            .filter(|delta| delta.thread == thread)
            .find_map(|delta| match &delta.op {
                Op::Conv(ConvOp::Rewound { .. }) => Some(None),
                Op::Conv(ConvOp::Native { session, line, .. }) if session.agent == acp::AGENT => {
                    acp::session_of(line).filter(|(id, _)| id == agent).map(|(_, native)| Some((session.id.clone(), native)))
                }
                _ => None,
            })
            .flatten()
    }

    /// Sends `text`, with its files, to the thread's agent when it's ready
    /// for a prompt, and queues them otherwise (ADR 0022). An agent awaiting
    /// input takes it as the answer to its plan.
    pub(crate) async fn acp_prompt_with(
        &mut self,
        selector: &str,
        text: &str,
        plan: bool,
        attachments: Given,
    ) -> Result<&'static str, CoreError> {
        let thread = self.find_thread(selector)?;
        if text.trim().is_empty() {
            return Err(CoreError::Invalid("there is nothing to send".into()));
        }
        // Under the Plan preset every new prompt plans first; a prompt to an
        // agent awaiting input answers its plan instead.
        let answering = self.acp.get(&thread).is_some_and(|run| run.state == AgentState::AwaitingInput);
        let plan = plan || (self.preset(thread) == Preset::Plan && !answering);
        // One waiting to be signed in takes it once it is.
        let ready = self
            .acp
            .get(&thread)
            .is_some_and(|run| matches!(run.state, AgentState::Idle | AgentState::AwaitingInput) && run.sign_in.is_none());
        if !ready {
            if plan {
                return Err(CoreError::Invalid("Plan first starts a turn of its own; send it once this one ends".into()));
            }
            self.enqueue_with(thread, text, attachments, false).await?;
            return Ok("queued");
        }
        let run = self.acp.get_mut(&thread).expect("checked above");
        if plan {
            plan_first(run);
        } else if let Some(mode) = run.back_to.take() {
            send(run, Command::SetMode(mode));
        }
        let me = self.own_user(thread);
        self.send_prompt(thread, &me, text, attachments).await?;
        Ok("sent")
    }

    /// A first prompt waiting on a sign-in, which may take as long as the
    /// person is away, goes to the front of the thread's stored queue, so a
    /// restart of the daemon doesn't lose it. One that plans first or is
    /// another agent's keeps waiting here, as the queue holds neither.
    async fn queue_first_waiting(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        let Some(run) = self.acp.get_mut(&thread) else { return Ok(()) };
        if !run.first.as_ref().is_some_and(|first| !first.plan && first.author.is_none()) {
            return Ok(());
        }
        let first = run.first.take().expect("checked above");
        self.enqueue_with(thread, &first.prompt, first.attachments, true).await?;
        Ok(())
    }

    /// Sends the prompt the agent was started with.
    async fn send_first(&mut self, thread: ThreadId, first: First) -> Result<(), CoreError> {
        match first.author {
            Some(author) => self.send_prompt(thread, &author, &first.prompt, first.attachments).await?,
            None => {
                self.acp_prompt_with(&thread.to_string(), &first.prompt, first.plan, first.attachments).await?;
            }
        }
        Ok(())
    }

    /// The first prompt goes as from `author` rather than the person.
    pub(crate) fn first_from(&mut self, thread: ThreadId, author: String) {
        if let Some(first) = self.acp.get_mut(&thread).and_then(|run| run.first.as_mut()) {
            first.author = Some(author);
        }
    }

    /// Tells the agent `text` while it works. An agent that takes steers
    /// hears it in the turn it runs, which goes on, a command it runs
    /// included (ADR 0111); for any other, the turn is cancelled and `text`
    /// goes first once it ends. An agent that isn't working hears it as its
    /// next prompt. Files go with the prompt a cancel leaves to send, and to
    /// an agent that steers, as files saved where it can read them.
    pub(crate) async fn acp_steer(&mut self, thread: ThreadId, text: &str, files: Given) -> Result<&'static str, CoreError> {
        let run = self.running(thread)?;
        if !matches!(run.state, AgentState::Working) {
            return self.acp_prompt_with(&thread.to_string(), text, false, files).await;
        }
        if text.trim().is_empty() {
            return Err(CoreError::Invalid("there is nothing to send".into()));
        }
        let steers = run.steers;
        let (files, shown) = if steers && !files.is_empty() {
            let Files { attached, media, saved, .. } = self.prepare_files(thread, files, |_| false).await?;
            (Given::default(), Some((saved_note(&saved), attached, media)))
        } else {
            (files, None)
        };
        let run = self.acp.get_mut(&thread).expect("checked above");
        // Steering while the agent asks answers its question in your own words.
        let asked = std::mem::take(&mut run.questions);
        for question in &asked {
            run.wait_ended(thread, lifecycle::Asked::Question, question.id, "answered");
        }
        let said = match asked.first() {
            Some(question) => format!("to your question \"{}\": {text}", question.message),
            None => text.to_owned(),
        };
        if steers {
            let said = match shown {
                Some((note, attached, media)) => {
                    let sent = format!("{said}\n\n{note}");
                    run.steer_files.insert(sent.clone(), SteerFiles { said, attached, media });
                    sent
                }
                None => said,
            };
            // Sent while the question is open, so an agent that holds a steer
            // until its question is answered has it as it goes on.
            run.waiting_steers.push(said.clone());
            send(run, Command::Steer(said));
            for question in &asked {
                send(run, Command::AnswerQuestion { id: question.id, answers: None });
            }
        } else {
            cancel_to_say(run, said, files);
        }
        for question in asked {
            let said = own_answer(&question, text);
            self.record_acp(thread, &acp::tool_result(&question_call(question.id), "completed", Some(&said), &[])).await?;
        }
        self.agent_changed(thread).await;
        Ok("steering")
    }

    /// How the agent took a steer: in its turn, it's the person's message
    /// there; with no turn running, it's a prompt of its own; refused, it
    /// waits in the queue for the turn to end, which goes on.
    async fn steered(&mut self, thread: ThreadId, text: String, outcome: silt_acp::Steered) -> Result<(), CoreError> {
        use silt_acp::Steered;
        let run = self.acp.get_mut(&thread).expect("caller checked");
        let taken = matches!(outcome, Steered::Injected | Steered::StartedNewTurn);
        // A note of Silt's own reads as Silt's, and waits for the turn's end
        // where the agent didn't take it in its turn.
        if let Some(at) = run.auto.silt_steers.iter().position(|said| *said == text) {
            run.auto.silt_steers.remove(at);
            if taken {
                self.flush_acp(thread).await?;
                self.record_acp(thread, &acp::prompt(&text, crate::judges::SILT, &[], &[])).await?;
                return Ok(());
            }
            run.auto.hand_back.push(text);
            return self.next_prompt(thread).await;
        }
        // A cancel left it to send once the turn ends; taken in after all,
        // it's said, and isn't sent again.
        if let Some(at) = run.resent_steers.iter().position(|said| *said == text) {
            run.resent_steers.remove(at);
            let unsent = run.steered.iter().position(|said| *said == text);
            if let Some(at) = unsent.filter(|_| taken) {
                run.steered.remove(at);
                self.record_steer(thread, &text).await?;
            }
            return Ok(());
        }
        if let Some(at) = run.waiting_steers.iter().position(|said| *said == text) {
            run.waiting_steers.remove(at);
        }
        match outcome {
            Steered::Injected | Steered::StartedNewTurn => {
                self.record_steer(thread, &text).await?;
                // A turn it started is the person's, as a prompt's is, not
                // one the agent took up by itself.
                if outcome == Steered::StartedNewTurn
                    && let Some(run) = self.acp.get_mut(&thread)
                    && matches!(run.state, AgentState::Idle | AgentState::AwaitingInput)
                {
                    run.state = AgentState::Working;
                }
                self.agent_changed(thread).await;
                return Ok(());
            }
            Steered::PromptRequired => {}
            Steered::Failed | Steered::Error(_) => {
                warn!(%thread, ?outcome, "the agent didn't take a steer; queueing it for when the turn ends");
                // Its files are saved, and it says where, which it goes on saying in the queue.
                if let Some(run) = self.acp.get_mut(&thread) {
                    run.steer_files.remove(&text);
                }
                self.enqueue(thread, &text, true).await?;
                self.agent_changed(thread).await;
                return Ok(());
            }
        }
        let run = self.acp.get_mut(&thread).expect("caller checked");
        run.steered.push(text);
        self.agent_changed(thread).await;
        self.next_prompt(thread).await
    }

    /// Records the person's steer the agent took in, with the files it
    /// came with.
    async fn record_steer(&mut self, thread: ThreadId, text: &str) -> Result<(), CoreError> {
        self.flush_acp(thread).await?;
        let me = self.own_user(thread);
        let files = self.acp.get_mut(&thread).and_then(|run| run.steer_files.remove(text));
        let prompt = match &files {
            Some(files) => acp::prompt(&files.said, &me, &files.attached, &files.media),
            None => acp::prompt(text, &me, &[], &[]),
        };
        self.record_acp(thread, &prompt).await
    }

    /// Sends the next prompt once a turn ended: a steer first, then the
    /// queue's front.
    async fn next_prompt(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        let Some(run) = self.acp.get_mut(&thread).filter(|run| run.state == AgentState::Idle) else {
            return Ok(());
        };
        if let Some(note) = run.resume_note.take() {
            return self.send_prompt(thread, crate::judges::SILT, &note, Given::default()).await;
        }
        if let Some((steer, files)) = run.steering.take() {
            let me = self.own_user(thread);
            let said = format!("I interrupted your last turn to say: {steer}");
            return self.send_prompt(thread, &me, &said, files).await;
        }
        if !run.steered.is_empty() {
            let steer = run.steered.remove(0);
            run.steer_files.remove(&steer);
            let me = self.own_user(thread);
            return self.send_prompt(thread, &me, &steer, Given::default()).await;
        }
        if self.hand_back(thread).await? {
            return Ok(());
        }
        let Some((next, files)) = self.take_next_queued(thread).await? else {
            return Ok(());
        };
        self.announce(crate::protocol::BusEvent::Queue { thread: thread.to_string() });
        let sent = self.send_prompt(thread, &next.author, &next.text, files).await;
        self.sent_queued(next.id);
        sent
    }

    /// Records and sends a prompt by `author`, with teammates' drafts, the
    /// thread's notices and, first in a new session, its conversation.
    pub(crate) async fn send_prompt(
        &mut self,
        thread: ThreadId,
        author: &str,
        text: &str,
        attachments: Given,
    ) -> Result<(), CoreError> {
        let mut authors = vec![author.to_owned()];
        let mut said = text.trim().to_owned();
        // Silt's notice goes alone, to read back as Silt's; drafts wait for
        // the person's next prompt.
        if silt_agents::notice_text(&said).is_none() {
            for (user, draft) in self.teammates_draft_list(thread).await {
                said.push_str(&format!("\n\n{user}: {draft}"));
                authors.push(user);
            }
        }
        if said.trim().is_empty() {
            return Err(CoreError::Invalid("there is nothing to send".into()));
        }
        let mut prompt = said.clone();
        if let Some(notices) = self.take_notices(thread).await {
            prompt = format!("{prompt}\n\n{notices}");
        }
        if let Some(messages) = self.take_messages(thread).await? {
            prompt = format!("{prompt}\n\n{messages}");
        }
        self.note_doing(thread, text).await?;
        if self.acp.get(&thread).is_some_and(|run| run.planning && run.plan_mode().is_none()) {
            prompt = format!("{PLAN_FIRST}\n\n{prompt}");
        }
        if let Some(primer) = self.acp.get_mut(&thread).and_then(|run| run.primer.take()) {
            prompt = format!("{primer}\n\n{prompt}");
        }
        // What the agent said before the prompt, as when it went on by
        // itself, comes before it.
        self.flush_acp(thread).await?;
        self.own_turn_ended(thread).await?;
        let run = self.acp.get_mut(&thread).expect("caller checked");
        run.stopped = false;
        run.hush = None;
        run.woke_by.clear();
        let accepts = self.running(thread)?.accepts;
        let Files { attached, media, inline: attachments, saved } =
            self.prepare_files(thread, attachments, |attachment| accepts.inline(attachment)).await?;
        self.record_acp(thread, &acp::prompt(&said, &authors.join(", "), &attached, &media)).await?;
        if !saved.is_empty() {
            prompt = format!("{prompt}\n\n{}", saved_note(&saved));
        }
        let run = self.acp.get_mut(&thread).expect("caller checked");
        if author != crate::judges::SILT {
            run.auto.prompted(&said);
        }
        run.state = AgentState::Working;
        run.error = None;
        run.suggestion = None;
        run.last_said.clear();
        run.last_prompt = Some((prompt.clone(), attachments.clone()));
        send(run, Command::Prompt { text: prompt, attachments });
        self.agent_changed(thread).await;
        Ok(())
    }

    /// Keeps a prompt's files beside its session, and readies them for the
    /// agent: in the prompt where `inline` says it takes them, else saved
    /// where it can read them.
    async fn prepare_files(
        &mut self,
        thread: ThreadId,
        attachments: Given,
        inline: impl Fn(&Attachment) -> bool,
    ) -> Result<Files, CoreError> {
        let Given { mut sent, uploaded } = attachments;
        let reference = self.run_session(thread);
        let taken = self.take_uploads(thread, reference, uploaded).await?;
        sent.extend(taken.read);
        let mut attached = self.record_attachments(thread, &sent).await?;
        attached.extend(taken.names);
        let mut media: Vec<silt_proto::view::ImageView> = sent
            .iter()
            .filter(|attachment| attachment.mime.starts_with("image/"))
            .map(|attachment| silt_proto::view::ImageView {
                media_type: attachment.mime.clone(),
                data: BASE64.encode(&attachment.data),
                stored: None,
            })
            .collect();
        media.extend(taken.media);
        sent.extend(taken.for_agent);
        let (inline, as_files): (Vec<_>, Vec<_>) = sent.into_iter().partition(|attachment| inline(attachment));
        let mut saved = taken.saved;
        for attachment in &as_files {
            let path = save_attachment(&self.data_dir, thread, attachment).await?;
            saved.push((attachment.name.clone(), attachment.mime.clone(), path));
        }
        Ok(Files { attached, media, inline, saved })
    }

    pub(crate) async fn acp_command(&mut self, selector: &str, command: Command) -> Result<&'static str, CoreError> {
        let thread = self.find_thread(selector)?;
        // Stopping an agent waiting to be signed in drops the sign-in with it.
        if command == Command::Stop
            && let Some(run) = self.acp.get_mut(&thread).filter(|run| run.sign_in.is_some())
        {
            run.sign_in = None;
            run.resend = None;
            if !run.state.running() {
                self.agent_changed(thread).await;
                return Ok("ok");
            }
        }
        self.running(thread)?;
        let run = self.acp.get_mut(&thread).expect("checked above");
        if let Command::Answer { id, option } = &command {
            let asked = run
                .asking
                .iter()
                .find(|asked| asked.id == *id)
                .ok_or_else(|| CoreError::Invalid("the agent isn't waiting for that answer".into()))?;
            if option.as_ref().is_some_and(|option| !asked.options.iter().any(|(offered, _)| offered == option)) {
                return Err(CoreError::Invalid("the agent didn't offer that option".into()));
            }
            run.asking.retain(|asked| asked.id != *id);
            run.wait_ended(thread, lifecycle::Asked::Permission, *id, if option.is_some() { "answered" } else { "refused" });
            run.auto.unchecked.remove(id);
        }
        if matches!(command, Command::Cancel | Command::Interrupt) {
            // An interrupt is to get a steer in sooner: what the agent left
            // running may still set it going again.
            run.stopped = command == Command::Cancel;
            // A steer the agent hasn't taken in yet goes once the turn ends,
            // rather than with it: stopping the turn is how it's sent now.
            let waiting = std::mem::take(&mut run.waiting_steers);
            run.resent_steers.extend(waiting.iter().cloned());
            run.steered.extend(waiting);
        }
        send(run, command);
        self.agent_changed(thread).await;
        Ok("ok")
    }

    pub(crate) fn running(&self, thread: ThreadId) -> Result<&AcpRun, CoreError> {
        self.acp
            .get(&thread)
            .filter(|run| run.state.running())
            .ok_or_else(|| CoreError::Invalid("no agent is running in this thread".into()))
    }

    /// The session of the thread's agent while it waits for a prompt.
    pub(crate) fn idle_agent(&self, thread: ThreadId) -> Option<&str> {
        self.acp.get(&thread).filter(|run| run.state == AgentState::Idle).and_then(|run| run.session.as_deref())
    }

    /// How the thread's agent stands: as it runs here, or as last stored.
    pub(crate) fn agent_state(&self, thread: ThreadId) -> Option<AgentState> {
        match self.acp.get(&thread) {
            Some(run) => Some(run.shown()),
            None => self.agent_runs.get(&thread).and_then(|stored| AgentState::parse(&stored.state)),
        }
    }

    /// How many commands and subagents the thread's agent here left
    /// running.
    pub(crate) fn background_here(&self, thread: ThreadId) -> u32 {
        self.acp.get(&thread).map_or(0, |run| u32::try_from(run.in_background()).unwrap_or(u32::MAX))
    }

    /// Tells browsers how the thread's agent stands, and stores it when its
    /// state or error changed.
    pub(crate) async fn agent_changed(&mut self, thread: ThreadId) {
        self.announce_agent(thread);
        let Some(run) = self.acp.get_mut(&thread) else {
            return;
        };
        // The thread list shows what still runs in the background, which
        // doesn't change the agent's state.
        if run.background_listed != run.in_background() {
            run.background_listed = run.in_background();
            self.announce(crate::protocol::BusEvent::Threads);
        }
        let run = &self.acp[&thread];
        let stored = self.agent_runs.get(&thread);
        let record = silt_store::AgentRunRecord {
            agent: run.info.name.clone(),
            state: run.shown().as_str().to_owned(),
            error: run.error.clone(),
            preset: stored.map_or_else(|| "ask_before_commands".to_owned(), |stored| stored.preset.clone()),
            mode: stored.and_then(|stored| stored.mode.clone()),
            settings: stored.map(|stored| stored.settings.clone()).unwrap_or_default(),
            sandbox: stored.and_then(|stored| stored.sandbox.clone()),
            computer: stored.is_some_and(|stored| stored.computer),
            updated_ms: crate::core::now_ms(),
        };
        let unchanged = stored
            .is_some_and(|stored| (&stored.agent, &stored.state, &stored.error) == (&record.agent, &record.state, &record.error));
        if unchanged {
            return;
        }
        if let Err(error) = self.store.put_agent_run(thread, &record).await {
            warn!(%error, "could not store how the agent stands");
        }
        self.agent_runs.insert(thread, record);
        self.announce(crate::protocol::BusEvent::Threads);
    }

    /// Answers a permission request by the thread's preset when it can, puts
    /// it to Auto's check for an agent without an auto mode of its own
    /// (ADR 0132), and leaves the rest to the person (ADR 0022).
    async fn permission_asked(&mut self, thread: ThreadId, permission: Permission) {
        // The agent waits for the answer, so the files it asks to change are
        // read first, ahead of a new thread's first scan (#376).
        let run = &self.acp[&thread];
        let (checkout_id, cwd) = (run.checkout_id, run.checkout.clone());
        let ahead: Vec<PathBuf> = permission.locations.iter().map(|path| cwd.join(path)).collect();
        if !ahead.is_empty()
            && let Err(error) = self.read_ahead(checkout_id, &ahead).await
        {
            warn!(%error, "could not read the files a tool call asks to change");
        }
        let preset = self.capped_preset(thread, self.preset(thread));
        let unattended = self.research.is_isolated_thread(thread);
        let run = self.acp.get_mut(&thread).expect("caller checked");
        if !run.presents_plans && plan_put(run, &permission.tool_call_id).is_some() {
            run.presents_plans = true;
            self.remember_seen(thread);
        }
        let run = self.acp.get_mut(&thread).expect("caller checked");
        let title = run.tool_said.get(&permission.tool_call_id).map_or(permission.title.as_str(), |(title, _)| title.as_str());
        let silt = crate::presets::silt_tool(title).or_else(|| crate::presets::silt_tool(&permission.title));
        let asks = silt == Some("silt_ask");
        // Silt asks the person for these itself, whatever the preset.
        let preset = if silt.is_some_and(crate::presets::asks_person_itself) && preset != Preset::Plan {
            Preset::FullAccess
        } else {
            preset
        };
        let computer = crate::presets::computer_tool(title).or_else(|| crate::presets::computer_tool(&permission.title));
        let kind = silt
            .and_then(crate::presets::silt_tool_kind)
            .or_else(|| computer.map(crate::presets::computer_tool_kind))
            .map(str::to_owned)
            .or_else(|| permission.tool_kind.clone())
            .or_else(|| run.tool_kinds.get(&permission.tool_call_id).cloned());
        match crate::presets::decide_with(preset, kind.as_deref(), asks, &permission.option_kinds) {
            Some(option) => send(run, Command::Answer { id: permission.id, option: Some(option.to_owned()) }),
            // Nobody watches a Deep Research run's own thread: what it may not
            // do by itself is refused, and its agent goes on without (ADR 0164).
            None if unattended => {
                let option = crate::presets::refusal(&permission.option_kinds).map(str::to_owned);
                send(run, Command::Answer { id: permission.id, option });
            }
            None if preset == Preset::Auto && !run.has_own_auto() => {
                let (title, input) =
                    run.tool_said.get(&permission.tool_call_id).cloned().unwrap_or_else(|| (permission.title.clone(), None));
                let said = crate::judges::CallSaid {
                    id: permission.tool_call_id.clone(),
                    kind,
                    title,
                    input,
                    cwd: run.checkout.to_string_lossy().into_owned(),
                };
                if let Some(unanswered) = self.auto_check(thread, permission, said).await
                    && let Some(run) = self.acp.get_mut(&thread)
                {
                    run.ask_person(unanswered);
                }
            }
            None => run.ask_person(permission),
        }
    }

    /// Records a question the agent asked as its tool call, and leaves it
    /// for the person.
    async fn question_asked(&mut self, thread: ThreadId, question: Question) -> Result<(), CoreError> {
        self.flush_acp(thread).await?;
        let input = question_input(&question);
        self.record_acp(thread, &acp::tool_call(&question_call(question.id), "AskUserQuestion", "other", Some(&input), &[]))
            .await?;
        if self.research.is_isolated_thread(thread) {
            let id = question.id;
            send(self.acp.get_mut(&thread).expect("caller checked"), Command::AnswerQuestion { id, answers: None });
            let declined = "The question was declined: nobody answers in a research run's own thread.";
            self.record_acp(thread, &acp::tool_result(&question_call(id), "completed", Some(declined), &[])).await?;
            return Ok(());
        }
        self.acp.get_mut(&thread).expect("caller checked").ask_question(question);
        Ok(())
    }

    /// Answers the question `id` with each field's chosen values, or
    /// declines it, and records the answer as its tool's result.
    pub(crate) async fn acp_reply(
        &mut self,
        selector: &str,
        id: u64,
        answers: Option<Vec<(String, Vec<String>)>>,
    ) -> Result<&'static str, CoreError> {
        let thread = self.find_thread(selector)?;
        self.running(thread)?;
        let run = self.acp.get_mut(&thread).expect("checked above");
        let question = run
            .questions
            .iter()
            .find(|asked| asked.id == id)
            .ok_or_else(|| CoreError::Invalid("the agent isn't waiting for that answer".into()))?;
        let said = match &answers {
            Some(answers) => Some(answer_text(question, answers)?),
            None => None,
        };
        run.questions.retain(|asked| asked.id != id);
        run.wait_ended(thread, lifecycle::Asked::Question, id, if answers.is_some() { "answered" } else { "declined" });
        send(run, Command::AnswerQuestion { id, answers });
        let result = said.unwrap_or_else(|| "The question was declined.".to_owned());
        self.record_acp(thread, &acp::tool_result(&question_call(id), "completed", Some(&result), &[])).await?;
        self.agent_changed(thread).await;
        Ok("ok")
    }

    /// Closes the questions a turn left open, unanswered.
    async fn questions_dropped(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        let run = self.acp.get_mut(&thread).expect("caller checked");
        let dropped = std::mem::take(&mut run.questions);
        for question in &dropped {
            run.wait_ended(thread, lifecycle::Asked::Question, question.id, "cancelled");
        }
        for question in dropped {
            let line = acp::tool_result(&question_call(question.id), "completed", Some("The question went unanswered."), &[]);
            self.record_acp(thread, &line).await?;
        }
        Ok(())
    }

    pub(crate) fn preset(&self, thread: ThreadId) -> Preset {
        self.agent_runs.get(&thread).and_then(|run| Preset::parse(&run.preset)).unwrap_or_default()
    }

    pub(crate) async fn set_preset(&mut self, thread: ThreadId, preset: Preset) -> Result<&'static str, CoreError> {
        self.check_thread_change(thread, |rules| rules.check_preset(preset))?;
        // With no agent running, a mode kept from before goes: the preset says which it starts in.
        let live = self.acp.get(&thread).is_some_and(|run| run.state.running());
        self.keep_choice(thread, |record| {
            record.preset = preset.as_str().to_owned();
            if !live {
                record.mode = None;
            }
        })
        .await?;
        if let Some(run) = self.acp.get_mut(&thread) {
            follow_preset_in_settings(run, preset);
            if preset != Preset::Auto {
                run.auto.left_auto();
            }
        }
        // An agent with modes of its own is put in the one that does what the preset says, so the two never disagree.
        if let Some(run) = self.acp.get_mut(&thread)
            && let Some(mode) = run
                .modes
                .as_ref()
                .and_then(|modes| mode_for_preset(preset, modes))
                .or_else(|| run.leaving_own_mode().filter(|_| preset != Preset::Plan))
            && run.modes.as_ref().is_some_and(|modes| modes.current != mode)
        {
            // Into the plan mode, it comes back once the plan is approved, as a Plan first turn does.
            let left = run.modes.as_ref().map(|modes| modes.current.clone());
            run.back_to = if preset == Preset::Plan { left } else { None };
            send(run, Command::SetMode(mode.clone()));
            if let Some(modes) = &mut run.modes {
                modes.current = mode.clone();
            }
            if preset != Preset::Plan {
                self.keep_choice(thread, |record| record.mode = Some(mode)).await?;
            }
        }
        self.announce_agent(thread);
        Ok("set")
    }

    /// Keeps the thread's own choice of Silt's sandbox for its agent's next
    /// start, or forgets it so the workspace's rules apply again (ADR 0140).
    /// A running agent keeps the sandbox it started in.
    pub(crate) async fn set_sandbox(
        &mut self,
        thread: ThreadId,
        sandbox: Option<silt_workspace::SandboxChoice>,
    ) -> Result<&'static str, CoreError> {
        let json = sandbox
            .map(|sandbox| serde_json::to_string(&sandbox))
            .transpose()
            .map_err(|error| CoreError::Invalid(error.to_string()))?;
        self.keep_choice(thread, |record| record.sandbox = json).await?;
        self.announce_agent(thread);
        Ok("set")
    }

    /// Keeps whether the thread has computer use for its agent's next start
    /// (ADR 0161). Its workspace's rules say whether it may; a running agent
    /// keeps the tools it started with.
    pub(crate) async fn set_computer(&mut self, thread: ThreadId, added: bool) -> Result<&'static str, CoreError> {
        let family =
            self.threads.get(&thread).map(|record| record.family).ok_or_else(|| CoreError::Invalid("no such thread".into()))?;
        let workspace = self.family_workspace(family);
        if added && !silt_workspace::ComputerRules::of(&self.effective_policy(&workspace)).allows_adding() {
            return Err(CoreError::Invalid(computer_off(&workspace.name)));
        }
        if self.computer_added(thread) != added {
            self.keep_choice(thread, |record| record.computer = added).await?;
        }
        self.announce_agent(thread);
        self.announce(crate::protocol::BusEvent::Threads);
        Ok(if added { "added" } else { "removed" })
    }

    /// Switches the running agent to `mode` and keeps it for the thread's
    /// later runs.
    pub(crate) async fn set_mode(&mut self, thread: ThreadId, mode: &str) -> Result<&'static str, CoreError> {
        let run = self.running(thread)?;
        if !run.modes.as_ref().is_some_and(|modes| modes.available.iter().any(|offered| offered.id == mode)) {
            return Err(CoreError::Invalid(format!("the agent has no mode called {mode}")));
        }
        let meaning = mode_meaning(&run.info.id, mode, run.plan_mode() == Some(mode), run.is_default(mode));
        self.check_thread_change(thread, |rules| rules.check_mode(mode, meaning))?;
        let run = self.acp.get_mut(&thread).expect("checked above");
        run.back_to = None;
        send(run, Command::SetMode(mode.to_owned()));
        let planning = run.plan_mode() == Some(mode);
        let default = run.is_default(mode);
        let follows = preset_following(mode, planning, default, self.preset(thread));
        let run = self.acp.get_mut(&thread).expect("checked above");
        if let Some(modes) = &mut run.modes {
            modes.current = mode.to_owned();
        }
        self.keep_choice(thread, |record| {
            record.mode = Some(mode.to_owned());
            record.preset = follows.as_str().to_owned();
        })
        .await?;
        self.remember_seen(thread);
        self.announce_agent(thread);
        Ok("set")
    }

    pub(crate) async fn set_setting(&mut self, thread: ThreadId, id: String, value: String) -> Result<&'static str, CoreError> {
        let run = self.running(thread)?;
        if let Some(model) = run.local_model.as_ref().filter(|_| id == "model") {
            return Err(CoreError::Invalid(format!("it runs on the local model {model}; start it again to change its model")));
        }
        let offered = run
            .settings
            .iter()
            .find(|setting| setting.id == id)
            .is_some_and(|setting| setting.choices.iter().any(|choice| choice.id == value));
        if !offered {
            return Err(CoreError::Invalid(format!("the agent doesn't offer {value} for {id}")));
        }
        let run = self.acp.get_mut(&thread).expect("checked above");
        if let Some(setting) = run.settings.iter_mut().find(|setting| setting.id == id) {
            setting.current = value.clone();
        }
        send(run, Command::SetSetting { id, value });
        self.remember_seen(thread);
        self.keep_settings(thread).await?;
        self.announce_agent(thread);
        Ok("set")
    }

    /// Keeps the settings the thread's agent runs with, for it to start
    /// again with.
    async fn keep_settings(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        let Some(run) = self.acp.get(&thread) else {
            return Ok(());
        };
        let (agent, settings) = (run.info.name.clone(), kept_settings(&run.settings, run.local_model.is_some()));
        let stored = self.agent_runs.get(&thread);
        if stored.is_some_and(|stored| stored.agent == agent && stored.settings == settings) {
            return Ok(());
        }
        self.keep_choice(thread, |record| {
            record.agent = agent;
            record.settings = settings;
        })
        .await?;
        self.announce(crate::protocol::BusEvent::Threads);
        Ok(())
    }

    /// Stores a choice the person made for the thread's agent.
    async fn keep_choice(
        &mut self,
        thread: ThreadId,
        choose: impl FnOnce(&mut silt_store::AgentRunRecord),
    ) -> Result<(), CoreError> {
        let mut record = self.agent_runs.get(&thread).cloned().unwrap_or_else(|| silt_store::AgentRunRecord {
            agent: String::new(),
            state: AgentState::Stopped.as_str().to_owned(),
            error: None,
            preset: Preset::default().as_str().to_owned(),
            mode: None,
            settings: std::collections::BTreeMap::new(),
            sandbox: None,
            computer: false,
            updated_ms: 0,
        });
        choose(&mut record);
        record.updated_ms = crate::core::now_ms();
        self.store.put_agent_run(thread, &record).await?;
        self.agent_runs.insert(thread, record);
        Ok(())
    }

    /// Reads how each thread's agent stood. One that ran went with the
    /// daemon's last process, so it stopped.
    pub(crate) async fn load_agent_runs(&mut self) -> Result<(), CoreError> {
        self.agent_runs = self.store.agent_runs().await?;
        let mut gone = Vec::new();
        for (thread, run) in &mut self.agent_runs {
            if AgentState::parse(&run.state).is_some_and(AgentState::running) {
                run.state = AgentState::Stopped.as_str().to_owned();
                self.store.put_agent_run(*thread, run).await?;
                gone.push(*thread);
            }
        }
        // Its subagents and background commands went with it, whether the
        // daemon stopped it or the machine went down.
        for thread in gone {
            if let Err(error) = self.stop_left_tasks(thread, None).await {
                warn!(%error, %thread, "could not record that the agent's tasks stopped");
            }
        }
        Ok(())
    }

    /// Records that the work the thread's agent left running stopped, as its
    /// agent did: in the session `only`, else in every session it ran here.
    async fn stop_left_tasks(&mut self, thread: ThreadId, only: Option<&str>) -> Result<(), CoreError> {
        let Some(family) = self.threads.get(&thread).map(|record| record.family) else {
            return Ok(());
        };
        let mut sessions: Vec<(String, Vec<&str>)> = Vec::new();
        for delta in self.local_log(family).iter().filter(|delta| delta.thread == thread) {
            let Op::Conv(ConvOp::Native { session, file: SessionFile::Main, line }) = &delta.op else {
                continue;
            };
            if session.agent != acp::AGENT || only.is_some_and(|only| only != session.id) {
                continue;
            }
            match sessions.iter_mut().find(|(id, _)| *id == session.id) {
                Some((_, lines)) => lines.push(line),
                None => sessions.push((session.id.clone(), vec![line.as_str()])),
            }
        }
        let stops: Vec<(String, Vec<String>)> = sessions
            .into_iter()
            .map(|(id, lines)| (id, acp::left_running(lines)))
            .filter(|(_, stops)| !stops.is_empty())
            .collect();
        for (session, lines) in stops {
            for line in lines {
                self.record_line(&session, "main", line, None).await?;
            }
        }
        Ok(())
    }

    /// Ends every agent running here, with what they left running, as the
    /// daemon exits: nothing would be left to hear them end.
    pub(crate) async fn end_agents(&mut self) {
        self.ending.send_replace(true);
        if tokio::time::timeout(PROBES_ENDING, async { while self.probes.join_next().await.is_some() {} }).await.is_err() {
            warn!("an agent asked what it offers didn't stop in time");
        }
        let threads: Vec<ThreadId> = self.acp.iter().filter(|(_, run)| run.handle.is_some()).map(|(thread, _)| *thread).collect();
        for thread in threads {
            let run = &self.acp[&thread];
            if let Some(handle) = run.handle.clone() {
                let _ = tokio::task::spawn_blocking(move || handle.end_now()).await;
            }
            if let Some(session) = run.session.clone()
                && let Err(error) = self.stop_left_tasks(thread, Some(&session)).await
            {
                warn!(%error, %thread, "could not record that the agent's tasks stopped");
            }
        }
    }

    /// Ends a command the thread's agent left running in the background,
    /// started by the call `call`: ACP has no way to ask the agent to, so
    /// Silt ends its processes, and the agent hears that it ended. One that
    /// none of the agent's processes runs any more ended without Silt hearing
    /// of it, and is only marked stopped.
    pub(crate) async fn stop_task(&mut self, selector: &str, call: &str) -> Result<&'static str, CoreError> {
        let thread = self.find_thread(selector)?;
        let run = self.running(thread)?;
        let not_running = || CoreError::Invalid("that command isn't running in the background".into());
        let (task, kept) = run.background.iter().find(|(_, kept)| kept.call == call).ok_or_else(not_running)?;
        let (task, command, parent) = (task.clone(), kept.command.clone(), kept.parent.clone());
        if command.trim().is_empty() {
            return Err(CoreError::Invalid("the agent didn't say what the command runs, so Silt can't find it".into()));
        }
        // The same command left running twice is told apart by age.
        let nth = run.background.values().filter(|other| other.started < kept.started && other.command == command).count();
        let handle = run.handle.clone().ok_or_else(not_running)?;
        tokio::task::spawn_blocking(move || handle.stop_command(&command, nth))
            .await
            .map_err(|error| CoreError::Invalid(format!("could not look for the command: {error}")))?
            .map_err(|error| CoreError::Invalid(format!("could not read this machine's processes: {error}")))?;
        let run = self.acp.get_mut(&thread).expect("checked above");
        run.background.remove(&task);
        run.stopped_tasks.insert(call.to_owned());
        self.flush_acp(thread).await?;
        let record = acp::task(call, Some(&task), Some("background"), "stopped");
        self.record_acp(thread, &placed(record, parent.as_deref())).await?;
        self.agent_changed(thread).await;
        Ok("stopped")
    }

    /// Stops counting the subagent or command left in the background that
    /// the call `call` started as running, and stops nothing: for when Silt
    /// has its state wrong, as when its end never came. Recorded in the
    /// session its news is in, whether its agent still runs or not, so every
    /// device and a restart read it so.
    pub(crate) async fn ignore_task(&mut self, selector: &str, call: &str) -> Result<&'static str, CoreError> {
        if !silt_agents::is_safe_id(call) {
            return Err(CoreError::Invalid(format!("{call:?} isn't a call's id")));
        }
        let thread = self.find_thread(selector)?;
        let family = self.threads[&thread].family;
        let live = self.acp.get(&thread).and_then(|run| run.session.clone());
        let mut sessions: Vec<(String, Vec<&str>)> = Vec::new();
        for delta in self.local_log(family).iter().filter(|delta| delta.thread == thread) {
            let Op::Conv(ConvOp::Native { session, file: SessionFile::Main, line }) = &delta.op else {
                continue;
            };
            if session.agent != acp::AGENT {
                continue;
            }
            match sessions.iter_mut().find(|(id, _)| *id == session.id) {
                Some((_, lines)) => lines.push(line),
                None => sessions.push((session.id.clone(), vec![line.as_str()])),
            }
        }
        // Only Silt's own records of an agent it ran take a line of Silt's:
        // another agent's session is its own log, restored as it was.
        if sessions.is_empty() {
            return Err(CoreError::Invalid("Silt can ignore only what an agent it ran in the app started".into()));
        }
        // The agent running now's session first, where its news goes.
        sessions.sort_by_key(|(id, _)| live.as_deref() != Some(id.as_str()));
        let found = sessions.into_iter().find_map(|(id, lines)| Some((id, acp::ignored(lines, call)?)));
        let Some((session, record)) = found else {
            return Err(CoreError::Invalid("that subagent or command isn't running".into()));
        };
        if self.session_mut(&session).is_none() {
            return Err(CoreError::Invalid("ignore it from the machine that ran its agent".into()));
        }
        if let Some(run) = self.acp.get_mut(&thread) {
            run.background.retain(|_, kept| kept.call != call);
            remove_subagent(&mut run.subagents, call);
            run.ignored_tasks.insert(call.to_owned());
            self.flush_acp(thread).await?;
        }
        self.record_line(&session, "main", record, None).await?;
        self.agent_changed(thread).await;
        Ok("ignored")
    }

    pub(crate) fn agent_status(&self, thread: ThreadId) -> Option<AgentStatus> {
        let run = self.acp.get(&thread)?;
        Some(AgentStatus {
            agent: run.info.name.clone(),
            agent_id: run.info.id.clone(),
            state: run.shown(),
            streaming: run.text.clone(),
            thinking: run.thought.clone(),
            said_after: run.said_after.filter(|_| !run.text.is_empty() || !run.thought.is_empty()),
            permissions: run
                .asking
                .iter()
                .map(|asked| PermissionAsked {
                    id: asked.id,
                    title: asked.title.clone(),
                    options: asked.options.clone(),
                    plan: plan_put(run, &asked.tool_call_id).map(str::to_owned),
                    tool_call: Some(asked.tool_call_id.to_string()),
                    unchecked: run.auto.unchecked.get(&asked.id).cloned(),
                })
                .collect(),
            questions: run.questions.iter().map(question_asked).collect(),
            sign_in: run.sign_in.as_ref().map(|sign_in| sign_in.asked(&run.info.id)),
            context: run.context,
            start_error: run_start_error(run),
            error: run.error.clone(),
            modes: run.modes.as_ref().map(Into::into),
            settings: run.settings.iter().map(Into::into).collect(),
            takes_images: run.accepts.image,
            takes_files: run.accepts.embedded,
            commands: run.commands.iter().map(Into::into).collect(),
            suggestion: run.suggestion.clone(),
            stoppable: run.background.values().map(|task| task.call.clone()).collect(),
            sandbox: run.sandbox.as_ref().map(|(reach, _, _)| reach.clone()),
            computer: run.computer,
            auto_check: self.auto_check_view(thread),
            checking: run.auto.checking(),
            escalations: run.auto.escalations(),
            steers: run.steers,
            waiting_steers: if run.state.running() {
                let shown = |sent: &String| run.steer_files.get(sent).map_or_else(|| sent.clone(), |files| files.said.clone());
                run.waiting_steers.iter().map(shown).collect()
            } else {
                Vec::new()
            },
        })
    }

    /// Machine-readable snapshot of a thread's agent and settled state (ADR 0220).
    pub(crate) async fn thread_status(&self, selector: &str) -> Result<crate::protocol::ThreadStatusView, CoreError> {
        let thread = self.find_thread(selector)?;
        let thread_id = thread.to_string();
        let settled = self.personal.mine(thread).settled;
        let queued = self.queue(thread).await.map_or(0, |items| items.len());
        let has_plugin_approvals = !self.approvals_view(Some(&thread_id), false).await.unwrap_or_default().is_empty();
        if let Some(status) = self.shown_status(thread) {
            let waiting_on_owner = has_plugin_approvals
                || !status.permissions.is_empty()
                || !status.questions.is_empty()
                || status.sign_in.is_some()
                || !status.escalations.is_empty()
                || matches!(status.state, AgentState::AwaitingPermission | AgentState::AwaitingInput);
            return Ok(crate::protocol::ThreadStatusView {
                thread: thread_id,
                running: status.state.running(),
                agent: Some(status.agent),
                agent_id: (!status.agent_id.is_empty()).then_some(status.agent_id),
                state: status.state,
                waiting_on_owner,
                start_error: status.start_error,
                error: status.error,
                queued,
                settled,
            });
        }
        let record = self.agent_runs.get(&thread);
        let state = record
            .and_then(|record| AgentState::parse(&record.state))
            .filter(|state| !state.running())
            .unwrap_or(AgentState::Stopped);
        let agent = record.filter(|record| !record.agent.is_empty()).map(|record| record.agent.clone());
        let agent_id = agent.as_deref().and_then(|name| self.resolve_acp_agent(name)).map(|info| info.id);
        let error = record.and_then(|record| record.error.clone());
        let start_error = if state == AgentState::Error {
            error.as_deref().map(|err| silt_proto::classify_start_error(err, false))
        } else {
            None
        };
        Ok(crate::protocol::ThreadStatusView {
            thread: thread_id,
            running: false,
            agent,
            agent_id,
            state,
            waiting_on_owner: has_plugin_approvals,
            start_error,
            error,
            queued,
            settled,
        })
    }

    /// First step of `Request::ThreadPrompt`: checks the settled guard, sends
    /// directly when the agent is running, or returns the start plan needed to
    /// wake a stopped thread's agent with its kept settings (ADR 0220).
    pub(crate) async fn prepare_thread_prompt(
        &mut self,
        selector: &str,
        text: String,
        steer: bool,
        plan: bool,
        unsettle: bool,
        agent: Option<String>,
    ) -> Result<PreparedPrompt, CoreError> {
        let thread = self.find_thread(selector)?;
        if text.trim().is_empty() {
            return Err(CoreError::Invalid("there is nothing to send".into()));
        }
        if self.personal.mine(thread).settled {
            if !unsettle {
                return Err(CoreError::Invalid(
                    "thread_settled: thread is settled; pass --unsettle or start a new thread".into(),
                ));
            }
            self.change_thread_state(
                &thread.to_string(),
                crate::protocol::StateChange {
                    pinned: None,
                    snooze: None,
                    settled: Some(false),
                    seen: false,
                    reviewed_turn: None,
                },
            )
            .await?;
        }
        let thread_id = thread.to_string();
        if self.acp.get(&thread).is_some_and(|run| run.state.running()) {
            let delivery = if steer {
                self.acp_steer(thread, &text, Given::default()).await?
            } else {
                self.acp_prompt_with(&thread_id, &text, plan, Given::default()).await?
            };
            return Ok(PreparedPrompt::Done(crate::protocol::ThreadPromptReply {
                thread: thread_id,
                delivery: delivery.to_owned(),
            }));
        }
        let chosen = agent
            .or_else(|| self.agent_runs.get(&thread).filter(|record| !record.agent.is_empty()).map(|record| record.agent.clone()))
            .ok_or_else(|| CoreError::Invalid("no agent has run in this thread yet; pass --agent".into()))?;
        let options = Box::new(StartOptions { prompt: Some(text), plan, ..StartOptions::default() });
        Ok(PreparedPrompt::Start { thread: thread_id, agent: chosen, options })
    }

    /// Sets and/or removes key-value labels on a thread, returning its resulting
    /// label map (ADR 0221).
    pub(crate) async fn thread_label(
        &mut self,
        selector: &str,
        set: Vec<(String, String)>,
        remove: Vec<String>,
    ) -> Result<std::collections::BTreeMap<String, String>, CoreError> {
        let thread = self.find_thread(selector)?;
        let family = self.threads[&thread].family;
        for (key, value) in &set {
            if !silt_log::is_valid_label_key(key) {
                return Err(CoreError::Invalid(format!(
                    "invalid label key {key:?}; use 1-32 chars of [a-z0-9._-] starting with [a-z0-9]"
                )));
            }
            if !silt_log::is_valid_label_value(value) {
                return Err(CoreError::Invalid(format!(
                    "invalid label value {value:?}; use 1-64 non-whitespace chars without commas"
                )));
            }
        }
        for key in &remove {
            if !silt_log::is_valid_label_key(key) {
                return Err(CoreError::Invalid(format!("invalid label key {key:?}")));
            }
        }
        let mut current = self
            .thread_summaries()
            .into_iter()
            .find(|summary| summary.id == thread.to_string())
            .map(|summary| summary.labels)
            .unwrap_or_default();
        for key in &remove {
            current.remove(key);
        }
        for (key, value) in &set {
            current.insert(key.clone(), value.clone());
        }
        if current.len() > silt_log::MAX_LABELS {
            return Err(CoreError::Invalid(format!("at most {} labels per thread", silt_log::MAX_LABELS)));
        }
        for key in remove {
            self.append_conv(family, thread, silt_log::Author::User, silt_log::ConvOp::Label { key, value: None }).await?;
        }
        for (key, value) in set {
            self.append_conv(family, thread, silt_log::Author::User, silt_log::ConvOp::Label { key, value: Some(value) }).await?;
        }
        self.announce(crate::protocol::BusEvent::Threads);
        Ok(current)
    }

    pub(crate) async fn acp_event(&mut self, thread: ThreadId, run: u64, event: AcpEvent) {
        if self.acp.get(&thread).is_none_or(|current| current.run != run) {
            // Its run was replaced or its thread purged while it started.
            if let AcpEvent::Started(Ok((handle, _))) = event {
                handle.send(Command::Stop);
            }
            return;
        }
        if let AcpEvent::Login { token, event } = event {
            return self.login_event(thread, token, event).await;
        }
        let streamed = self.acp.get(&thread).and_then(|current| streamed_only(current, &event));
        if let Err(error) = self.handle_acp(thread, event).await {
            warn!(%error, "could not record the agent's work");
            if let Some(current) = self.acp.get_mut(&thread) {
                current.error = Some(error.to_string());
            }
        }
        let Some(current) = self.acp.get_mut(&thread) else {
            return;
        };
        // A word streamed adds only to what the agent says, which its own
        // event told browsers: its whole status again with each word grew
        // with all said so far, megabytes for one long reply.
        let unchanged = streamed.is_some_and(|before| before == (current.shown(), current.error.clone()));
        if unchanged && current.status_told_at.is_some_and(|told| told.elapsed() < STATUS_EVERY) {
            return;
        }
        current.status_told_at = Some(Instant::now());
        self.agent_changed(thread).await;
    }

    async fn handle_acp(&mut self, thread: ThreadId, event: AcpEvent) -> Result<(), CoreError> {
        let run = self.acp.get_mut(&thread).expect("caller checked");
        match event {
            AcpEvent::Started(Ok((handle, source))) => {
                for command in run.queued.drain(..) {
                    handle.send(command);
                }
                run.handle = Some(handle);
                run.source = source;
            }
            AcpEvent::Started(Err(error)) => {
                run.error = Some(error.clone());
                run.state = AgentState::Error;
                let why = format!("it couldn't start: {error}");
                self.ask_ended_early(thread, why.clone()).await;
                self.research_ended_early(thread, why).await;
            }
            AcpEvent::Login { .. } => unreachable!("handled by acp_event"),
            AcpEvent::CopilotSignIn { saved, failed } => {
                run.state = AgentState::Stopped;
                run.sign_in = Some(sign_in::SignIn::copilot(saved, failed));
                self.queue_first_waiting(thread).await?;
            }
            AcpEvent::Agent(silt_acp::Event::Ready {
                session, loaded, modes, settings, accepts, reports_work, steers, ..
            }) => {
                run.reports_work = reports_work;
                run.steers = steers;
                let preset = self.preset(thread);
                // A thread whose mode was never chosen starts in the one its preset says; Plan's is
                // entered by its first prompt, which knows to come back from it. A kept mode that is a
                // permission goes only while the preset still says it, as the preset is the one control
                // (ADR 0114); one that says how the agent works, such as OpenCode's Build, stays.
                let kept = self
                    .agent_runs
                    .get(&thread)
                    .and_then(|record| record.mode.clone())
                    .filter(|mode| preset_for_mode(mode).is_none_or(|meant| meant == preset))
                    .or_else(|| {
                        modes.as_ref().filter(|_| preset != Preset::Plan).and_then(|modes| mode_for_preset(preset, modes))
                    });
                let run = self.acp.get_mut(&thread).expect("caller checked");
                run.modes = modes;
                run.settings = settings;
                run.accepts = accepts;
                // What New thread chose, as far as this agent offers it now.
                for (id, value) in std::mem::take(&mut run.chosen_settings) {
                    let Some(setting) = run.settings.iter_mut().find(|setting| setting.id == id) else { continue };
                    if setting.current == value || !setting.choices.iter().any(|choice| choice.id == value) {
                        continue;
                    }
                    setting.current = value.clone();
                    send(run, Command::SetSetting { id, value });
                }
                let follows = kept.as_deref().and_then(preset_for_mode).unwrap_or(preset);
                follow_preset_in_settings(run, follows);
                if let Some(mode) = kept.filter(|mode| {
                    run.modes
                        .as_ref()
                        .is_some_and(|modes| modes.current != *mode && modes.available.iter().any(|offered| offered.id == *mode))
                }) {
                    send(run, Command::SetMode(mode.clone()));
                    // Taken as set, so a Plan first prompt right after knows
                    // which mode to come back to.
                    if let Some(modes) = &mut run.modes {
                        modes.current = mode;
                    }
                }
                // Signed in, by itself when asked to.
                if run.sign_in.as_ref().is_some_and(sign_in::SignIn::by_agent) {
                    run.sign_in = None;
                }
                let first = run.first.take();
                self.remember_seen(thread);
                self.keep_settings(thread).await?;
                self.acp_ready(thread, &session, loaded).await?;
                if self.resend(thread) {
                    return Ok(());
                }
                if let Some(first) = first {
                    self.send_first(thread, first).await?;
                }
                self.next_prompt(thread).await?;
            }
            AcpEvent::Agent(silt_acp::Event::ModeChanged(mode)) => {
                let planning = run.plan_mode() == Some(mode.as_str());
                let default = run.is_default(&mode);
                if let Some(modes) = &mut run.modes {
                    modes.current = mode.clone();
                }
                // The preset follows the agent's mode, as when it leaves its plan mode by the
                // person's answer to its own plan (ADR 0044); only Silt's own switch into plan
                // mode for one Plan first turn, which it undoes, leaves the preset be.
                let temporary = planning && run.back_to.is_some();
                if !temporary {
                    run.back_to = None;
                    let follows = preset_following(&mode, planning, default, self.preset(thread));
                    follow_preset_in_settings(self.acp.get_mut(&thread).expect("caller checked"), follows);
                    if follows != self.preset(thread) {
                        self.keep_choice(thread, |record| {
                            record.preset = follows.as_str().to_owned();
                            record.mode = Some(mode);
                        })
                        .await?;
                    }
                    self.remember_seen(thread);
                }
            }
            AcpEvent::Agent(silt_acp::Event::Settings(settings)) => {
                run.settings = settings;
                self.remember_seen(thread);
                self.keep_settings(thread).await?;
            }
            AcpEvent::Agent(silt_acp::Event::Commands(commands)) => {
                run.commands = commands;
                self.remember_seen(thread);
            }
            AcpEvent::Agent(silt_acp::Event::Suggestion(suggestion)) => {
                // One that comes while it works is for a turn already gone.
                run.suggestion = suggestion.filter(|_| matches!(run.state, AgentState::Idle));
            }
            AcpEvent::Agent(silt_acp::Event::Refused(why)) => run.error = Some(why),
            AcpEvent::Agent(silt_acp::Event::Steered { text, outcome }) => self.steered(thread, text, outcome).await?,
            AcpEvent::Agent(silt_acp::Event::Working) => {
                run.suggestion = None;
                // Working on a prompt of Silt's, it is already; else it took
                // something up by itself, and stops at its own turn's end.
                if matches!(run.state, AgentState::Idle | AgentState::AwaitingInput) {
                    self.agent_woke(thread).await?;
                    self.acp.get_mut(&thread).expect("caller checked").state = AgentState::Working;
                }
            }
            AcpEvent::Agent(silt_acp::Event::Update(update)) => self.acp_update(thread, update).await?,
            AcpEvent::Agent(silt_acp::Event::Permission(permission)) => self.permission_asked(thread, permission).await,
            AcpEvent::Agent(silt_acp::Event::Question(question)) => self.question_asked(thread, question).await?,
            AcpEvent::Agent(silt_acp::Event::SignIn(methods)) => {
                let name = run.info.name.clone();
                self.sign_in_needed(thread, methods).await?;
                self.queue_first_waiting(thread).await?;
                let why = format!("{name} needs you to sign in to it on this machine");
                self.ask_ended_early(thread, why).await;
                self.research_needs_sign_in(thread);
            }
            AcpEvent::Agent(silt_acp::Event::Context { used, size, speed }) => {
                run.context = Some(ContextUse { used, size, speed });
            }
            AcpEvent::Agent(silt_acp::Event::TurnUsage { .. })
                if run.transcript.as_ref().is_some_and(transcript::Transcript::tells_usage) => {}
            AcpEvent::Agent(silt_acp::Event::TurnUsage { input, output, cache_read, cache_write, reasoning, by_model }) => {
                let model = run.usage_model();
                let local = run.info.id == "local" || run.local_model.is_some();
                // What the turn cost comes after what it said.
                self.flush_acp(thread).await?;
                let id = uuid::Uuid::now_v7().simple().to_string();
                let records: Vec<String> = if by_model.is_empty() {
                    vec![acp::usage_detailed(&id, input, output, cache_read, cache_write, reasoning, model.as_deref(), local)]
                } else {
                    by_model
                        .iter()
                        .enumerate()
                        .map(|(n, spent)| {
                            acp::usage_detailed(
                                &format!("{id}-{n}"),
                                spent.input,
                                spent.output,
                                spent.cache_read,
                                spent.cache_write,
                                spent.reasoning,
                                Some(&spent.model),
                                local,
                            )
                        })
                        .collect()
                };
                for record in records {
                    self.record_acp(thread, &record).await?;
                }
            }
            AcpEvent::Agent(silt_acp::Event::TurnEnded { reason }) => {
                self.flush_acp(thread).await?;
                self.record_acp(thread, &acp::stop(reason.as_str())).await?;
                self.guide_written(thread, &reason).await?;
                // What the agent wrote in a doc or a sheet this turn is kept as
                // a version, so the person can go back to before the next one.
                let edited = std::mem::take(&mut self.acp.get_mut(&thread).expect("caller checked").edited);
                for id in edited {
                    if let Err(error) =
                        self.save_edited_version(&thread.to_string(), &id, Some("After the agent's turn".into())).await
                    {
                        tracing::warn!(%thread, artifact = %id, "keeping the agent's edits as a version failed: {error}");
                    }
                }
                let run = self.acp.get_mut(&thread).expect("caller checked");
                run.own_turn = false;
                // An agent that puts its plan to the person itself asks when it is
                // one; its turn may end to wait on its subagents, or to ask.
                let planned = std::mem::take(&mut run.planning) && reason == silt_acp::StopReason::EndTurn && !run.presents_plans;
                run.state = if planned && run.still_planning() {
                    AgentState::AwaitingInput
                } else {
                    // An agent that left its plan mode by itself chose
                    // where to go on.
                    if !run.still_planning() {
                        run.back_to = None;
                    }
                    AgentState::Idle
                };
                run.permissions_dropped(thread);
                run.auto.turn_ended();
                run.tool_kinds.clear();
                run.tool_said.clear();
                run.calls_running.clear();
                let signing_in = run.sign_in.is_some();
                let said = std::mem::take(&mut run.last_said);
                let stopped = run.stopped;
                self.questions_dropped(thread).await?;
                self.ask_turn_ended(thread, &reason, stopped, said.clone()).await;
                self.research_turn_ended(thread, &reason, stopped, said).await;
                if !signing_in && (self.restart_for_servers(thread).await || self.restart_for_folders(thread).await) {
                    return Ok(());
                }
                // The queue waits for the sign-in, as the agent would refuse it too.
                if !signing_in {
                    self.next_prompt(thread).await?;
                }
                self.hand_over_reports(thread).await?;
                self.cloud_hand_over_news(thread).await?;
            }
            AcpEvent::Agent(silt_acp::Event::Settled) => {
                run.settles = true;
                if run.own_turn {
                    self.end_own_turn(thread).await;
                }
            }
            AcpEvent::Agent(silt_acp::Event::Failed(error)) => run.error = Some(crate::protocol::error_chain(&*error)),
            AcpEvent::Agent(silt_acp::Event::Milestone(_)) => {}
            AcpEvent::Agent(silt_acp::Event::Exited) => {
                let run = self.acp.get_mut(&thread).expect("caller checked");
                run.background.clear();
                run.subagents.clear();
                run.state = AgentState::Stopped;
                run.handle = None;
                if let Some(sign_in) = run.sign_in.as_mut() {
                    sign_in.agent_exited(&run.info.name, run.error.as_deref());
                }
                let why = run.error.clone().unwrap_or_else(|| "its agent stopped".to_owned());
                self.close_agent_session(thread).await?;
                self.ask_ended_early(thread, why.clone()).await;
                self.research_ended_early(thread, why).await;
            }
        }
        Ok(())
    }

    /// Ends what the thread's agent left open, as its process is gone.
    async fn close_agent_session(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        self.flush_acp(thread).await?;
        self.own_turn_ended(thread).await?;
        // What it left running went with it.
        if let Some(session) = self.acp[&thread].session.clone() {
            self.stop_left_tasks(thread, Some(&session)).await?;
        }
        let run = self.acp.get_mut(&thread).expect("caller checked");
        run.permissions_dropped(thread);
        let session = run.session.clone();
        self.questions_dropped(thread).await?;
        if let Some(id) = session {
            self.close_open_tool(&id).await?;
            if let Some(session) = self.session_mut(&id) {
                session.live = false;
                session.in_turn = false;
                let agent = session.record.agent.clone();
                self.store.session_ended(&agent, &id, now_ms()).await?;
            }
        }
        Ok(())
    }

    /// The agent's session is up: a loaded one continues its recording, a
    /// new one starts its own, primed with the thread's conversation.
    /// The agent's own session, kept as one the thread holds, so the offer to
    /// import sessions doesn't take it for one never brought in. It goes in
    /// the imports Silt keeps rather than its sessions, which it captures.
    async fn hold_native_session(&self, thread: ThreadId, agent_id: &str, native: &str) -> Result<(), CoreError> {
        let Some(agent) = native_agent(agent_id) else { return Ok(()) };
        if !silt_agents::is_safe_id(native) {
            return Ok(());
        }
        let record = silt_store::ImportRecord {
            agent: agent.id().to_owned(),
            session_id: native.to_owned(),
            thread,
            family: self.threads[&thread].family,
        };
        self.store.add_import(&record, now_ms()).await?;
        Ok(())
    }

    async fn acp_ready(&mut self, thread: ThreadId, native: &str, loaded: bool) -> Result<(), CoreError> {
        let run = self.acp.get_mut(&thread).expect("caller checked");
        run.ready_once = true;
        run.state = AgentState::Idle;
        run.transcript = transcript::Transcript::of(&run.info.id, &run.checkout, native);
        // The registry's name, as the picker shows it; the agent's own is often its package's.
        let (checkout_id, checkout, agent_id, name) =
            (run.checkout_id, run.checkout.clone(), run.info.id.clone(), run.info.name.clone());
        let earlier = run.load.take().filter(|(_, earlier)| loaded && earlier == native);
        self.hold_native_session(thread, &agent_id, native).await?;
        if let Some((id, _)) = earlier
            && self.continue_session(&id, checkout_id).await?
        {
            self.acp.get_mut(&thread).expect("caller checked").session = Some(id);
            return Ok(());
        }
        // An asked agent starts with only what it was asked (ADR 0120).
        let primer = if self.asks.asked_in(thread).is_some() || self.research.is_isolated_thread(thread) {
            None
        } else {
            self.primer(thread, &agent_id)
        };
        let id = uuid::Uuid::now_v7().simple().to_string();
        self.register_session(NewSession {
            agent: &acp::Acp,
            id: id.clone(),
            thread,
            family: self.threads[&thread].family,
            checkout_id,
            agent_cwd: checkout.clone(),
            checkout_root: checkout,
            transcript: None,
            restored: Vec::new(),
            restored_side: Vec::new(),
        })
        .await?;
        let account = self.acp.get(&thread).expect("caller checked").account.clone();
        self.note_session_account(&id, account.as_str()).await?;
        let run = self.acp.get_mut(&thread).expect("caller checked");
        run.session = Some(id);
        // A chat continued here keeps its own primer when the thread has none.
        run.primer = primer.or(run.primer.take());
        self.record_acp(thread, &acp::session(&agent_id, &name, native)).await
    }

    async fn acp_update(&mut self, thread: ThreadId, update: Update) -> Result<(), CoreError> {
        let run = self.acp.get_mut(&thread).expect("caller checked");
        run.said_at = Some(Instant::now());
        let says = matches!(update, Update::AgentText(_) | Update::Thought(_) | Update::ToolCall { .. });
        if says && !run.reports_work && !run.own_turn && run.state == AgentState::Idle {
            // Working, so a prompt sent meanwhile waits for it rather than
            // being folded into what it does.
            run.own_turn = true;
            run.state = AgentState::Working;
            // An agent that can't say why it went on, as Copilot, goes first
            // for the output of the shell whose end set it off.
            let read = match &update {
                Update::ToolCall { input: Some(input), .. } => input.get("shellId").and_then(serde_json::Value::as_str),
                _ => None,
            };
            if let Some(task) = read.and_then(|shell| run.background.get(shell)) {
                let label = run.labels.get(&task.call).cloned();
                run.woke_by.push(ended(Some("background"), label.as_deref(), "ended"));
            }
            self.agent_woke(thread).await?;
        }
        let run = self.acp.get_mut(&thread).expect("caller checked");
        match update {
            Update::AgentText(text) => {
                if !run.thought.is_empty() {
                    self.flush_acp(thread).await?;
                }
                let after = self.said_after(thread, |run| &run.text);
                self.announce_text(thread, TextKind::Message, &text, after);
                let run = self.acp.get_mut(&thread).expect("caller checked");
                run.text.push_str(&text);
                run.last_said.push_str(&text);
            }
            Update::Thought(text) => {
                if !run.text.is_empty() {
                    self.flush_acp(thread).await?;
                }
                let after = self.said_after(thread, |run| &run.thought);
                self.announce_text(thread, TextKind::Thought, &text, after);
                let run = self.acp.get_mut(&thread).expect("caller checked");
                if run.thought.is_empty() {
                    run.thought_ms = now_ms();
                }
                run.thought.push_str(&text);
            }
            Update::UserText(_) => {}
            Update::ToolCall { id, title, kind, input, paths } => {
                run.last_said.clear();
                run.calls_running.insert(id.clone());
                run.labels.insert(id.clone(), label_of(&title, &kind, input.as_ref()));
                run.tool_kinds.insert(id.clone(), kind.clone());
                run.tool_said.insert(id.clone(), (title.clone(), input.clone()));
                self.flush_acp(thread).await?;
                self.record_acp(thread, &acp::tool_call(&id, &title, &kind, input.as_ref(), &paths)).await?;
            }
            Update::ToolUpdate { id, status, output, title, input, task, images } => {
                let images = run.images_of(&id, images, matches!(status.as_deref(), Some("completed" | "failed")));
                if let Some((said_title, said_input)) = run.tool_said.get(&id).cloned() {
                    let title = title.unwrap_or_else(|| said_title.clone());
                    let input = input.or_else(|| said_input.clone());
                    if (&title, &input) != (&said_title, &said_input) {
                        let kind = run.tool_kinds.get(&id).cloned().unwrap_or_default();
                        run.labels.insert(id.clone(), label_of(&title, &kind, input.as_ref()));
                        run.tool_said.insert(id.clone(), (title.clone(), input.clone()));
                        self.flush_acp(thread).await?;
                        self.record_acp(thread, &acp::tool_update(&id, &title, &kind, input.as_ref())).await?;
                    }
                }
                let run = self.acp.get_mut(&thread).expect("caller checked");
                if let Some(output) = &output {
                    let before = run.tool_output.insert(id.clone(), output.clone()).unwrap_or_default();
                    self.announce_tool_output(thread, &id, &before, output);
                }
                if let Some(status @ ("completed" | "failed")) = status.as_deref() {
                    let run = self.acp.get_mut(&thread).expect("caller checked");
                    run.tool_output.remove(&id);
                    run.calls_running.remove(&id);
                    self.flush_acp(thread).await?;
                    let session = self.run_session(thread);
                    let images = self.keep_tool_images(thread, session, images).await?;
                    self.record_acp(thread, &acp::tool_result(&id, status, output.as_deref(), &images)).await?;
                }
                if let Some(news) = task {
                    let run = self.acp.get_mut(&thread).expect("caller checked");
                    if run.ignored_tasks.contains(&id) {
                        return Ok(());
                    }
                    if run.stopped_tasks.contains(&id) {
                        if news.status != "running" {
                            run.hush = Some(run.labels.get(&id).cloned().unwrap_or_default());
                        }
                        return Ok(());
                    }
                    if news.status != "running" && run.read_ended.contains(&id) {
                        return Ok(());
                    }
                    // Silt saw its process end before the agent said so:
                    // only how it ended is news.
                    let seen_ended = news.kind.as_deref() == Some("background")
                        && news.status != "running"
                        && news.id.as_ref().is_some_and(|task| !run.background.contains_key(task));
                    if seen_ended && news.status == "completed" {
                        return Ok(());
                    }
                    track_background(run, &id, &news, None);
                    track_subagent(&mut run.subagents, &id, &news, None);
                    // Between turns, what ended is what the agent will likely go on about.
                    if news.status != "running" && run.state == AgentState::Idle && !seen_ended {
                        let label = run.labels.get(&id).cloned();
                        run.woke_by.push(ended(news.kind.as_deref(), label.as_deref(), &news.status));
                    }
                    self.flush_acp(thread).await?;
                    let record = acp::task(&id, news.id.as_deref(), news.kind.as_deref(), &news.status);
                    self.record_acp(thread, &record).await?;
                }
            }
            Update::Plan(steps) => {
                self.flush_acp(thread).await?;
                self.record_acp(thread, &acp::plan(&steps)).await?;
            }
            Update::Within { parent, update } => self.acp_within(thread, parent, *update).await?,
        }
        Ok(())
    }

    /// How many entries the history had when the words `held` holds began,
    /// counted as they begin.
    fn said_after(&mut self, thread: ThreadId, held: fn(&AcpRun) -> &String) -> Option<usize> {
        let run = self.acp.get(&thread).expect("caller checked");
        if !held(run).is_empty() {
            return run.said_after;
        }
        let after = Some(self.history_entries(thread).len());
        self.acp.get_mut(&thread).expect("caller checked").said_after = after;
        after
    }

    /// The agent went on by itself, without a prompt: what it said before
    /// is the turn before's, and a turn of its own opens (ADR 0050).
    async fn agent_woke(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        self.flush_acp(thread).await?;
        let run = self.acp.get_mut(&thread).expect("caller checked");
        let mut cause = (!run.woke_by.is_empty()).then(|| std::mem::take(&mut run.woke_by).join("; "));
        // What ended since is what it goes on about; a command the person
        // stopped is, when nothing else ended.
        let hushed = run.hush.take().filter(|_| cause.is_none());
        if let Some(label) = &hushed {
            cause = Some(ended(Some("background"), Some(label).filter(|label| !label.is_empty()).map(String::as_str), "stopped"));
        }
        // Once stopped, nothing the agent left running starts it again
        // before the person does: ACP can't stop a background command, but
        // what the agent would do about it is stopped. An agent on v1, as
        // Copilot, ignores a cancel with no prompt to cancel, so it is
        // stopped as Stop agent does; the next prompt starts it again.
        let stopped = if run.stopped {
            Some(acp::Stopped::Agent)
        } else {
            // Stopping an agent on v1 would stop it for good, not the turn.
            hushed.filter(|_| run.reports_work).map(|_| acp::Stopped::Command)
        };
        if stopped.is_some() {
            send(run, if run.reports_work { Command::Cancel } else { Command::Stop });
        }
        self.record_acp(thread, &acp::wake(cause.as_deref(), stopped)).await
    }

    /// Ends the turn an agent that doesn't say when it stops opened by
    /// itself, before what comes after it.
    async fn own_turn_ended(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        let run = self.acp.get_mut(&thread).expect("caller checked");
        if !std::mem::take(&mut run.own_turn) {
            return Ok(());
        }
        self.flush_acp(thread).await?;
        self.record_acp(thread, &acp::stop(silt_acp::StopReason::EndTurn.as_str())).await
    }

    /// Ends the turns agents that won't say when they stop opened by
    /// themselves, once they have gone quiet with no tool call running and
    /// nothing asked, and sends what was queued meanwhile.
    pub(crate) async fn end_quiet_own_turns(&mut self) {
        let quiet: Vec<ThreadId> = self
            .acp
            .iter()
            .filter(|(_, run)| {
                run.own_turn
                    && run.calls_running.is_empty()
                    && run.asking.is_empty()
                    && run.questions.is_empty()
                    && run
                        .said_at
                        .is_some_and(|said| said.elapsed() >= if run.settles { OWN_TURN_SILENT } else { OWN_TURN_QUIET })
            })
            .map(|(thread, _)| *thread)
            .collect();
        for thread in quiet {
            self.end_own_turn(thread).await;
            self.agent_changed(thread).await;
        }
    }

    /// Ends the turn the thread's agent opened by itself, and sends what
    /// was queued meanwhile.
    async fn end_own_turn(&mut self, thread: ThreadId) {
        if let Err(error) = self.own_turn_ended(thread).await {
            warn!(%error, "could not record the end of the agent's turn");
        }
        if let Some(run) = self.acp.get_mut(&thread).filter(|run| run.state == AgentState::Working) {
            run.state = AgentState::Idle;
        }
        if let Err(error) = self.next_prompt(thread).await {
            warn!(%error, "could not send the next prompt");
        }
    }

    /// Marks done what agents that don't say when their background commands
    /// end, as Copilot, left running and none of their processes runs any
    /// more: Copilot hears of a detached shell's end and may never read it,
    /// which is all Silt would hear.
    pub(crate) async fn notice_ended_background(&mut self) {
        self.read_transcripts().await;
        let mut due = Vec::new();
        for (thread, run) in &mut self.acp {
            if run.reports_work || run.background.is_empty() || run.background_checked.elapsed() < BACKGROUND_CHECK {
                continue;
            }
            run.background_checked = Instant::now();
            let Some(handle) = run.handle.clone() else { continue };
            let tasks: Vec<(String, String)> = run
                .background
                .iter()
                .filter(|(_, kept)| !kept.command.trim().is_empty() && kept.started.elapsed() >= BACKGROUND_CHECK)
                .map(|(task, kept)| (task.clone(), kept.command.clone()))
                .collect();
            if !tasks.is_empty() {
                due.push((*thread, handle, tasks));
            }
        }
        for (thread, handle, tasks) in due {
            let commands: Vec<String> = tasks.iter().map(|(_, command)| command.clone()).collect();
            let running = match tokio::task::spawn_blocking(move || handle.commands_running(&commands)).await {
                Ok(Ok(running)) => running,
                Ok(Err(error)) => {
                    warn!(%error, "could not read this machine's processes");
                    continue;
                }
                Err(error) => {
                    warn!(%error, "could not look for the agent's background commands");
                    continue;
                }
            };
            let ended: Vec<String> =
                tasks.into_iter().zip(running).filter(|(_, running)| !running).map(|((task, _), _)| task).collect();
            if ended.is_empty() {
                continue;
            }
            for task in ended {
                if let Err(error) = self.background_ended(thread, &task, None).await {
                    warn!(%error, %thread, "could not record that a background command ended");
                }
            }
            self.agent_changed(thread).await;
        }
    }

    /// Records what agents' own logs told since last read and ACP doesn't
    /// say: compactions, and the ends of what Claude's adapter left running,
    /// as it doesn't say so of a PowerShell command.
    async fn read_transcripts(&mut self) {
        let mut due = Vec::new();
        for (thread, run) in &mut self.acp {
            let Some(transcript) = run.transcript.clone() else { continue };
            if run.transcript_read.elapsed() < BACKGROUND_CHECK {
                continue;
            }
            run.transcript_read = Instant::now();
            due.push((*thread, run.checkout.clone(), transcript));
        }
        for (thread, checkout, mut transcript) in due {
            let read = tokio::task::spawn_blocking(move || transcript.read(&checkout).map(|told| (transcript, told)));
            let (transcript, told) = match read.await {
                Ok(Ok(read)) => read,
                Ok(Err(error)) => {
                    warn!(%error, %thread, "could not read the agent's transcript");
                    continue;
                }
                Err(error) => {
                    warn!(%error, %thread, "could not read the agent's transcript");
                    continue;
                }
            };
            let Some(run) = self.acp.get_mut(&thread) else { continue };
            run.transcript = Some(transcript);
            for record in told.usage.iter().filter_map(acp::call_usage) {
                if let Err(error) = self.record_acp(thread, &record).await {
                    warn!(%error, %thread, "could not record what the agent's model calls took");
                }
            }
            let mut changed = false;
            for summary in told.compactions {
                changed = true;
                if let Err(error) = self.compacted(thread, summary.as_deref()).await {
                    warn!(%error, %thread, "could not record the agent's compaction");
                }
            }
            for ended in told.ended {
                let run = self.acp.get_mut(&thread).expect("looked up above");
                let recorded = if let Some(kept) = run.background.get(&ended.id) {
                    run.read_ended.insert(kept.call.clone());
                    self.background_ended(thread, &ended.id, Some(ended.status)).await
                } else if let Some(call) = subagent_of(&run.subagents, &ended) {
                    run.read_ended.insert(call.clone());
                    self.subagent_ended(thread, &call, &ended).await
                } else {
                    continue;
                };
                changed = true;
                if let Err(error) = recorded {
                    warn!(%error, %thread, "could not record that work left running ended");
                }
            }
            if changed {
                self.agent_changed(thread).await;
            }
        }
    }

    /// Records that the agent compacted its context, after what it said
    /// before.
    async fn compacted(&mut self, thread: ThreadId, summary: Option<&str>) -> Result<(), CoreError> {
        self.flush_acp(thread).await?;
        self.record_acp(thread, &acp::compaction(summary)).await
    }

    /// Records that the background command `task` ended: as `status` where
    /// something said how, else as Silt saw it, done until the agent says
    /// how it ended.
    async fn background_ended(&mut self, thread: ThreadId, task: &str, status: Option<TaskStatus>) -> Result<(), CoreError> {
        let Some(run) = self.acp.get_mut(&thread) else { return Ok(()) };
        let Some(kept) = run.background.remove(task) else { return Ok(()) };
        // A subagent's command sets off the subagent, not the agent.
        if run.state == AgentState::Idle && kept.parent.is_none() {
            let label = run.labels.get(&kept.call).cloned();
            let how = status.map_or("ended", TaskStatus::as_str);
            run.woke_by.push(ended(Some("background"), label.as_deref(), how));
        }
        let status = status.unwrap_or(TaskStatus::Completed).as_str();
        self.flush_acp(thread).await?;
        let record = acp::task(&kept.call, Some(task), Some("background"), status);
        self.record_acp(thread, &placed(record, kept.parent.as_deref())).await
    }

    /// Records that the subagent started by `call` ended, as the transcript
    /// told: Claude's adapter may never say so.
    async fn subagent_ended(&mut self, thread: ThreadId, call: &str, ended: &silt_agents::Task) -> Result<(), CoreError> {
        let Some(run) = self.acp.get_mut(&thread) else { return Ok(()) };
        let Some(ended_sub) = remove_subagent(&mut run.subagents, call) else { return Ok(()) };
        let status = ended.status.as_str();
        if run.state == AgentState::Idle && ended_sub.parent.is_none() {
            let label = run.labels.get(call).cloned();
            run.woke_by.push(self::ended(Some("subagent"), label.as_deref(), status));
        }
        self.flush_acp(thread).await?;
        let id = ended_sub.agent.unwrap_or_else(|| ended.id.clone());
        let record = acp::task(call, Some(&id), Some("subagent"), status);
        self.record_acp(thread, &placed(record, ended_sub.parent.as_deref())).await
    }

    /// Records what a subagent did, inside the call `parent` that started
    /// it: its messages, tool calls and their results, and the work it left
    /// running. Its thoughts and plan stay its own.
    async fn acp_within(&mut self, thread: ThreadId, parent: String, update: Update) -> Result<(), CoreError> {
        match update {
            Update::AgentText(text) => {
                let run = self.acp.get_mut(&thread).expect("caller checked");
                if let Some((call, said)) = &mut run.within
                    && *call == parent
                {
                    said.push_str(&text);
                    return Ok(());
                }
                self.flush_within(thread).await?;
                self.acp.get_mut(&thread).expect("caller checked").within = Some((parent, text));
            }
            Update::ToolCall { id, title, kind, input, paths } => {
                let run = self.acp.get_mut(&thread).expect("caller checked");
                run.tool_kinds.insert(id.clone(), kind.clone());
                run.labels.insert(id.clone(), label_of(&title, &kind, input.as_ref()));
                run.tool_said.insert(id.clone(), (title.clone(), input.clone()));
                self.flush_within(thread).await?;
                self.record_acp(thread, &acp::within(&acp::tool_call(&id, &title, &kind, input.as_ref(), &paths), &parent))
                    .await?;
            }
            Update::ToolUpdate { id, status, output, title, input, task, images } => {
                let ended = matches!(status.as_deref(), Some("completed" | "failed"));
                let images = self.acp.get_mut(&thread).expect("caller checked").images_of(&id, images, ended);
                self.flush_within(thread).await?;
                if let Some(title) = title {
                    let kind = self.acp[&thread].tool_kinds.get(&id).cloned().unwrap_or_default();
                    let record = acp::tool_update(&id, &title, &kind, input.as_ref());
                    self.record_acp(thread, &acp::within(&record, &parent)).await?;
                }
                if let Some(status @ ("completed" | "failed")) = status.as_deref() {
                    let session = self.run_session(thread);
                    let images = self.keep_tool_images(thread, session, images).await?;
                    let record = acp::tool_result(&id, status, output.as_deref(), &images);
                    self.record_acp(thread, &acp::within(&record, &parent)).await?;
                }
                if let Some(news) = task {
                    let run = self.acp.get_mut(&thread).expect("caller checked");
                    let told = run.stopped_tasks.contains(&id) || run.read_ended.contains(&id);
                    if (news.status != "running" && told) || run.ignored_tasks.contains(&id) {
                        return Ok(());
                    }
                    track_background(run, &id, &news, Some(&parent));
                    track_subagent(&mut run.subagents, &id, &news, Some(&parent));
                    let record = acp::task(&id, news.id.as_deref(), news.kind.as_deref(), &news.status);
                    self.record_acp(thread, &acp::within(&record, &parent)).await?;
                }
            }
            Update::Thought(_) | Update::UserText(_) | Update::Plan(_) | Update::Within { .. } => {}
        }
        Ok(())
    }

    /// Records a subagent's message streamed so far.
    async fn flush_within(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        let run = self.acp.get_mut(&thread).expect("caller checked");
        match run.within.take() {
            Some((call, said)) if !said.trim().is_empty() => {
                self.record_acp(thread, &acp::within(&acp::message(&said), &call)).await
            }
            _ => Ok(()),
        }
    }

    /// Records the message or thought streamed so far.
    async fn flush_acp(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        self.flush_within(thread).await?;
        let run = self.acp.get_mut(&thread).expect("caller checked");
        let thought = std::mem::take(&mut run.thought);
        let thought_ms = run.thought_ms;
        let text = std::mem::take(&mut run.text);
        if let Some((_, said)) = &mut run.guiding
            && !text.is_empty()
        {
            if !said.is_empty() {
                said.push_str("\n\n");
            }
            said.push_str(&text);
        }
        if !thought.is_empty() {
            self.record_acp(thread, &acp::thought(&thought, thought_ms)).await?;
        }
        if !text.is_empty() {
            self.record_acp(thread, &acp::message(&text)).await?;
        }
        Ok(())
    }

    /// Keeps `text` as the request's change guide, or asks the fork's agent
    /// running here to write it, and keeps its answer once its turn ends.
    pub(crate) async fn mr_guide(&mut self, selector: &str, text: Option<String>) -> Result<&'static str, CoreError> {
        let (family_id, request) = self.find_mr(selector)?;
        if let Some(text) = text {
            if text.trim().is_empty() {
                return Err(CoreError::Invalid("the guide is empty".into()));
            }
            let by = match self.own_user(request.target) {
                user if user.is_empty() => "you".to_owned(),
                user => user,
            };
            self.keep_guide(family_id, &request, text, by).await?;
            return Ok("kept");
        }
        let ready = self.acp.get(&request.fork).is_some_and(|run| run.state == AgentState::Idle);
        if !ready {
            return Err(CoreError::Invalid(
                "start an agent in the fork and let it finish its turn to have it write the guide, or write one yourself".into(),
            ));
        }
        self.acp.get_mut(&request.fork).expect("checked above").guiding = Some((request.id, String::new()));
        let me = self.own_user(request.fork);
        self.send_prompt(request.fork, &me, GUIDE_PROMPT, Given::default()).await?;
        Ok("asked")
    }

    /// Keeps what the agent wrote for a guide, once its turn ended well.
    async fn guide_written(&mut self, thread: ThreadId, reason: &silt_acp::StopReason) -> Result<(), CoreError> {
        let Some((mr, said)) = self.acp.get_mut(&thread).and_then(|run| run.guiding.take()) else {
            return Ok(());
        };
        if *reason != silt_acp::StopReason::EndTurn || said.trim().is_empty() {
            return Ok(());
        }
        let (family_id, request) = self.find_mr(&mr.to_string())?;
        let by = self.acp.get(&thread).map_or_else(|| "an agent".to_owned(), |run| run.info.name.clone());
        self.keep_guide(family_id, &request, said, by).await
    }

    pub(crate) async fn record_acp(&mut self, thread: ThreadId, line: &str) -> Result<(), CoreError> {
        let Some(session) = self.acp.get(&thread).and_then(|run| run.session.clone()) else {
            return Ok(());
        };
        self.record_line(&session, "main", line.to_owned(), None).await
    }

    /// The session and checkout of the agent the daemon runs in `thread`.
    pub(crate) fn acp_run_place(&self, thread: ThreadId) -> Option<(String, PathBuf)> {
        let run = self.acp.get(&thread)?;
        Some((run.session.clone()?, run.checkout.clone()))
    }

    /// Keeps each file beside the session, as text redacted like the rest of
    /// the conversation, and answers with the names it's kept under.
    /// The session the thread's agent records to, which files kept with it
    /// are attached to.
    fn run_session(&mut self, thread: ThreadId) -> Option<silt_log::SessionRef> {
        let id = self.acp.get(&thread).and_then(|run| run.session.clone())?;
        self.session_mut(&id).map(|session| session.reference())
    }

    async fn record_attachments(&mut self, thread: ThreadId, attachments: &[Attachment]) -> Result<Vec<String>, CoreError> {
        let Some(id) = self.acp.get(&thread).and_then(|run| run.session.clone()) else {
            return Ok(Vec::new());
        };
        let Some(reference) = self.session_mut(&id).map(|session| session.reference()) else {
            return Ok(Vec::new());
        };
        let family = self.threads[&thread].family;
        let mut names = Vec::new();
        for attachment in attachments {
            let bytes = match std::str::from_utf8(&attachment.data) {
                Ok(text) => {
                    let (redacted, found) = self.redactor.replace_found(text);
                    self.learn_secrets(found);
                    redacted.into_bytes()
                }
                Err(_) => attachment.data.clone(),
            };
            let blob = self.store.blobs().put(&bytes).await?;
            let name = attachment_name(&blob.to_string(), &attachment.name);
            let op = ConvOp::Attachment { session: reference.clone(), name: name.clone(), blob };
            self.append_conv(family, thread, Author::User, op).await?;
            names.push(name);
        }
        Ok(names)
    }
}

/// What `silt mcp` needs to find this daemon, which an agent's filtered
/// environment leaves out.
/// `start` rewritten to run in Silt's sandbox: through `silt sandbox-run`,
/// with the sandbox's variables, and Silt's MCP server reaching the daemon
/// through the run's channel.
/// Tasks that end with the value, such as a run's gateway with its agent.
pub(crate) struct Aborting(pub(crate) Vec<tokio::task::JoinHandle<()>>);

impl Drop for Aborting {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

pub(crate) fn sandboxed(
    start: &mut Start,
    given: Vec<(String, String)>,
    info: &AgentInfo,
    thread: ThreadId,
    data_dir: &Path,
    sandbox: &AcpSandbox,
) -> Result<Vec<tokio::task::JoinHandle<()>>, CoreError> {
    let key = silt_workspace::agent_key(&info.id);
    let agent = silt_agents::AGENTS.iter().copied().find(|agent| silt_workspace::agent_key(agent.id()) == key);
    let mut read_only = crate::sandbox::program_paths(std::ffi::OsStr::new(&start.program), &start.env);
    // Agents Silt downloaded, its built-in skills, and the thread's attached
    // files live in its data. The last is made now, as a mount needs it there.
    let attachments = attachments_dir(data_dir, thread);
    std::fs::create_dir_all(&attachments)?;
    // So is the memory everywhere, which agents read (ADR 0137).
    read_only.extend([data_dir.join("agents"), data_dir.join("skills"), attachments]);
    if !sandbox.isolated {
        let everywhere = silt_agents::memory::everywhere_dir(data_dir);
        std::fs::create_dir_all(&everywhere)?;
        read_only.push(everywhere);
    }
    let copilot = match &sandbox.copilot {
        Some(sign_in::CopilotAuth::Session(token)) => Some(token.as_str()),
        _ => None,
    };
    let mut prepared = crate::sandbox::prepare_agent(
        &crate::sandbox::Run {
            data_dir,
            thread: &sandbox.thread,
            agent,
            checkout: &start.cwd,
            workspace: &sandbox.workspace,
            scratch: &sandbox.scratch,
            reach: &sandbox.reach,
            token: &sandbox.token,
            env: std::mem::take(&mut start.env),
            given,
            read_only,
            // The gateway adds none of the workspace's credentials for a run's isolated thread.
            gateway_credentials: sandbox.isolated.then(Vec::new),
            relayed: sandbox.relayed.clone(),
        },
        copilot,
    )?;
    if let Some(mcp) = &mut start.mcp {
        mcp.env.extend(prepared.env.iter().filter(|(name, _)| name.starts_with("SILT_RUN_")).cloned());
    }
    start.deny_read = std::mem::take(&mut prepared.own_sign_in);
    // A direct driver's arguments carry the MCP servers and the denied files, as now set.
    if start.driver != silt_acp::Driver::Acp {
        *start = start.clone().for_driver(start.driver);
    }
    let all = prepared.command(&start.program, &start.args);
    start.program = all[0].to_string_lossy().into_owned();
    start.args = all[1..].iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
    start.env = prepared.env;
    if !prepared.missing.is_empty() {
        tracing::warn!(missing = ?prepared.missing, "credentials the workspace names had no secret to add");
    }
    if !prepared.refused.is_empty() {
        tracing::warn!(refused = ?prepared.refused, "what the workspace names was left out of the sandbox");
    }
    if !prepared.expected.is_empty() {
        tracing::warn!(expected = ?prepared.expected, "credentials the rules expect handed to the agent are missing");
    }
    let handle = tokio::runtime::Handle::current();
    let mut tasks = Vec::new();
    for outside in prepared.outside {
        tasks.push(outside.spawn(&handle)?);
    }
    // Held until the run's tasks are aborted, as it ends.
    let copies = prepared.handed;
    tasks.push(handle.spawn(async move {
        let _copies = copies;
        std::future::pending::<()>().await;
    }));
    Ok(tasks)
}

fn mcp_env(data_dir: &Path) -> Vec<(String, String)> {
    let mut env = vec![("SILT_HOME".to_owned(), data_dir.to_string_lossy().into_owned())];
    // Where the daemon's headless browser is, for `silt_artifact_check`,
    // which the agent's filtered environment would leave out.
    for name in ["XDG_RUNTIME_DIR", "PLAYWRIGHT_BROWSERS_PATH", "SILT_CHROMIUM"] {
        if let Some(value) = std::env::var_os(name) {
            env.push((name.to_owned(), value.to_string_lossy().into_owned()));
        }
    }
    env
}

/// The largest file a prompt takes, and all of a prompt's files together.
const ATTACHMENT_BYTES: usize = 10 << 20;
const ATTACHMENTS_BYTES: usize = 25 << 20;

/// The prompt's files from the web UI's base64.
/// The prompt's files: those sent in it, from the web UI's base64, and
/// those uploaded first, which have no limit (ADR 0121).
pub(crate) fn decode(attachments: Vec<PromptAttachment>, data_dir: &Path) -> Result<Given, CoreError> {
    let (uploads, sent): (Vec<_>, Vec<_>) = attachments.into_iter().partition(|attachment| attachment.upload.is_some());
    let uploaded = uploads
        .into_iter()
        .map(|attachment| {
            let path = crate::media::uploaded(data_dir, attachment.upload.as_deref().unwrap_or_default())?;
            Ok(crate::media::Uploaded { name: attachment.name, mime: attachment.mime, path })
        })
        .collect::<Result<_, CoreError>>()?;
    Ok(Given { sent: decode_sent(sent)?, uploaded })
}

fn decode_sent(attachments: Vec<PromptAttachment>) -> Result<Vec<Attachment>, CoreError> {
    let mut total = 0;
    attachments
        .into_iter()
        .map(|attachment| {
            let data = BASE64
                .decode(attachment.data.as_bytes())
                .map_err(|_| CoreError::Invalid(format!("{} didn't arrive whole", attachment.name)))?;
            total += data.len();
            if data.len() > ATTACHMENT_BYTES || total > ATTACHMENTS_BYTES {
                return Err(CoreError::Invalid(format!(
                    "{} is too large: a prompt takes files of up to 10 MiB, 25 MiB together",
                    attachment.name
                )));
            }
            Ok(Attachment { name: attachment.name, mime: attachment.mime, data })
        })
        .collect()
}

/// Where the files of a thread's prompts that the agent reads from disk are
/// kept: apart from other threads', so a sandbox shows its agent only its own.
pub(crate) fn attachments_dir(data_dir: &Path, thread: ThreadId) -> PathBuf {
    data_dir.join("attachments").join(thread.to_string())
}

/// Writes a file the agent can't take in the prompt itself where it can
/// read it, and answers with its path.
async fn save_attachment(data_dir: &Path, thread: ThreadId, attachment: &Attachment) -> Result<PathBuf, CoreError> {
    let hash = blake3::hash(&attachment.data).to_hex();
    let path = attachments_dir(data_dir, thread).join(attachment_name(&hash, &attachment.name));
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    tokio::fs::write(&path, &attachment.data).await?;
    Ok(path)
}

/// What the prompt says of the files given as files.
fn saved_note(saved: &[(String, String, PathBuf)]) -> String {
    let mut note = String::from("Files attached to this prompt, saved where you can read them:");
    for (name, mime, path) in saved {
        note.push_str(&format!("\n- {name} ({mime}): {}", path.display()));
    }
    note
}

/// Where a prompt's file is kept beside its session: under its content's
/// hash, so names can repeat, and as one plain path segment whatever the
/// browser called it.
pub(crate) fn attachment_name(hash: &str, name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = base.chars().map(|c| if c.is_control() || c == ':' { '_' } else { c }).collect();
    let safe = if safe.is_empty() || safe == "." || safe == ".." { "file".to_owned() } else { safe };
    format!("prompt/{}/{safe}", &hash[..hash.len().min(12)])
}

impl AcpRun {
    /// The images to keep with call `id`'s result: those of the update that
    /// ended it, else of the last update that gave any. Until it ends,
    /// they're held here and none are given.
    fn images_of(&mut self, id: &str, given: Vec<silt_acp::ToolImage>, ended: bool) -> Vec<silt_acp::ToolImage> {
        let held = if ended { self.tool_images.remove(id) } else { None };
        match (given.is_empty(), ended) {
            (false, true) => given,
            (true, true) => held.unwrap_or_default(),
            (false, false) => {
                self.tool_images.insert(id.to_owned(), given);
                Vec::new()
            }
            (true, false) => Vec::new(),
        }
    }

    /// Stops the agent. One still starting stops when it comes up and finds
    /// its run gone.
    pub(crate) fn stop(self) {
        if let Some(handle) = &self.handle {
            handle.send(Command::Stop);
        }
    }
}

/// Where each agent's modes and settings are kept, as it last listed them.
const SEEN: &str = "agents-seen.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Seen {
    modes: Option<crate::protocol::AgentModes>,
    settings: Vec<crate::protocol::AgentSetting>,
    #[serde(default)]
    takes: Option<Takes>,
    /// When they were seen; an agent's offer older than `ASK_AGAIN_MS` is asked for again.
    #[serde(default)]
    seen_ms: i64,
    /// It put a plan to the person itself, as Claude's ExitPlanMode does.
    #[serde(default)]
    presents_plans: bool,
    #[serde(default)]
    commands: Vec<crate::protocol::AgentCommand>,
    /// The ways it last offered to sign in, so an account can sign in
    /// without a thread (ADR 0230).
    #[serde(default)]
    sign_in: Vec<silt_acp::SignInMethod>,
    /// How it ran when it offered them ([`Launch::source`]): one started
    /// another way now is asked again. Empty where none was kept.
    #[serde(default)]
    source: String,
}

/// Whether to ask an agent what it offers now, from what was `seen` of it,
/// how it runs now (`source`), and when this daemon last `asked` it and how
/// it ran then. One started another way than it was seen is asked at once,
/// whatever its age, but only once that way, so one that doesn't answer
/// isn't asked on every look.
fn ask_now(seen: Option<&Seen>, source: &str, asked: Option<&(i64, String)>, now: i64) -> bool {
    let changed = seen.is_some_and(|seen| seen.source != source);
    let stale = seen.is_none_or(|seen| now - seen.seen_ms > ASK_AGAIN_MS);
    let asked_lately = asked.is_some_and(|(at, asked_source)| now - at <= ASK_AGAIN_MS && (!changed || asked_source == source));
    (changed || stale) && !asked_lately
}

/// Whether a setting is the agent's model: tagged so, or, untagged, called so.
pub(crate) fn is_model(category: &Option<String>, id: &str) -> bool {
    match category.as_deref() {
        Some(category) => category == "model",
        None => id == "model",
    }
}

/// The model a model setting's choice `id` stands for. An id without a
/// version, like Claude's `opus` or `default`, follows whatever the agent
/// takes it to mean today, which its name or description says (`Opus 5.5`).
fn model_named_by(id: &str, choice: Option<&silt_acp::Choice>) -> String {
    let versioned = |text: &str| text.bytes().any(|byte| byte.is_ascii_digit());
    if versioned(id) {
        return id.to_owned();
    }
    let short_and_versioned = |text: &&str| versioned(text) && text.split_whitespace().count() <= 4;
    choice
        .and_then(|choice| {
            Some(choice.name.as_str()).filter(short_and_versioned).or(choice.description.as_deref().filter(short_and_versioned))
        })
        .unwrap_or(id)
        .to_owned()
}

/// The name agent `agent` gives its model `model`, as last seen here.
pub(crate) fn seen_model_name(data_dir: &Path, agent: &str, model: &str) -> Option<String> {
    let seen = read_seen(data_dir).remove(agent)?;
    let setting = seen.settings.into_iter().find(|setting| is_model(&setting.category, &setting.id))?;
    setting.choices.into_iter().find(|choice| choice.id == model).map(|choice| choice.name)
}

/// The model setting of each agent, as last seen here: its id, and the
/// model each of its choices stands for.
#[derive(Debug, Default, Clone)]
pub(crate) struct SeenModels {
    pub(crate) setting: String,
    pub(crate) named: HashMap<String, String>,
}

pub(crate) fn seen_models(data_dir: &Path) -> HashMap<String, SeenModels> {
    read_seen(data_dir)
        .into_iter()
        .filter_map(|(agent, seen)| {
            let setting = seen.settings.into_iter().find(|setting| is_model(&setting.category, &setting.id))?;
            let named = setting
                .choices
                .into_iter()
                .map(|choice| {
                    let choice = silt_acp::Choice { id: choice.id, name: choice.name, description: choice.description };
                    (choice.id.clone(), model_named_by(&choice.id, Some(&choice)))
                })
                .collect();
            Some((agent, SeenModels { setting: setting.id, named }))
        })
        .collect()
}

/// What an agent takes attached to a prompt, as kept beside its modes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Takes {
    images: bool,
    files: bool,
}

impl From<Accepts> for Takes {
    fn from(accepts: Accepts) -> Self {
        Self { images: accepts.image, files: accepts.embedded }
    }
}

impl From<Takes> for Accepts {
    fn from(takes: Takes) -> Self {
        Self { image: takes.images, embedded: takes.files }
    }
}

/// What an agent offers, as a session opened only to ask it said.
#[derive(Debug)]
pub(crate) struct Offered {
    modes: Option<silt_acp::Modes>,
    settings: Vec<silt_acp::Setting>,
    accepts: Accepts,
    /// How the agent was started to be asked ([`Launch::source`]).
    source: String,
}

/// How long what an agent offers is taken as current: models and effort levels change with its releases.
const ASK_AGAIN_MS: i64 = 24 * 60 * 60 * 1000;

/// How long an agent asked what it offers may take to open its session.
const PROBE_WAIT: std::time::Duration = std::time::Duration::from_secs(90);
/// How long a daemon ending waits for the agents it was asking to stop.
const PROBES_ENDING: std::time::Duration = std::time::Duration::from_secs(5);

/// Where in a checkout a chat's files may be copied: a relative path of
/// plain names, as it may come from another person's browser.
fn copy_target(path: &str) -> Result<PathBuf, CoreError> {
    let path = Path::new(path.trim());
    let plain = path.components().all(|component| matches!(component, std::path::Component::Normal(_)));
    if path.as_os_str().is_empty() || !plain {
        return Err(CoreError::Invalid("copy the chat's files to a folder inside the checkout, such as `notes/chat`".into()));
    }
    Ok(path.to_owned())
}

/// Copies the files of a chat's folder, but not its git, into `to`. Links
/// are skipped, as they could point anywhere.
fn copy_chat_files(from: &Path, to: &Path) -> Result<(), CoreError> {
    if to.exists() && std::fs::read_dir(to)?.next().is_some() {
        return Err(CoreError::Invalid(format!("{} already has files; pick another folder for the chat's", to.display())));
    }
    fn copy(from: &Path, to: &Path, top: bool) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let target = to.join(entry.file_name());
            if top && entry.file_name() == ".git" {
                continue;
            }
            if kind.is_dir() {
                copy(&entry.path(), &target, false)?;
            } else if kind.is_file() {
                std::fs::copy(entry.path(), target)?;
            }
        }
        Ok(())
    }
    Ok(copy(from, to, true)?)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// A call as a person names it: the command it runs, or what its subagent
/// was asked to do.
fn label_of(title: &str, kind: &str, input: Option<&serde_json::Value>) -> String {
    let subject = silt_agents::tool::describe(title, Some(kind), input.unwrap_or(&serde_json::Value::Null)).subject;
    let label = subject.unwrap_or_else(|| title.to_owned());
    let line = label.lines().next().unwrap_or_default();
    if line.chars().count() > 80 { format!("{}…", line.chars().take(79).collect::<String>()) } else { line.to_owned() }
}

/// What ended, as the notice of the turn it set off says it.
/// Keeps what the agent, or one of its subagents (`parent`), left running in
/// the background, by the news of the call `call`.
fn track_background(run: &mut AcpRun, call: &str, news: &silt_acp::TaskNews, parent: Option<&str>) {
    let (Some("background"), Some(task)) = (news.kind.as_deref(), &news.id) else { return };
    if news.status != "running" {
        run.background.remove(task);
        return;
    }
    let command = run
        .tool_said
        .get(call)
        .and_then(|(_, input)| input.as_ref()?.get("command")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    run.background.entry(task.clone()).or_insert_with(|| Background {
        call: call.to_owned(),
        parent: parent.map(str::to_owned),
        started: Instant::now(),
        command,
    });
}

/// A subagent that is running counts, and one of a subagent's own subagents counts too:
/// the task list reports them under their parent's scope, so they all land in this one map.
fn track_subagent(subagents: &mut HashMap<String, Subagent>, call: &str, news: &silt_acp::TaskNews, parent: Option<&str>) {
    if news.kind.as_deref() != Some("subagent") {
        return;
    }
    if news.status == "running" {
        subagents.insert(call.to_owned(), Subagent { agent: news.id.clone(), parent: parent.map(str::to_owned) });
    } else {
        remove_subagent(subagents, call);
    }
}

/// Removes the subagent started by `call` and every subagent it started, directly or through
/// its own subagents: nothing it left running is still counted once it has ended.
fn remove_subagent(subagents: &mut HashMap<String, Subagent>, call: &str) -> Option<Subagent> {
    let removed = subagents.remove(call)?;
    let mut gone = vec![call.to_owned()];
    loop {
        let children: Vec<String> = subagents
            .iter()
            .filter(|(_, sub)| sub.parent.as_ref().is_some_and(|parent| gone.contains(parent)))
            .map(|(child, _)| child.clone())
            .collect();
        if children.is_empty() {
            break;
        }
        for child in children {
            subagents.remove(&child);
            gone.push(child);
        }
    }
    Some(removed)
}

/// The call of the running subagent a task notification names, by its call
/// or by the agent's id for it: a subagent set running again runs under the
/// call that woke it.
fn subagent_of(subagents: &HashMap<String, Subagent>, ended: &silt_agents::Task) -> Option<String> {
    if let Some(call) = ended.call.as_ref().filter(|call| subagents.contains_key(*call)) {
        return Some(call.clone());
    }
    subagents.iter().find(|(_, sub)| sub.agent.as_deref() == Some(ended.id.as_str())).map(|(call, _)| call.clone())
}

/// `record` where it belongs: inside the subagent started by `parent`, if one is.
fn placed(record: String, parent: Option<&str>) -> String {
    match parent {
        Some(parent) => acp::within(&record, parent),
        None => record,
    }
}

fn ended(kind: Option<&str>, label: Option<&str>, status: &str) -> String {
    let how = match status {
        "completed" => "finished",
        "failed" => "failed",
        "ended" => "ended",
        _ => "was stopped",
    };
    match (kind, label) {
        (Some("subagent"), Some(label)) => format!("The subagent “{label}” {how}"),
        (Some("subagent"), None) => format!("A subagent {how}"),
        (_, Some(label)) => format!("`{label}` {how} in the background"),
        (_, None) => format!("A command in the background {how}"),
    }
}

/// Asks `info`'s agent what it offers: opens a session in a folder of the daemon's own, which nothing is
/// prompted in, takes the modes and settings it lists, and stops it; it gives up once `ending` turns true.
async fn probe_agent(
    events: mpsc::UnboundedSender<Event>,
    info: AgentInfo,
    launch: (Launch, String),
    data_dir: PathBuf,
    ending: tokio::sync::watch::Receiver<bool>,
    round: std::sync::Arc<std::sync::Mutex<lifecycle::Round>>,
) {
    let asked = Instant::now();
    let (probe, offered) = ask_agent(&info, launch, &data_dir, ending).await;
    let took = asked.elapsed();
    lifecycle::probed(&info.id, &probe, took);
    let done = round.lock().unwrap_or_else(std::sync::PoisonError::into_inner).done(&info.id, &probe, took, Instant::now());
    if let Some(done) = done {
        done.log();
    }
    let _ = events.send(Event::AgentProbed { agent: info.id, offered });
}

/// Starts `info`'s agent as `launch` says, as a thread would, to ask it
/// what it offers; the answer is kept as of the launch's source.
async fn ask_agent(
    info: &AgentInfo,
    (launch, source): (Launch, String),
    data_dir: &Path,
    mut ending: tokio::sync::watch::Receiver<bool>,
) -> (lifecycle::Probe, Option<Offered>) {
    use lifecycle::Probe;
    let command = tokio::select! {
        command = launch.command(info, data_dir) => match command {
            Ok(command) => command,
            Err(error) => return (Probe::Failed(crate::protocol::error_chain(&error)), None),
        },
        _ = ending.wait_for(|ending| *ending) => return (Probe::Ending, None),
    };
    let (driver, registry::AgentCommand { program, args, env }) = command;
    let cwd = data_dir.join("asking-agents");
    if let Err(error) = std::fs::create_dir_all(&cwd) {
        return (Probe::Failed(format!("could not make {}: {error}", cwd.display())), None);
    }
    let start = Start {
        program,
        args,
        env: registry::agent_environment(&info.id, data_dir).into_iter().chain(env).collect(),
        cwd,
        mcp: None,
        computer: None,
        servers: Vec::new(),
        load: None,
        sign_in_first: None,
        memory: None,
        instructions: None,
        deny_read: Vec::new(),
        driver: silt_acp::Driver::Acp,
    }
    .for_driver(driver);
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let handle = silt_acp::start(start.for_agent(&info.id), sender);
    let ready = tokio::time::timeout(PROBE_WAIT, async {
        let mut probe = Probe::NothingOffered;
        while let Some(event) = receiver.recv().await {
            match event {
                silt_acp::Event::Ready { modes, settings, accepts, .. } => {
                    return (Probe::Offered, Some(Offered { modes, settings, accepts, source }));
                }
                silt_acp::Event::SignIn(_) => probe = Probe::NeedsSignIn,
                silt_acp::Event::Failed(error) => probe = Probe::Failed(crate::protocol::error_chain(&*error)),
                silt_acp::Event::Exited => break,
                _ => {}
            }
        }
        (probe, None)
    });
    let (probe, offered) = tokio::select! {
        answered = ready => answered.unwrap_or((Probe::TimedOut, None)),
        _ = ending.wait_for(|ending| *ending) => (Probe::Ending, None),
    };
    handle.send(Command::Stop);
    // Its processes are ended before it says it exited: `npx`'s `npm exec`
    // outlives the daemon otherwise, still writing to `HOME`.
    let exited = async {
        while let Some(event) = receiver.recv().await {
            if matches!(event, silt_acp::Event::Exited) {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(PROBES_ENDING, exited).await;
    (probe, offered)
}

/// Each agent's modes and settings as kept, by its registry id; none where
/// the file is missing or unreadable, which only means none were seen.
/// The plan the call `tool_call` puts to the person, as Claude's
/// ExitPlanMode does in its input.
fn plan_put<'run>(run: &'run AcpRun, tool_call: &str) -> Option<&'run str> {
    run.tool_said.get(tool_call).and_then(|(_, input)| input.as_ref()?.get("plan")?.as_str())
}

/// What an agent offered is kept by its id, and an account's other than
/// its `default` by its id and account.
fn seen_key(agent: &str, account: &silt_workspace::AccountName) -> String {
    if account.is_default() { agent.to_owned() } else { format!("{agent}@{account}") }
}

/// What each of an agent's accounts other than its `default` offered when
/// it last ran here.
fn account_offers(
    seen: &HashMap<String, Seen>,
    agent: &str,
) -> std::collections::BTreeMap<String, crate::protocol::AccountOffer> {
    let prefix = format!("{agent}@");
    seen.iter()
        .filter_map(|(key, seen)| {
            let account = key.strip_prefix(&prefix)?;
            Some((
                account.to_owned(),
                crate::protocol::AccountOffer { modes: seen.modes.clone(), settings: seen.settings.clone() },
            ))
        })
        .collect()
}

/// The ways `agent` last offered to sign in, as seen here.
pub(crate) fn seen_sign_in(data_dir: &Path, agent: &str) -> Vec<silt_acp::SignInMethod> {
    read_seen(data_dir).remove(agent).map(|seen| seen.sign_in).unwrap_or_default()
}

fn read_seen(data_dir: &Path) -> HashMap<String, Seen> {
    std::fs::read(data_dir.join(SEEN)).ok().and_then(|json| serde_json::from_slice(&json).ok()).unwrap_or_default()
}

/// What a mode means for the workspace's cap on what an agent does without
/// asking (ADR 0065): Copilot's say how it works, except Autopilot (ADR 0124),
/// as does any agent's default (ADR 0118).
pub(crate) fn mode_meaning(agent: &str, mode: &str, planning: bool, default: bool) -> silt_workspace::ModeMeaning {
    use silt_workspace::ModeMeaning;
    if planning || mode_key(mode) == "plan" {
        return ModeMeaning::Preset(Preset::Plan);
    }
    match preset_for_mode(mode) {
        Some(preset) => ModeMeaning::Preset(preset),
        None if default || silt_workspace::agent_key(agent).as_str() == "copilot" => ModeMeaning::NotPermissions,
        None => ModeMeaning::Unknown,
    }
}

/// A mode's id as Silt knows it: Copilot's are links to the protocol's
/// page on modes, ending in `#agent`, `#plan` and `#autopilot`.
pub(crate) fn mode_key(mode: &str) -> &str {
    mode.rsplit_once('#').map_or(mode, |(_, key)| key)
}

/// The preset that lets an agent do what its mode `mode` does, by the ids
/// Claude's, Codex's, Antigravity's and Copilot's adapters use.
fn preset_for_mode(mode: &str) -> Option<Preset> {
    match mode_key(mode) {
        "default" | "read-only" | silt_local::CHAT => Some(Preset::AskForEverything),
        "acceptEdits" | "accept-edits" => Some(Preset::AskBeforeCommands),
        "auto" => Some(Preset::Auto),
        "bypassPermissions" | "dontAsk" | "full-access" | "autopilot" => Some(Preset::FullAccess),
        _ => None,
    }
}

/// The preset to go on with once the agent is in `mode`: Plan in its plan mode and
/// the mode's own where Silt knows it. In its default the one already chosen stays,
/// unless that was Plan, which the agent has left. In a mode of its own Silt can't
/// read, everything it asks goes to the person (ADR 0118).
fn preset_following(mode: &str, planning: bool, default: bool, chosen: Preset) -> Preset {
    if planning {
        return Preset::Plan;
    }
    match preset_for_mode(mode) {
        Some(preset) => preset,
        None if !default => Preset::AskForEverything,
        None if chosen == Preset::Plan => Preset::AskBeforeCommands,
        None => chosen,
    }
}

/// The modes, by key, that do what `preset` says, best first; Plan's is
/// found by name instead.
fn preset_modes(preset: Preset) -> &'static [&'static str] {
    match preset {
        Preset::Plan => &[],
        Preset::AskForEverything => &["default", "read-only", "agent"],
        Preset::AskBeforeCommands => &["acceptEdits", "accept-edits", "agent"],
        // An agent without an auto mode asks as for Ask before commands.
        Preset::Auto => &["auto", "acceptEdits", "accept-edits", "agent"],
        Preset::FullAccess => &["bypassPermissions", "full-access", "dontAsk"],
    }
}

/// The agent's default mode, of the ids it offers: the one Ask before
/// commands moves it to, else the first it lists (ADR 0118).
fn default_mode<'m>(available: &[&'m str]) -> Option<&'m str> {
    preset_modes(Preset::AskBeforeCommands)
        .iter()
        .find_map(|key| available.iter().find(|id| mode_key(id) == *key).copied())
        .or_else(|| available.first().copied())
}

/// Whether `mode` is the default of an agent offering `modes`; with its
/// modes unknown, it's taken as the default, which keeps the preset chosen.
fn is_default_mode(mode: &str, modes: Option<&[&str]>) -> bool {
    modes.is_none_or(|available| default_mode(available) == Some(mode))
}

/// Whether `mode` is one of the agent's own, which say how it works and are
/// chosen from the permissions menu (ADR 0118): not one a preset moves the
/// agent into, not its plan mode and not its default. Autopilot is one.
fn own_mode(mode: &str, available: &[&str], plan: Option<&str>) -> bool {
    let key = mode_key(mode);
    let a_presets = key == silt_local::CHAT || Preset::ALL.into_iter().any(|preset| preset_modes(preset).contains(&key));
    !a_presets && plan != Some(mode) && mode_key(mode) != "plan" && default_mode(available) != Some(mode)
}

fn mode_ids(modes: &silt_acp::Modes) -> Vec<&str> {
    modes.available.iter().map(|mode| mode.id.as_str()).collect()
}

/// The agent's mode that does what `preset` says, among those it offers.
/// Copilot's `agent` asks as its permissions setting says, which follows
/// the preset; Full access never moves it into `autopilot`, which also
/// runs on without the person.
pub(crate) fn mode_for_preset(preset: Preset, modes: &silt_acp::Modes) -> Option<String> {
    if preset == Preset::Plan {
        return silt_acp::plan_mode(modes).map(|mode| mode.id.clone());
    }
    let wanted = preset_modes(preset);
    wanted.iter().find_map(|id| modes.available.iter().find(|mode| mode_key(&mode.id) == *id)).map(|mode| mode.id.clone())
}

/// The value of an agent's own on/off permissions setting, such as
/// Copilot's Allow All, that does what `preset` says: on for Full access,
/// off otherwise, so the agent asks and the preset answers. None for a
/// setting of another kind, which the composer offers as it is.
fn permission_value(preset: Preset, setting: &silt_acp::Setting) -> Option<String> {
    if setting.category.as_deref() != Some("permissions") {
        return None;
    }
    let pick =
        |id: &str| setting.choices.iter().find(|choice| choice.id.eq_ignore_ascii_case(id)).map(|choice| choice.id.clone());
    let (on, off) = [("on", "off"), ("true", "false"), ("enabled", "disabled")]
        .into_iter()
        .find_map(|(on, off)| Some((pick(on)?, pick(off)?)))?;
    Some(if preset == Preset::FullAccess { on } else { off })
}

/// The settings a thread's agent starts with: those the start names, then
/// the thread's own, so the agent's own configuration, such as the model
/// Claude Code's settings file names, doesn't replace the one it ran with.
fn with_kept(mut chosen: Vec<(String, String)>, kept: &std::collections::BTreeMap<String, String>) -> Vec<(String, String)> {
    for (id, value) in kept {
        if !chosen.iter().any(|(named, _)| named == id) {
            chosen.push((id.clone(), value.clone()));
        }
    }
    chosen
}

/// What of the agent's settings the thread keeps: not its mode or
/// permissions, which the preset decides, nor the model of a run on a
/// local model, which goes in its environment instead.
fn kept_settings(settings: &[silt_acp::Setting], on_local_model: bool) -> std::collections::BTreeMap<String, String> {
    settings
        .iter()
        .filter(|setting| !matches!(setting.category.as_deref(), Some("mode" | "permissions")))
        .filter(|setting| !(on_local_model && setting.id == "model"))
        .map(|setting| (setting.id.clone(), setting.current.clone()))
        .collect()
}

/// Puts the agent's own permissions settings where the preset says.
fn follow_preset_in_settings(run: &mut AcpRun, preset: Preset) {
    let changes: Vec<(String, String)> = run
        .settings
        .iter_mut()
        .filter_map(|setting| {
            let value = permission_value(preset, setting).filter(|value| *value != setting.current)?;
            setting.current = value.clone();
            Some((setting.id.clone(), value))
        })
        .collect();
    for (id, value) in changes {
        send(run, Command::SetSetting { id, value });
    }
}

/// Makes the next turn a Plan first one: in the agent's plan mode when it
/// has one, and by the prompt otherwise.
fn plan_first(run: &mut AcpRun) {
    run.planning = true;
    let Some(plan) = run.plan_mode().map(str::to_owned) else {
        return;
    };
    let current = run.modes.as_ref().map(|modes| modes.current.clone()).unwrap_or_default();
    if current != plan {
        run.back_to.get_or_insert(current);
        send(run, Command::SetMode(plan));
    }
}

pub(crate) fn send(run: &mut AcpRun, command: Command) {
    match &run.handle {
        Some(handle) => {
            handle.send(command);
        }
        None => run.queued.push(command),
    }
}

/// Finds the agent's command, downloading it if needed, then runs it and
/// forwards what it does to the daemon's event loop.
impl Core {
    /// The folders (ADR 0102) and ports (ADR 0234) granted to the run holding
    /// `token` that the rules in force in `workspace` still allow.
    pub(crate) fn grants_for(
        &self,
        thread: ThreadId,
        token: &str,
        workspace: &str,
    ) -> (std::collections::BTreeMap<String, bool>, crate::folders::Ports) {
        let (thread, run) = (thread.to_string(), crate::folders::run_of_token(token));
        let folders = crate::folders::granted(&self.data_dir, &thread, Some(&run), now_ms());
        let ports = crate::folders::granted_ports(&self.data_dir, &thread, Some(&run), now_ms());
        let policy = silt_workspace::WorkspaceId::new(workspace)
            .ok()
            .and_then(|id| self.workspaces().get(&id).cloned())
            .map(|workspace| self.effective_policy(&workspace));
        (
            crate::folders::still_allowed(folders, policy.as_ref(), &self.data_dir),
            crate::folders::ports_still_allowed(ports, policy.as_ref()),
        )
    }
}

/// Where an ACP run's sandbox keeps its plan and files.
fn run_scratch(data_dir: &Path, thread: ThreadId, run: u64) -> PathBuf {
    data_dir.join("runs").join(format!("acp-{}-{run}", thread.short()))
}

impl Core {
    /// The devices a sandbox reaching `reach` gets relayed in `thread`:
    /// those it was relayed already, so their sessions carry on.
    pub(crate) async fn relayed_for(
        &mut self,
        thread: ThreadId,
        reach: &silt_workspace::Reach,
    ) -> Result<Vec<crate::sandbox::Relayed>, CoreError> {
        if reach.devices != silt_workspace::Devices::Relayed {
            return Ok(Vec::new());
        }
        #[cfg(unix)]
        {
            self.relay_devices(thread, &reach.device_nodes).await
        }
        #[cfg(not(unix))]
        {
            let _ = thread;
            Err(CoreError::Invalid("Silt relays devices on Linux and macOS".into()))
        }
    }
}

/// What a run of an agent starts with each time it's started.
struct RunStart<'a> {
    agent: &'a str,
    token: &'a str,
    workspace: &'a silt_workspace::Workspace,
    local_model: Option<&'a silt_llm::Installed>,
    /// The computer tools' format, when its rules give it them, and the
    /// most it may reach (ADR 0161).
    computer: Option<(silt_workspace::ComputerProfile, silt_workspace::Desktop)>,
    /// A Deep Research run's own thread (ADR 0164).
    isolated: bool,
    /// The variables putting it in its account's home (ADR 0230).
    account_env: &'a [(String, String)],
}

/// What holds an ACP agent's run in: Silt's sandbox, if it runs in one, and
/// whether it is a Deep Research run's own thread (ADR 0164), which gets
/// none of the person's memory either way.
pub(crate) struct Confined {
    pub(crate) sandbox: Option<AcpSandbox>,
    pub(crate) isolated: bool,
}

/// Silt's sandbox for an ACP agent's run (ADR 0093).
pub(crate) struct AcpSandbox {
    pub(crate) copilot: Option<sign_in::CopilotAuth>,
    pub(crate) reach: silt_workspace::Reach,
    pub(crate) token: String,
    pub(crate) scratch: PathBuf,
    pub(crate) workspace: String,
    pub(crate) thread: String,
    /// The devices Silt relays to its sandbox.
    pub(crate) relayed: Vec<crate::sandbox::Relayed>,
    /// A Deep Research run's own thread: no memory, no workspace credentials (ADR 0164).
    pub(crate) isolated: bool,
}

/// Where the agent `id` keeps what it remembers of the project at `cwd`,
/// when not where it would by itself (ADR 0137), after bringing in what
/// earlier threads remembered in folders of their own.
fn memory_folder(id: &str, env: &[(String, String)], cwd: &Path, data_dir: &Path) -> Option<PathBuf> {
    let agent = native_agent(id)?;
    let lookup = |name: &str| env.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.clone());
    let home = silt_os::home_dir()?;
    let everywhere = silt_agents::memory::everywhere_dir(data_dir);
    let sharing = silt_agents::memory::sharing(data_dir);
    if sharing {
        let brought = silt_agents::memory::brought_file(data_dir);
        let moved = agent.move_person_memory(&home, &lookup, cwd, &everywhere);
        if let Err(error) = moved.and(agent.bring_in_everywhere(&home, &lookup, &everywhere, &brought)) {
            tracing::warn!(%error, "couldn't bring what the agent learnt about the person to the memory everywhere");
        }
    }
    let shared = sharing.then(|| silt_agents::shared_memory(&home, &lookup, cwd)).flatten();
    if let Err(error) = agent.gather_memory(&home, &lookup, cwd, shared.as_deref()) {
        tracing::warn!(%error, "couldn't bring earlier memories into the project's");
    }
    agent.memory(&home, &lookup, cwd)
}

/// The Silt agent an ACP agent from the registry is, by its key.
fn native_agent(id: &str) -> Option<&'static dyn silt_agents::Agent> {
    let key = silt_workspace::agent_key(id);
    silt_agents::AGENTS.iter().copied().find(|agent| silt_workspace::agent_key(agent.id()) == key)
}

/// The memory everywhere's index, for an agent whose own memory has no
/// place for it (ADR 0137).
fn everywhere_instructions(id: &str, data_dir: &Path) -> Option<String> {
    let reads = silt_agents::memory::sharing(data_dir) && native_agent(id).is_some_and(|agent| agent.reads_everywhere());
    reads.then(|| silt_agents::memory::everywhere_prompt(&silt_agents::memory::everywhere_dir(data_dir))).flatten()
}

/// How a thread starts an agent, and so how it's asked what it offers.
enum Launch {
    /// Codex and Claude Code, where chosen: their own CLI, with Silt
    /// speaking its protocol instead of their ACP adapter (ADR 0236).
    Direct(silt_acp::Driver, registry::AgentCommand),
    /// The registry's command, over ACP.
    Acp,
}

impl Launch {
    fn of(info: &AgentInfo, data_dir: &Path) -> Self {
        registry::direct(&info.id, data_dir).map_or(Self::Acp, |(driver, command)| Self::Direct(driver, command))
    }

    /// How the agent runs, as text that changes when it's started another
    /// way or what it runs is updated, which what it offers may change with:
    /// the driver, and its CLI's file or its adapter's package.
    fn source(&self, info: &AgentInfo, programs: &silt_os::Programs) -> String {
        match self {
            Self::Direct(driver, command) => format!("{driver:?} {}", registry::program_source(&command.program, programs)),
            Self::Acp => format!("Acp {}", registry::acp_source(info, programs)),
        }
    }

    /// The driver and the command to start it with, downloading the
    /// adapter's build first where it needs one.
    async fn command(
        self,
        info: &AgentInfo,
        data_dir: &Path,
    ) -> Result<(silt_acp::Driver, registry::AgentCommand), registry::RegistryError> {
        match self {
            Self::Direct(driver, command) => Ok((driver, command)),
            Self::Acp => Ok((silt_acp::Driver::Acp, registry::command(info, data_dir).await?)),
        }
    }
}

/// The programs on this machine's `PATH`.
fn programs_here() -> silt_os::Programs {
    silt_os::Programs::on(&silt_os::linux_path(&silt_os::program_path()))
}

pub(crate) fn spawn_agent(
    events: mpsc::UnboundedSender<Event>,
    thread: ThreadId,
    run: u64,
    info: AgentInfo,
    data_dir: PathBuf,
    mut start: Start,
    confined: Confined,
) {
    let Confined { sandbox, isolated } = confined;
    tokio::spawn(async move {
        let launch = Launch::of(&info, &data_dir);
        let source = launch.source(&info, &programs_here());
        let (driver, registry::AgentCommand { program, args, env }) = match launch.command(&info, &data_dir).await {
            Ok(command) => command,
            Err(error) => {
                lifecycle::not_started(&info.id, thread, &crate::protocol::error_chain(&error));
                let _ = events.send(Event::Acp { thread, run, event: AcpEvent::Started(Err(error.to_string())) });
                return;
            }
        };
        start.program = program;
        start.args = args;
        let workspace_env = std::mem::take(&mut start.env);
        // The registry's and the workspace's variables are meant for the agent;
        // the rest come from the daemon's own environment.
        let given: Vec<(String, String)> = env.into_iter().chain(workspace_env).collect();
        let mut log = lifecycle::RunLog::new(&info.id, thread, run_secrets(&given, start.mcp.as_ref()), data_dir.clone());
        let inherited = registry::agent_environment(&info.id, &data_dir);
        start.env = inherited.iter().chain(&given).cloned().collect();
        // What the person's agents remember stays out of a run's isolated thread.
        if !isolated {
            start.memory = memory_folder(&info.id, &start.env, &start.cwd, &data_dir);
            start.instructions = everywhere_instructions(&info.id, &data_dir);
        }
        // Its arguments carry the memory and instructions, so they're made once those are known.
        start = start.for_driver(driver);
        // What answers the sandbox's relays, such as its gateway, for as
        // long as the agent runs.
        let mut outside = Vec::new();
        if let Some(mut sandbox) = sandbox {
            if sign_in::copilot_gateway(&info.id, &sandbox.reach) && !isolated {
                let lookup = |name: &str| start.env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.clone());
                let reuse = matches!(sandbox.copilot, Some(sign_in::CopilotAuth::Saved));
                if reuse {
                    let account = sign_in::copilot_account(&lookup);
                    let key = tokio::task::spawn_blocking(move || sign_in::read_copilot(account)).await;
                    match key {
                        Ok(key) => sandbox.copilot = key.map(sign_in::CopilotAuth::Session),
                        Err(error) => {
                            tracing::warn!(%error, "Copilot's keyring lookup stopped");
                            sandbox.copilot = None;
                        }
                    }
                }
                if sandbox.copilot.is_none() && (reuse || lookup("COPILOT_GITHUB_TOKEN").is_none_or(|v| v.is_empty())) {
                    let event = AcpEvent::CopilotSignIn { saved: sign_in::copilot_account(&lookup).is_some(), failed: reuse };
                    let _ = events.send(Event::Acp { thread, run, event });
                    return;
                }
            }
            start.env = inherited;
            match sandboxed(&mut start, given, &info, thread, &data_dir, &sandbox) {
                Ok(started) => outside = started,
                Err(error) => {
                    let message = format!("couldn't start {} in Silt's sandbox: {error}", info.name);
                    lifecycle::not_started(&info.id, thread, &message);
                    let _ = events.send(Event::Acp { thread, run, event: AcpEvent::Started(Err(message)) });
                    return;
                }
            }
        }
        let _ended = Aborting(outside);
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let handle = silt_acp::start(start.for_agent(&info.id), sender);
        let _ = events.send(Event::Acp { thread, run, event: AcpEvent::Started(Ok((handle, source))) });
        while let Some(event) = receiver.recv().await {
            log.saw(&event, Instant::now());
            // Only the log reads them: each would cost the agent's side a turn.
            if matches!(event, silt_acp::Event::Milestone(_)) {
                continue;
            }
            let exited = matches!(event, silt_acp::Event::Exited);
            if events.send(Event::Acp { thread, run, event: AcpEvent::Agent(event) }).is_err() || exited {
                break;
            }
        }
    });
}

/// What a run's agent is given that the log must not show: its secret
/// variables, and its token.
fn run_secrets(given: &[(String, String)], mcp: Option<&silt_acp::McpStart>) -> Vec<String> {
    let token = mcp.and_then(|mcp| mcp.args.windows(2).find(|pair| pair[0] == "--token").map(|pair| pair[1].clone()));
    given
        .iter()
        .filter(|(name, value)| silt_redact::is_secret_variable(name, value))
        .map(|(_, value)| value.clone())
        .chain(token)
        .collect()
}

/// How often a browser hears an agent's whole status while it streams
/// words, which it otherwise adds up from the words themselves.
const STATUS_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// How the agent stood before `event`, when it's a word streamed that only
/// adds to what's being said: not a thought after words or words after a
/// thought, which records what came before.
fn streamed_only(run: &AcpRun, event: &AcpEvent) -> Option<(AgentState, Option<String>)> {
    let adds = match event {
        AcpEvent::Agent(silt_acp::Event::Update(Update::AgentText(_))) => run.thought.is_empty(),
        AcpEvent::Agent(silt_acp::Event::Update(Update::Thought(_))) => run.text.is_empty(),
        _ => false,
    };
    adds.then(|| (run.shown(), run.error.clone()))
}

/// Where an agent is to run, for the files' side to make ready.
#[derive(Debug, Clone)]
pub(crate) enum Place {
    /// The thread's checkout, made from a clone if this machine has none.
    Thread(ThreadId),
    /// A new thread of `clone`, in the clone itself with `here`.
    Clone { clone: PathBuf, here: bool, base: Option<String> },
    /// A new chat, in a folder of its own.
    Chat { prompt: String, workspace: String },
}

/// Where the files' side made an agent's place ready.
#[derive(Debug, Clone)]
pub(crate) struct AgentPlaced {
    pub(crate) thread: ThreadId,
    pub(crate) checkout_id: CheckoutId,
    pub(crate) checkout: PathBuf,
}

/// An agent's start as the agent's side checked it, to go on from once the
/// files' side has made its place ready (ADR 0169).
pub(crate) struct StartPlan {
    info: silt_acp::registry::AgentInfo,
    options: StartOptions,
    workspace: silt_workspace::Workspace,
    attachments: Given,
    continues: Option<ThreadId>,
    copy_to: Option<PathBuf>,
    reach: Option<silt_workspace::Reach>,
    pub(crate) place: Place,
    account: silt_workspace::AccountName,
}

#[cfg(test)]
mod tests {
    use silt_store::{AgentRunRecord, Store, ThreadRecord};
    use silt_types::{ActorId, FamilyId};

    use super::*;

    #[test]
    fn an_agents_source_changes_with_its_driver_and_its_clis_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cli = dir.path().join(format!("claude{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&cli, "v1").expect("the CLI");
        silt_os::make_executable(&cli).expect("executable");
        let modified = |seconds| {
            let file = std::fs::File::options().write(true).open(&cli).expect("the CLI");
            file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds)).expect("modified");
        };
        let programs = programs_here();
        let adapter = |version: &str| AgentInfo {
            id: registry::CLAUDE_AGENT.into(),
            name: "Claude".into(),
            description: String::new(),
            distribution: registry::Distribution::Binary {
                archive: format!("https://example.test/claude-agent-acp-{version}.zip"),
                cmd: "claude-agent-acp".into(),
                args: Vec::new(),
                sha256: None,
            },
            clis: Vec::new(),
            unverified: false,
        };
        let info = adapter("0.109.0");
        let command = registry::AgentCommand { program: cli.to_string_lossy().into_owned(), args: Vec::new(), env: Vec::new() };
        let direct = || Launch::Direct(silt_acp::Driver::ClaudeStreamJson, command.clone()).source(&info, &programs);

        modified(1_000_000);
        let first = direct();
        assert_eq!(first, direct());
        assert_ne!(first, Launch::Acp.source(&info, &programs), "the adapter isn't the CLI driven directly");
        assert_ne!(Launch::Acp.source(&info, &programs), Launch::Acp.source(&adapter("0.110.0"), &programs));
        modified(2_000_000);
        let touched = direct();
        assert_ne!(first, touched, "an update replaces the CLI");
        std::fs::write(&cli, "v2, larger").expect("the CLI");
        modified(2_000_000);
        assert_ne!(touched, direct(), "an update of another size");
    }

    #[test]
    fn an_agent_is_asked_again_once_it_runs_another_way_than_it_was_seen() {
        let now = 10 * ASK_AGAIN_MS;
        let kept: Seen = serde_json::from_str(r#"{"modes": null, "settings": []}"#).expect("read without a source");
        let seen = |source: &str, seen_ms| Seen { seen_ms, source: source.to_owned(), ..Seen::default() };
        let asked = |at, source: &str| Some((at, source.to_owned()));

        assert!(ask_now(Some(&Seen { seen_ms: now, ..kept }), "Acp npx", None, now), "kept before sources were");
        assert!(!ask_now(Some(&seen("new", now - 1000)), "new", None, now), "seen lately as it runs now");
        assert!(ask_now(Some(&seen("old", now - 1000)), "new", None, now), "seen lately, but run another way");
        assert!(ask_now(Some(&seen("old", now - 1000)), "new", asked(now - 1000, "old").as_ref(), now));
        assert!(!ask_now(Some(&seen("old", now - 1000)), "new", asked(now - 1000, "new").as_ref(), now), "asked so already");
        assert!(ask_now(Some(&seen("same", now - ASK_AGAIN_MS - 1)), "same", None, now), "seen too long ago");
        assert!(!ask_now(Some(&seen("same", 0)), "same", asked(now - 1000, "same").as_ref(), now), "asked lately");
        assert!(ask_now(None, "new", None, now), "never seen");
        assert!(!ask_now(None, "new", asked(now - 1000, "other").as_ref(), now), "never answered, asked lately");
    }

    #[test]
    fn usage_is_priced_as_the_model_an_unversioned_choice_stands_for() {
        let choice = |id: &str, name: &str, description: &str| silt_acp::Choice {
            id: id.into(),
            name: name.into(),
            description: Some(description.into()).filter(|d: &String| !d.is_empty()),
        };
        let named = |id: &str, choice: silt_acp::Choice| model_named_by(id, Some(&choice));
        assert_eq!(named("opus", choice("opus", "Opus 5.5", "For complex work and everyday tasks")), "Opus 5.5");
        assert_eq!(named("default", choice("default", "Default (recommended)", "Opus 5.5")), "Opus 5.5");
        assert_eq!(
            named("claude-opus-5.5", choice("claude-opus-5.5", "Claude Opus 5.5", "Powerful · High cost")),
            "claude-opus-5.5"
        );
        assert_eq!(named("gemini-4-neon", choice("gemini-4-neon", "Gemini 4 Neon", "")), "gemini-4-neon");
        assert_eq!(named("auto", choice("auto", "Auto", "Let Copilot pick the best model")), "auto");
        assert_eq!(model_named_by("sonnet", None), "sonnet");
    }

    #[test]
    fn local_is_told_its_computers_format_or_to_choose_its_models() {
        use silt_workspace::{ComputerProfile, Desktop};
        let env = |chosen, most| {
            let env = local_computer_env(chosen, most, Path::new("/d/daemon.sock"));
            env.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>()
        };
        assert_eq!(env(None, Desktop::Virtual), ["SILT_COMPUTER=auto", "SILT_COMPUTER_SOCKET=/d/daemon.sock"]);
        assert_eq!(
            env(Some(ComputerProfile::Claude), Desktop::Host),
            ["SILT_COMPUTER=claude", "SILT_COMPUTER_SOCKET=/d/daemon.sock", "SILT_COMPUTER_HOST=1"]
        );
    }

    #[test]
    fn a_runs_log_is_cleaned_of_its_secret_variables_and_its_token() {
        let given = [
            ("OPENAI_API_KEY".to_owned(), "sk-not-a-real-key-123".to_owned()),
            ("EDITOR".to_owned(), "vim-but-longer".to_owned()),
            ("GITHUB_TOKEN_PATH".to_owned(), "/run/secrets/github".to_owned()),
        ];
        let mcp = silt_acp::McpStart {
            command: PathBuf::from("/bin/silt"),
            args: ["mcp", "--thread", "t1", "--token", "run-token-0123456789"].map(str::to_owned).to_vec(),
            env: Vec::new(),
        };
        assert_eq!(run_secrets(&given, Some(&mcp)), ["sk-not-a-real-key-123", "run-token-0123456789"]);
        assert_eq!(run_secrets(&given, None), ["sk-not-a-real-key-123"]);
    }

    #[test]
    fn claude_in_a_managed_checkout_keeps_its_clones_memory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("clone")).unwrap();
        // As git names it, which managed checkouts are found under: not
        // macOS' `/var` for `/private/var`, nor a Windows short name.
        let clone = silt_os::canonicalize(&dir.path().join("clone")).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["commit", "-q", "--allow-empty", "-m", "init"]] {
            let ran = std::process::Command::new("git")
                .arg("-C")
                .arg(&clone)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .status()
                .unwrap();
            assert!(ran.success());
        }
        let repo = silt_git::Repo::discover(&clone).unwrap();
        let base = repo.head_commit().unwrap().unwrap();
        let checkout = repo.create_managed_checkout("t1", base, None).unwrap().path;
        let config = dir.path().join("claude");
        let env = vec![("CLAUDE_CONFIG_DIR".to_owned(), config.to_string_lossy().into_owned())];
        let shared = config.join("projects").join(silt_agents::claude::project_slug(&clone)).join("memory");
        assert_eq!(memory_folder(registry::CLAUDE_AGENT, &env, &checkout, dir.path()), Some(shared));
        assert_eq!(memory_folder(registry::CLAUDE_AGENT, &env, &clone, dir.path()), None, "Claude Code finds that one itself");
        assert_eq!(memory_folder("codex-acp", &env, &checkout, dir.path()), None);
    }

    #[test]
    fn a_start_takes_the_threads_settings_it_doesnt_name() {
        let setting = |id: &str, category: &str, current: &str| silt_acp::Setting {
            id: id.into(),
            name: id.into(),
            category: Some(category.into()),
            current: current.into(),
            choices: Vec::new(),
        };
        let running =
            [setting("model", "model", "opus"), setting("effort", "thought_level", "high"), setting("mode", "mode", "plan")];
        let kept = kept_settings(&running, false);
        assert_eq!(kept, [("effort".to_owned(), "high".to_owned()), ("model".to_owned(), "opus".to_owned())].into());
        assert!(!kept_settings(&running, true).contains_key("model"), "a local model goes in the environment");
        let named = vec![("effort".to_owned(), "low".to_owned())];
        assert_eq!(
            with_kept(named, &kept),
            [("effort".to_owned(), "low".to_owned()), ("model".to_owned(), "opus".to_owned())],
            "what the start names wins"
        );
    }

    /// An idle run of a plain agent, in `checkout`, as the daemon keeps one.
    fn idle_run(checkout: &Path) -> AcpRun {
        AcpRun {
            run: 1,
            info: AgentInfo {
                id: "plain".into(),
                name: "Plain agent".into(),
                description: String::new(),
                distribution: silt_acp::registry::Distribution::default(),
                clis: Vec::new(),
                unverified: false,
            },
            last_said: String::new(),
            sandbox: None,
            copilot: None,
            computer: false,
            folders: std::collections::BTreeMap::new(),
            ports: crate::folders::Ports::default(),
            token: String::new(),
            workspace: silt_workspace::WorkspaceId::new("test").expect("a workspace id"),
            auto: crate::judges::AutoState::default(),
            resume_note: None,
            checkout_id: CheckoutId(1),
            checkout: checkout.to_path_buf(),
            handle: None,
            queued: Vec::new(),
            local_model: None,
            account: silt_workspace::AccountName::default_account(),
            session: None,
            load: None,
            primer: None,
            state: AgentState::Idle,
            text: String::new(),
            thought: String::new(),
            thought_ms: 0,
            asking: Vec::new(),
            questions: Vec::new(),
            waits: lifecycle::Waits::default(),
            context: None,
            ready_once: false,
            error: None,
            tool_output: HashMap::new(),
            tool_images: HashMap::new(),
            steering: None,
            steers: false,
            steered: Vec::new(),
            waiting_steers: Vec::new(),
            resent_steers: Vec::new(),
            steer_files: HashMap::new(),
            tool_kinds: HashMap::new(),
            tool_said: HashMap::new(),
            within: None,
            modes: None,
            settings: Vec::new(),
            commands: Vec::new(),
            suggestion: None,
            chosen_settings: Vec::new(),
            planning: false,
            presents_plans: false,
            back_to: None,
            first: None,
            accepts: Accepts::default(),
            guiding: None,
            reports_work: false,
            own_turn: false,
            settles: false,
            said_at: None,
            said_after: None,
            status_told_at: None,
            calls_running: HashSet::new(),
            edited: std::collections::BTreeSet::new(),
            labels: HashMap::new(),
            woke_by: Vec::new(),
            background: HashMap::new(),
            subagents: HashMap::new(),
            background_listed: 0,
            background_checked: Instant::now(),
            transcript_read: Instant::now(),
            stopped_tasks: HashSet::new(),
            ignored_tasks: HashSet::new(),
            source: String::new(),
            transcript: None,
            read_ended: HashSet::new(),
            hush: None,
            stopped: false,
            sign_in: None,
            last_prompt: None,
            resend: None,
        }
    }

    #[tokio::test]
    async fn a_subagents_own_subagents_are_counted_too() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = mpsc::unbounded_channel();
        let mut core = Core::load(store, ActorId(1), data.path(), events).await.expect("loads");
        let thread = ThreadId(7);
        core.acp.insert(
            thread,
            AcpRun {
                subagents: HashMap::from([("call-a".to_owned(), Subagent { agent: Some("agent-a".to_owned()), parent: None })]),
                ..idle_run(data.path())
            },
        );
        let nested = |call: &str, agent: &str| Update::ToolUpdate {
            id: call.to_owned(),
            status: Some("running".to_owned()),
            output: None,
            title: None,
            input: None,
            task: Some(Box::new(silt_acp::TaskNews {
                id: Some(agent.to_owned()),
                kind: Some("subagent".to_owned()),
                status: "running".to_owned(),
            })),
            images: Vec::new(),
        };
        let ended = |id: &str, call: &str| silt_agents::Task {
            id: id.to_owned(),
            call: Some(call.to_owned()),
            kind: None,
            status: silt_agents::TaskStatus::Completed,
            side: None,
            summary: None,
        };

        core.acp_within(thread, "call-a".to_owned(), nested("call-b", "agent-b")).await.expect("within");
        let run = &core.acp[&thread];
        assert_eq!(run.subagents.len(), 2, "a subagent under a subagent counts as well");
        assert_eq!(run.subagents["call-b"].parent.as_deref(), Some("call-a"));

        core.subagent_ended(thread, "call-b", &ended("agent-b", "call-b")).await.expect("ended");
        let run = &core.acp[&thread];
        assert_eq!(run.subagents.len(), 1, "the parent subagent is still running");
        assert!(run.woke_by.is_empty(), "a nested subagent ending does not wake the main agent");

        core.acp_within(thread, "call-a".to_owned(), nested("call-b", "agent-b")).await.expect("within");
        core.subagent_ended(thread, "call-a", &ended("agent-a", "call-a")).await.expect("ended");
        let run = &core.acp[&thread];
        assert!(run.subagents.is_empty(), "nothing a subagent started stays counted once it ends");
        assert_eq!(run.woke_by.len(), 1, "the top-level subagent ending is what woke the main agent");
    }

    /// A steer the agent ran as a turn of its own once its turn ended, as
    /// Claude Code does with one it couldn't take in, is the person's turn:
    /// its start isn't the agent waking by itself.
    #[tokio::test]
    async fn a_turn_a_steer_started_is_not_a_wake() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = mpsc::unbounded_channel();
        let mut core = Core::load(store, ActorId(1), data.path(), events).await.expect("loads");
        let thread = ThreadId(7);
        let said = "End the story with the word BANANA.".to_owned();
        let run = AcpRun {
            reports_work: true,
            waiting_steers: vec![said.clone()],
            woke_by: vec!["a background command ended".to_owned()],
            ..idle_run(data.path())
        };
        core.acp.insert(thread, run);
        let steered = silt_acp::Event::Steered { text: said, outcome: silt_acp::Steered::StartedNewTurn };
        core.acp_event(thread, 1, AcpEvent::Agent(steered)).await;
        core.acp_event(thread, 1, AcpEvent::Agent(silt_acp::Event::Working)).await;
        let run = &core.acp[&thread];
        assert_eq!(run.state, AgentState::Working);
        assert!(run.waiting_steers.is_empty());
        assert_eq!(run.woke_by.len(), 1, "no wake took its cause");
    }

    #[test]
    fn a_local_model_for_claude_goes_in_its_environment_not_its_settings() {
        let mut settings = vec![("model".to_owned(), "local:tiny".to_owned()), ("effort".to_owned(), "high".to_owned())];
        assert_eq!(take_local_model("claude-acp", &mut settings).map(String::from).as_deref(), Some("tiny"));
        assert_eq!(settings, [("effort".to_owned(), "high".to_owned())]);
        let mut other = vec![("model".to_owned(), "local:tiny".to_owned())];
        assert_eq!(take_local_model("codex-acp", &mut other), None, "only Claude Code's model is taken");
        let mut anthropic = vec![("model".to_owned(), "opus".to_owned())];
        assert_eq!(take_local_model("claude-acp", &mut anthropic), None);
    }

    #[test]
    fn claudes_model_setting_offers_the_models_here() {
        let item = |id: &str| crate::protocol::AgentChoiceItem { id: id.to_owned(), name: id.to_owned(), description: None };
        let mut settings = vec![crate::protocol::AgentSetting {
            id: "model".to_owned(),
            name: "Model".to_owned(),
            category: Some("model".to_owned()),
            current: "default".to_owned(),
            choices: vec![item("default"), item("local:gone")],
        }];
        let tiny = silt_llm::Installed {
            id: silt_llm::ModelId::new("tiny").expect("an id"),
            name: "Tiny".to_owned(),
            source: silt_llm::Source::File { path: "/m/tiny.gguf".into() },
            files: Vec::new(),
            size: 1,
            context: 4096,
            chosen_context: None,
            kv_cache: silt_llm::KvCache::default(),
            sampling: silt_llm::Sampling::default(),
            draft: None,
            fit: None,
            placement: None,
            flags: Vec::new(),
            meta: silt_llm::Meta::default(),
        };
        offer_local_models(&mut settings, &[tiny]);
        let ids: Vec<&str> = settings[0].choices.iter().map(|choice| choice.id.as_str()).collect();
        assert_eq!(ids, ["default", "local:tiny"]);
        assert_eq!(settings[0].choices[1].name, "Tiny (local)");
    }

    #[test]
    fn the_preset_follows_the_mode_the_agent_is_in() {
        assert_eq!(preset_following("plan", true, false, Preset::AskForEverything), Preset::Plan);
        assert_eq!(preset_following("acceptEdits", false, false, Preset::Plan), Preset::AskBeforeCommands);
        assert_eq!(preset_following("default", false, true, Preset::Plan), Preset::AskForEverything);
        assert_eq!(preset_following("bypassPermissions", false, false, Preset::AskForEverything), Preset::FullAccess);
        assert_eq!(preset_following("auto", false, false, Preset::FullAccess), Preset::Auto);
        assert_eq!(
            preset_following("code", false, true, Preset::AskBeforeCommands),
            Preset::AskBeforeCommands,
            "the agent's default keeps the choice"
        );
        assert_eq!(
            preset_following("code", false, true, Preset::Plan),
            Preset::AskBeforeCommands,
            "but leaves Plan, which the agent left"
        );
        assert_eq!(
            preset_following("review", false, false, Preset::FullAccess),
            Preset::AskForEverything,
            "a mode of its own that Silt can't read puts everything to the person"
        );
    }

    #[test]
    fn an_agent_s_own_modes_are_not_permissions_its_plan_or_its_default() {
        let own = |available: &[&str]| -> Vec<String> {
            available.iter().filter(|mode| own_mode(mode, available, None)).map(|mode| mode_key(mode).to_owned()).collect()
        };
        let copilot =
            ["agent", "plan", "autopilot"].map(|key| format!("https://agentclientprotocol.com/protocol/session-modes#{key}"));
        let copilot: Vec<&str> = copilot.iter().map(String::as_str).collect();
        assert_eq!(default_mode(&copilot), Some(copilot[0]));
        assert_eq!(own(&copilot), ["autopilot"]);
        assert_eq!(default_mode(&["build", "plan", "review"]), Some("build"), "the first it lists");
        assert_eq!(own(&["build", "plan", "review", "docs"]), ["review", "docs"]);
        assert_eq!(default_mode(&["default", "accept-edits", "plan"]), Some("accept-edits"));
        assert!(own(&["default", "acceptEdits", "plan", "auto", "bypassPermissions"]).is_empty(), "Claude's are permissions");
        assert!(own(&["default", "accept-edits", "plan"]).is_empty(), "Antigravity's too");
        assert!(own(&["chat", "default", "acceptEdits", "bypassPermissions"]).is_empty(), "Silt's own agent's too");
        assert!(is_default_mode("anything", None), "with the modes unknown, the choice stays");
    }

    #[test]
    fn a_default_mode_says_how_the_agent_works_for_a_cap() {
        use silt_workspace::ModeMeaning;
        assert_eq!(mode_meaning("opencode", "build", false, true), ModeMeaning::NotPermissions);
        assert_eq!(mode_meaning("opencode", "review", false, false), ModeMeaning::Unknown);
        assert_eq!(mode_meaning("opencode", "plan", false, false), ModeMeaning::Preset(Preset::Plan));
        assert_eq!(mode_meaning("copilot", "x#autopilot", false, false), ModeMeaning::Preset(Preset::FullAccess));
    }

    #[test]
    fn copilot_s_modes_and_allow_all_follow_the_preset() {
        let modes = silt_acp::Modes {
            current: "https://agentclientprotocol.com/protocol/session-modes#autopilot".into(),
            available: ["agent", "plan", "autopilot"]
                .map(|key| silt_acp::Choice {
                    id: format!("https://agentclientprotocol.com/protocol/session-modes#{key}"),
                    name: key.into(),
                    description: None,
                })
                .into(),
        };
        let agent = "https://agentclientprotocol.com/protocol/session-modes#agent";
        assert_eq!(preset_following(&modes.current, false, false, Preset::AskBeforeCommands), Preset::FullAccess);
        assert_eq!(mode_for_preset(Preset::AskBeforeCommands, &modes).as_deref(), Some(agent), "out of autopilot");
        assert_eq!(mode_for_preset(Preset::FullAccess, &modes), None, "never into autopilot");
        assert!(mode_for_preset(Preset::Plan, &modes).is_some_and(|mode| mode.ends_with("#plan")));

        let choice = |id: &str| silt_acp::Choice { id: id.into(), name: id.into(), description: None };
        let allow_all = silt_acp::Setting {
            id: "allow_all".into(),
            name: "Allow All".into(),
            category: Some("permissions".into()),
            current: "on".into(),
            choices: vec![choice("on"), choice("off")],
        };
        assert_eq!(permission_value(Preset::FullAccess, &allow_all).as_deref(), Some("on"));
        assert_eq!(permission_value(Preset::AskBeforeCommands, &allow_all).as_deref(), Some("off"));
        let model = silt_acp::Setting { category: Some("model".into()), ..allow_all };
        assert_eq!(permission_value(Preset::FullAccess, &model), None);
    }

    #[test]
    fn a_question_is_answered_in_its_choices_words() {
        let question = Question {
            id: 1,
            message: "What should it count?".into(),
            fields: vec![silt_acp::QuestionField {
                key: "count".into(),
                title: "Progress".into(),
                description: None,
                options: vec![
                    silt_acp::QuestionChoice { value: "acked".into(), label: "Bytes acknowledged".into(), description: None },
                    silt_acp::QuestionChoice {
                        value: "sent".into(),
                        label: "Bytes sent".into(),
                        description: Some("Smooth".into()),
                    },
                ],
                multi: false,
                required: true,
            }],
        };
        let said = answer_text(&question, &[("count".into(), vec!["acked".into()])]).unwrap();
        let entry = silt_agents::Entry::ToolResult { tool_use_id: "q".into(), text: said, is_error: false };
        let shown = silt_agents::tool::shown(entry).unwrap();
        assert_eq!(shown.outcome.unwrap().answers[0].answer, "Bytes acknowledged");
        assert!(answer_text(&question, &[("count".into(), vec!["nope".into()])]).is_err());
        assert!(answer_text(&question, &[("other".into(), vec!["acked".into()])]).is_err());
        assert_eq!(question_input(&question)["questions"][0]["options"][1]["description"], "Smooth");
        let entry =
            silt_agents::Entry::ToolResult { tool_use_id: "q".into(), text: own_answer(&question, " Packets "), is_error: false };
        assert_eq!(silt_agents::tool::shown(entry).unwrap().outcome.unwrap().answers[0].answer, "Packets");
    }

    /// Claude's adapter follows each question with an optional box for an
    /// answer of one's own: it reads back as part of that question's answer.
    #[test]
    fn a_box_of_ones_own_answers_the_question_before_it() {
        let choice = |label: &str| silt_acp::QuestionChoice { value: label.into(), label: label.into(), description: None };
        let field = |key: &str, description: &str, options: Vec<silt_acp::QuestionChoice>| silt_acp::QuestionField {
            key: key.into(),
            title: key.into(),
            description: Some(description.into()),
            options,
            multi: false,
            required: false,
        };
        let question = Question {
            id: 1,
            message: "Please answer the following questions.".into(),
            fields: vec![
                field("question_0", "What should it count?", vec![choice("Bytes"), choice("Chunks")]),
                field("question_0_custom", "Type your own answer (optional).", vec![]),
                field("question_1", "Where should it show?", vec![choice("Header"), choice("Footer")]),
                field("question_1_custom", "Type your own answer (optional).", vec![]),
            ],
        };
        let asked = question_input(&question);
        let headers: Vec<&str> =
            asked["questions"].as_array().unwrap().iter().map(|each| each["header"].as_str().unwrap()).collect();
        assert_eq!(headers, ["question_0", "question_1"]);

        let said = answer_text(
            &question,
            &[
                ("question_1".into(), vec!["Footer".into()]),
                ("question_0".into(), vec!["Chunks".into()]),
                ("question_0_custom".into(), vec!["every 64 KiB".into()]),
            ],
        )
        .unwrap();
        let entry = silt_agents::Entry::ToolResult { tool_use_id: "q".into(), text: said, is_error: false };
        let answers = silt_agents::tool::shown(entry).unwrap().outcome.unwrap().answers;
        let answers: Vec<(&str, &str)> = answers.iter().map(|each| (each.question.as_str(), each.answer.as_str())).collect();
        assert_eq!(answers, [("What should it count?", "Chunks, every 64 KiB"), ("Where should it show?", "Footer")]);
    }

    #[test]
    fn a_prompts_files_are_kept_under_one_plain_segment_whatever_they_were_called() {
        let hash = "0123456789abcdef0123";
        assert_eq!(attachment_name(hash, "shot.png"), "prompt/0123456789ab/shot.png");
        assert_eq!(attachment_name(hash, "../../etc/passwd"), "prompt/0123456789ab/passwd");
        assert_eq!(attachment_name(hash, r"C:\Users\me\notes.txt"), "prompt/0123456789ab/notes.txt");
        assert_eq!(attachment_name(hash, ".."), "prompt/0123456789ab/file");
        assert_eq!(attachment_name(hash, "a/"), "prompt/0123456789ab/file");
        assert_eq!(attachment_name(hash, "line\nbreak"), "prompt/0123456789ab/line_break");
        assert_eq!(attachment_name(hash, "C:notes.txt"), "prompt/0123456789ab/C_notes.txt");
        assert!(silt_agents::is_side_file_name(&attachment_name(hash, "dir/.")));
    }

    #[test]
    fn files_arrive_whole_and_within_bounds() {
        let data = tempfile::tempdir().expect("temp dir");
        let file = |data: String| PromptAttachment { name: "f".into(), mime: "text/plain".into(), data, upload: None };
        let decoded = decode(vec![file(BASE64.encode("hi"))], data.path()).expect("decodes");
        assert_eq!(decoded.sent[0].data, b"hi");
        assert!(decode(vec![file("not base64!".into())], data.path()).is_err());
        assert!(decode(vec![file(BASE64.encode(vec![0; ATTACHMENT_BYTES + 1]))], data.path()).is_err());
        let large = BASE64.encode(vec![0; ATTACHMENT_BYTES]);
        assert!(decode(vec![file(large.clone()), file(large.clone()), file(large)], data.path()).is_err());
        // An upload has no limit, but must be one this machine received.
        let hash = "ab".repeat(32);
        let upload = |hash: &str| PromptAttachment { upload: Some(hash.to_owned()), ..file(String::new()) };
        assert!(decode(vec![upload(&hash)], data.path()).is_err(), "not uploaded");
        assert!(decode(vec![upload("../../etc/passwd")], data.path()).is_err());
        std::fs::create_dir_all(crate::media::uploads_dir(data.path())).expect("dir");
        std::fs::write(crate::media::uploads_dir(data.path()).join(&hash), vec![0; ATTACHMENTS_BYTES + 1]).expect("write");
        let decoded = decode(vec![upload(&hash)], data.path()).expect("an upload");
        assert_eq!(decoded.uploaded[0].path, crate::media::uploads_dir(data.path()).join(&hash));
    }

    #[tokio::test]
    async fn an_agent_that_ran_before_a_restart_reads_as_stopped() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = Store::open(data.path()).await.expect("opens");
        let (thread, family) = (ThreadId(7), FamilyId(9));
        let record = ThreadRecord {
            id: thread,
            family,
            repo_root: PathBuf::new(),
            repo: String::new(),
            created_ms: 1,
            owner: String::new(),
        };
        store.create_thread(&record).await.expect("thread");
        let run = |state: &str| AgentRunRecord {
            agent: "Fake agent".into(),
            state: state.into(),
            error: None,
            preset: "ask_before_commands".into(),
            mode: None,
            settings: Default::default(),
            sandbox: None,
            computer: false,
            updated_ms: 1,
        };
        store.put_agent_run(thread, &run("working")).await.expect("saves");
        let (events, _inbox) = mpsc::unbounded_channel();
        let core = Core::load(store, ActorId(1), data.path(), events).await.expect("loads");
        assert_eq!(core.agent_state(thread), Some(AgentState::Stopped));
        assert_eq!(core.store.agent_runs().await.expect("reads")[&thread].state, "stopped");
    }

    #[tokio::test]
    async fn files_go_only_with_a_first_prompt() {
        let data = tempfile::tempdir().expect("temp dir");
        std::fs::write(data.path().join("agents.json"), r#"[{"id": "plain", "name": "Plain agent", "command": "plain-agent"}]"#)
            .expect("writes");
        let store = Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = mpsc::unbounded_channel();
        let mut core = Core::load(store, ActorId(1), data.path(), events).await.expect("loads");
        let shot = PromptAttachment {
            name: "shot.png".into(),
            mime: "image/png".into(),
            data: BASE64.encode([0x89, 0x50]),
            upload: None,
        };
        let start = |prompt: Option<&str>| StartOptions {
            prompt: prompt.map(str::to_owned),
            attachments: vec![shot.clone()],
            ..StartOptions::default()
        };
        let refused = |result: Result<String, CoreError>| result.expect_err("refused").to_string();

        let alone = refused(core.acp_start(None, Some(data.path()), "plain", start(None)).await);
        assert!(alone.contains("attached files go with the first prompt"), "{alone}");
        assert!(core.acp.is_empty(), "nothing was started");
    }

    #[tokio::test]
    async fn an_acp_threads_own_agent_session_is_held_so_it_isnt_offered_for_import() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = mpsc::unbounded_channel();
        let mut core = Core::load(store, ActorId(1), data.path(), events).await.expect("loads");
        let record = ThreadRecord {
            id: ThreadId(7),
            family: FamilyId(8),
            repo_root: Default::default(),
            repo: "example.com/repo".into(),
            created_ms: 1,
            owner: String::new(),
        };
        core.threads.insert(record.id, record);
        let native = "effdd681-d635-45bc-bdf5-09241333420e";
        core.hold_native_session(ThreadId(7), "github-copilot-cli", native).await.expect("held");
        core.hold_native_session(ThreadId(7), "plain", "of-an-agent-silt-imports-nothing-from").await.expect("left");
        core.hold_native_session(ThreadId(7), "github-copilot-cli", "../not-an-id").await.expect("left");
        let held: Vec<_> = core
            .store
            .imports()
            .await
            .expect("reads")
            .into_iter()
            .map(|import| (import.agent, import.session_id, import.thread, import.family))
            .collect();
        assert_eq!(held, [(silt_agents::copilot::AGENT.to_owned(), native.to_owned(), ThreadId(7), FamilyId(8))]);
    }

    #[tokio::test]
    async fn a_file_the_agent_reads_from_disk_is_kept_with_its_thread() {
        let data = tempfile::tempdir().expect("temp dir");
        let thread = ThreadId(7);
        let sheet =
            Attachment { name: "../book.xls".into(), mime: "application/vnd.ms-excel".into(), data: vec![0xd0, 0xcf, 0x11] };
        let path = save_attachment(data.path(), thread, &sheet).await.expect("saves");
        assert!(path.starts_with(attachments_dir(data.path(), thread)), "{}", path.display());
        assert_eq!(path.file_name().and_then(|name| name.to_str()), Some("book.xls"));
        assert_eq!(std::fs::read(&path).expect("reads"), sheet.data);
        let note = saved_note(&[(sheet.name.clone(), sheet.mime.clone(), path.clone())]);
        assert!(note.ends_with(&format!("- ../book.xls (application/vnd.ms-excel): {}", path.display())), "{note}");
    }
}
