//! Agents starting and steering sessions in a vendor's own cloud (ADR 0217):
//! each call waits for the person unless the workspace lets it through
//! unattended, is capped and recorded, and runs the person's own CLI
//! through a [`CloudBackend`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use silt_store::AgentMessageKind;
use silt_types::{CloudSessionId, ThreadId};
use silt_workspace::{CloudCaller, CloudPolicy, agent_key};
use tokio::sync::oneshot;

use crate::CoreError;
use crate::cloud::{CloudBackend, CloudStarted};
use crate::core::{Core, now_ms, to_response};
use crate::protocol::{
    BusEvent, CloudAgent, CloudApproval, CloudCallKind, CloudCallState, CloudCallView, CloudInput, CloudLaunch, Request, Response,
};

/// How long a call waits for the person and the start, below MCP clients'
/// own timeouts, as an ask's does.
const CLOUD_WAIT: Duration = Duration::from_secs(50);
/// How often a wait looks for the session's turn to have ended.
const TURN_POLL: Duration = Duration::from_secs(2);
const CALLS_FILE: &str = "cloud_calls.json";
/// The longest task or follow-up an agent may send.
const TEXT_CHARS: usize = 20_000;
/// How long a usage limit holds every call to its cloud.
const HOLD_MS: i64 = 60 * 60 * 1000;
/// A session counts as running for this long at most without a turn seen
/// ending, as one that records nowhere never shows one.
const RUNNING_MS: i64 = 6 * 60 * 60 * 1000;
const HOUR_MS: i64 = 60 * 60 * 1000;

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    calls: Vec<CloudCallView>,
    /// Each cloud a usage limit holds, until when.
    #[serde(default)]
    holds: BTreeMap<String, i64>,
}

/// The cloud calls this machine's agents made, kept in `cloud_calls.json`.
#[derive(Default)]
pub(crate) struct CloudCalls {
    kept: Kept,
    /// The calls waiting on each, to answer once it moves on.
    waiting: HashMap<String, Vec<(u64, oneshot::Sender<Response>)>>,
    next_waiter: u64,
    /// Callers with news to hand over once their turn ends.
    news_waiting: HashSet<ThreadId>,
}

impl CloudCalls {
    /// What `cloud_calls.json` holds; a call a stopped daemon left waiting
    /// or starting ended with it.
    pub(crate) fn load(data_dir: &Path) -> Self {
        let mut kept: Kept =
            std::fs::read(data_dir.join(CALLS_FILE)).ok().and_then(|json| serde_json::from_slice(&json).ok()).unwrap_or_default();
        for call in &mut kept.calls {
            let why = match call.state {
                CloudCallState::Asking => "Silt's daemon stopped before the person answered",
                CloudCallState::Starting => "Silt's daemon stopped while it started",
                _ => continue,
            };
            call.state = if call.state == CloudCallState::Asking { CloudCallState::Refused } else { CloudCallState::Failed };
            call.why = Some(why.into());
            call.ended_ms.get_or_insert(call.asked_ms);
        }
        Self { kept, ..Self::default() }
    }

    fn save(&self, data_dir: &Path) {
        let path = data_dir.join(CALLS_FILE);
        let partial = data_dir.join(format!("{CALLS_FILE}.partial"));
        let written = serde_json::to_vec_pretty(&self.kept)
            .map_err(std::io::Error::other)
            .and_then(|json| std::fs::write(&partial, json))
            .and_then(|()| std::fs::rename(&partial, &path));
        if let Err(error) = written {
            tracing::warn!(%error, "keeping the cloud calls failed");
        }
    }

    fn get(&self, id: &str) -> Option<&CloudCallView> {
        self.kept.calls.iter().rev().find(|call| call.id == id)
    }

    fn changed(&mut self, id: &str, change: impl FnOnce(&mut CloudCallView)) -> Option<CloudCallView> {
        let call = self.kept.calls.iter_mut().rev().find(|call| call.id == id)?;
        change(call);
        Some(call.clone())
    }

    /// Until when a usage limit holds `cloud`, if it does now.
    fn held(&self, cloud: &str, now: i64) -> Option<i64> {
        self.kept.holds.get(cloud).copied().filter(|until| *until > now)
    }

    /// Calls the workspace's agents had go through in the last hour.
    fn last_hour(&self, workspace: &str, now: i64) -> usize {
        self.kept
            .calls
            .iter()
            .filter(|call| call.workspace == workspace && call.approval.is_some() && call.asked_ms > now - HOUR_MS)
            .count()
    }
}

/// The cloud `named` names: its agent's key, an id that maps to it, or its
/// name. Claude's when unnamed.
fn backend_named(named: Option<&str>) -> Result<Box<dyn CloudBackend>, CoreError> {
    let named = named.map(str::trim).filter(|named| !named.is_empty()).unwrap_or("claude");
    let lower = named.to_ascii_lowercase();
    crate::cloud::backend(named)
        .or_else(|| crate::cloud::backends().into_iter().find(|backend| backend.name().to_ascii_lowercase().starts_with(&lower)))
        .or_else(|| (lower == "claude code").then(|| crate::cloud::backend("claude")).flatten())
        .ok_or_else(|| {
            let offered: Vec<String> =
                crate::cloud::backends().iter().map(|backend| format!("{} ({})", backend.agent(), backend.name())).collect();
            CoreError::Invalid(format!("no cloud {named}; agents may start sessions in {}", offered.join(", ")))
        })
}

/// A title from the text's first line, for a call given none.
fn title_of(given: Option<&str>, text: &str) -> String {
    let given = given.map(str::trim).filter(|title| !title.is_empty());
    let line = given.unwrap_or_else(|| text.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim());
    let mut title: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        title.push('…');
    }
    title
}

fn checked_text(text: &str, what: &str) -> Result<(), CoreError> {
    if text.trim().is_empty() {
        return Err(CoreError::Invalid(format!("say the whole {what}")));
    }
    if text.chars().count() > TEXT_CHARS {
        return Err(CoreError::Invalid(format!("the {what} is longer than {TEXT_CHARS} characters")));
    }
    Ok(())
}

/// The first prompt a session starts with: the task, and who sent it.
fn first_prompt(call: &CloudCallView) -> String {
    let approved = match call.approval {
        Some(CloudApproval::Unattended) => "their workspace lets agents start sessions without asking them",
        _ => "they approved starting this session",
    };
    let short = call.caller.get(call.caller.len().saturating_sub(12)..).unwrap_or(&call.caller);
    format!(
        "{}\n\n(Sent through Silt by {}, an agent in the person's Silt thread {short}; {approved}.)",
        call.text.trim(),
        call.caller_agent
    )
}

/// What the caller is told of a call that moved on after its wait.
fn news_of(call: &CloudCallView) -> String {
    let named = format!("Your cloud call {} ({})", call.id, call.title);
    match call.state {
        CloudCallState::Running | CloudCallState::Ended => match call.kind {
            CloudCallKind::Start => format!(
                "{named} started a session in {}: {}. Read its turns with silt_cloud_wait to=\"{}\", and follow it up with \
                 silt_cloud_send to=\"{}\".",
                call.cloud_name,
                call.url.as_deref().unwrap_or("no link"),
                call.id,
                call.id
            ),
            CloudCallKind::Send => {
                format!("{named} was sent to the session. Read its next turn with silt_cloud_wait to=\"{}\".", call.id)
            }
        },
        CloudCallState::Refused => {
            let said = call.words.as_deref().map(|words| format!(" They said: {words}")).unwrap_or_default();
            format!("{named} was refused: {}.{said}", call.why.as_deref().unwrap_or("the person said no"))
        }
        CloudCallState::Failed => {
            let held = if call.usage_limit { " Silt holds calls to that cloud for an hour; don't retry." } else { "" };
            format!("{named} failed: {}.{held}", call.why.as_deref().unwrap_or("no reason given"))
        }
        CloudCallState::Asking | CloudCallState::Starting => format!("{named} is still waiting."),
    }
}

/// Whether a call has moved past the person and the start.
fn settled(state: CloudCallState) -> bool {
    !matches!(state, CloudCallState::Asking | CloudCallState::Starting)
}

/// The rules for one caller, with what they need to know of it.
struct Calling {
    workspace: String,
    rules: CloudPolicy,
    agent_id: String,
    agent_name: String,
    asked: bool,
}

impl Core {
    /// Answers one of an agent's cloud requests, for its own thread.
    pub(crate) async fn cloud_request(&mut self, caller: ThreadId, request: Request, reply: oneshot::Sender<Response>) {
        match request {
            Request::Cloud { call, .. } => self.cloud_start_call(caller, call, reply),
            Request::CloudFollow { to, text, .. } => self.cloud_follow(caller, &to, &text, reply),
            Request::CloudWait { to, .. } => self.cloud_wait(caller, &to, reply),
            _ => {
                let _ = reply.send(Response::error("only an agent makes cloud calls, for its own thread"));
            }
        }
    }

    /// Whether an agent runs `thread` on this machine: the owner's own,
    /// through its run or a session recording here.
    fn runs_here(&self, thread: ThreadId) -> bool {
        self.acp.contains_key(&thread) || self.sessions.iter().any(|session| session.record.thread == thread && session.live)
    }

    fn calling(&self, caller: ThreadId) -> Result<Calling, CoreError> {
        if !self.runs_here(caller) {
            return Err(CoreError::Invalid(
                "only an agent running on this machine starts cloud sessions, on its person's own sign-in".into(),
            ));
        }
        let workspace = self.start_workspace(Some(&caller.to_string()), None, None)?;
        let rules = self.effective_policy(&workspace).cloud;
        let (agent_id, agent_name) = self.agent_in(caller);
        Ok(Calling {
            workspace: workspace.id.to_string(),
            rules,
            agent_id,
            agent_name,
            asked: self.asks.asked_in(caller).is_some(),
        })
    }

    /// Checks a call against the rules and the holds, recording a refused
    /// one, which fails at once with the reason.
    fn cloud_check(&mut self, call: &CloudCallView, calling: &Calling, backend: &dyn CloudBackend) -> Result<(), CoreError> {
        let now = now_ms();
        let refused = if let Some(until) = self.cloud_calls.held(backend.agent(), now) {
            Some(format!(
                "{} reported a usage limit, so Silt holds calls to it for {} more minutes; don't retry",
                backend.name(),
                (until - now + 59_999) / 60_000
            ))
        } else {
            let (agent, cloud) = (agent_key(&calling.agent_id), agent_key(backend.agent()));
            let caller: ThreadId = call.caller.parse().map_err(|_| CoreError::Invalid("no such thread".into()))?;
            calling
                .rules
                .check(&CloudCaller {
                    agent: &agent,
                    cloud: &cloud,
                    cloud_vendor: backend.vendor(),
                    asked: calling.asked,
                    running: self.cloud_running_of(caller),
                    last_hour: self.cloud_calls.last_hour(&calling.workspace, now),
                    starts: call.kind == CloudCallKind::Start,
                })
                .err()
                .map(|refusal| refusal.to_string())
        };
        let Some(why) = refused else {
            return Ok(());
        };
        let mut call = call.clone();
        call.state = CloudCallState::Refused;
        call.why = Some(why.clone());
        call.ended_ms = Some(now);
        self.cloud_calls.kept.calls.push(call);
        self.cloud_calls.save(&self.data_dir);
        self.announce(BusEvent::CloudCalls);
        Err(CoreError::Invalid(why))
    }

    /// `caller`'s agent asks to start a session.
    fn cloud_start_call(&mut self, caller: ThreadId, input: CloudInput, reply: oneshot::Sender<Response>) {
        let made = (|| {
            checked_text(&input.task, "task")?;
            let backend = backend_named(input.agent.as_deref())?;
            let calling = self.calling(caller)?;
            if self.is_chat(caller) {
                return Err(CoreError::Invalid(
                    "a cloud session takes a whole task in a repository; this thread has none".into(),
                ));
            }
            let checkout = self
                .checkout_of(caller)
                .or_else(|| self.clone_of(caller).ok())
                .ok_or_else(|| CoreError::Invalid("your thread has no clone on this machine".into()))?;
            let branch = silt_git::Repo::discover(&checkout).ok().and_then(|repo| repo.head_branch().ok().flatten());
            let call = CloudCallView {
                id: uuid::Uuid::new_v4().simple().to_string()[..8].to_owned(),
                kind: CloudCallKind::Start,
                of: None,
                caller: caller.to_string(),
                caller_agent: calling.agent_name.clone(),
                caller_agent_id: calling.agent_id.clone(),
                cloud: backend.agent().to_owned(),
                cloud_name: backend.name().to_owned(),
                vendor: backend.vendor(),
                plan: backend.plan().to_owned(),
                repo: self.threads[&caller].repo.clone(),
                branch,
                workspace: calling.workspace.clone(),
                title: title_of(input.title.as_deref(), &input.task),
                text: input.task.trim().to_owned(),
                state: CloudCallState::Asking,
                approval: None,
                words: None,
                why: None,
                usage_limit: false,
                session: None,
                url: None,
                thread: None,
                report: None,
                warnings: Vec::new(),
                asked_ms: now_ms(),
                answered_ms: None,
                ended_ms: None,
            };
            self.cloud_check(&call, &calling, backend.as_ref())?;
            Ok((call, calling.rules.unattended()))
        })();
        match made {
            Ok((call, unattended)) => self.cloud_made(call, unattended, input.wait, reply),
            Err(error) => {
                let _ = reply.send(to_response::<()>(Err(error)));
            }
        }
    }

    /// `caller`'s agent asks to send one of its sessions a follow-up.
    fn cloud_follow(&mut self, caller: ThreadId, to: &str, text: &str, reply: oneshot::Sender<Response>) {
        let made = (|| {
            checked_text(text, "follow-up")?;
            let start = self.cloud_start_of(caller, to)?;
            let session =
                start.session.clone().ok_or_else(|| CoreError::Invalid(format!("cloud call {} started no session", start.id)))?;
            let backend = backend_named(Some(&start.cloud))?;
            let calling = self.calling(caller)?;
            let call = CloudCallView {
                id: uuid::Uuid::new_v4().simple().to_string()[..8].to_owned(),
                kind: CloudCallKind::Send,
                of: Some(start.id.clone()),
                caller: caller.to_string(),
                caller_agent: calling.agent_name.clone(),
                caller_agent_id: calling.agent_id.clone(),
                title: title_of(None, text),
                text: text.trim().to_owned(),
                state: CloudCallState::Asking,
                approval: None,
                words: None,
                why: None,
                usage_limit: false,
                session: Some(session),
                report: None,
                warnings: Vec::new(),
                asked_ms: now_ms(),
                answered_ms: None,
                ended_ms: None,
                workspace: calling.workspace.clone(),
                ..start
            };
            self.cloud_check(&call, &calling, backend.as_ref())?;
            Ok((call, calling.rules.unattended()))
        })();
        match made {
            Ok((call, unattended)) => self.cloud_made(call, unattended, true, reply),
            Err(error) => {
                let _ = reply.send(to_response::<()>(Err(error)));
            }
        }
    }

    /// The start `to` names among `caller`'s: by its call's id, or by the
    /// session's.
    fn cloud_start_of(&self, caller: ThreadId, to: &str) -> Result<CloudCallView, CoreError> {
        let (to, caller) = (to.trim(), caller.to_string());
        let start = self.cloud_calls.kept.calls.iter().rev().find(|call| {
            call.caller == caller && call.kind == CloudCallKind::Start && (call.id == to || call.session.as_deref() == Some(to))
        });
        match start {
            Some(start) => Ok(start.clone()),
            None => Err(CoreError::Invalid(format!("no cloud session {to} started by this thread"))),
        }
    }

    /// A call the rules let through: it waits for the person, or goes at
    /// once when the workspace allows it unattended.
    fn cloud_made(&mut self, call: CloudCallView, unattended: bool, wait: bool, reply: oneshot::Sender<Response>) {
        let id = call.id.clone();
        self.cloud_calls.kept.calls.push(call);
        if wait {
            self.cloud_wait_settled(&id, reply);
        } else {
            let view = self.cloud_calls.get(&id).cloned();
            let _ = reply.send(Response::ok(view));
        }
        if unattended {
            self.cloud_calls.changed(&id, |call| {
                call.approval = Some(CloudApproval::Unattended);
                call.answered_ms = Some(now_ms());
                call.state = CloudCallState::Starting;
            });
            self.cloud_go(&id);
        }
        self.cloud_calls.save(&self.data_dir);
        self.announce(BusEvent::CloudCalls);
    }

    /// Answers `reply` with the call once it moves past the person and the
    /// start, or once the wait runs out.
    fn cloud_wait_settled(&mut self, id: &str, reply: oneshot::Sender<Response>) {
        self.cloud_calls.next_waiter += 1;
        let waiter = self.cloud_calls.next_waiter;
        self.cloud_calls.waiting.entry(id.to_owned()).or_default().push((waiter, reply));
        let agents = crate::sides::Reach::new(self.events.clone());
        let id = id.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(CLOUD_WAIT).await;
            agents.send("cloud: waited", move |core| {
                Box::pin(async move {
                    let view = core.cloud_view(&id);
                    if let Some(waiters) = core.cloud_calls.waiting.get_mut(&id)
                        && let Some(at) = waiters.iter().position(|(number, _)| *number == waiter)
                    {
                        let (_, reply) = waiters.remove(at);
                        let _ = reply.send(Response::ok(view));
                    }
                })
            });
        });
    }

    /// Answers the calls waiting on `id`; with none, the caller hears of it
    /// as a message.
    async fn cloud_settled(&mut self, id: &str) {
        let Some(view) = self.cloud_view(id) else {
            return;
        };
        let waiters = self.cloud_calls.waiting.remove(id).unwrap_or_default();
        let mut taken = false;
        for (_, reply) in waiters {
            taken |= reply.send(Response::ok(&view)).is_ok();
        }
        self.cloud_calls.save(&self.data_dir);
        self.announce(BusEvent::CloudCalls);
        if !taken && let Err(error) = self.cloud_hand_over(&view).await {
            tracing::warn!(call = %view.id, "handing a cloud call's news over failed: {error}");
        }
    }

    /// The person's answer to a call waiting for them.
    pub(crate) async fn cloud_answer(&mut self, id: &str, allow: bool, words: Option<&str>) -> Result<CloudCallView, CoreError> {
        let call = self.cloud_calls.get(id.trim()).cloned().ok_or_else(|| CoreError::Invalid(format!("no cloud call {id}")))?;
        if call.state != CloudCallState::Asking {
            return Err(CoreError::Invalid("that cloud call isn't waiting for an answer".into()));
        }
        let words = words.map(str::trim).filter(|words| !words.is_empty()).map(str::to_owned);
        let now = now_ms();
        self.cloud_calls.changed(&call.id, |call| {
            call.words = words;
            call.answered_ms = Some(now);
            if allow {
                call.approval = Some(CloudApproval::Person);
                call.state = CloudCallState::Starting;
            } else {
                call.state = CloudCallState::Refused;
                call.why = Some("the person refused it".into());
                call.ended_ms = Some(now);
            }
        });
        if allow {
            self.cloud_go(&call.id);
            self.cloud_calls.save(&self.data_dir);
            self.announce(BusEvent::CloudCalls);
        } else {
            self.cloud_settled(&call.id).await;
        }
        self.cloud_calls.get(&call.id).cloned().ok_or_else(|| CoreError::Invalid("the call went".into()))
    }

    /// Runs an approved call through its backend, off the side's turn.
    fn cloud_go(&mut self, id: &str) {
        let Some(call) = self.cloud_calls.get(id).cloned() else {
            return;
        };
        let Ok(backend) = backend_named(Some(&call.cloud)) else {
            return;
        };
        let place = call
            .caller
            .parse::<ThreadId>()
            .ok()
            .and_then(|caller| self.checkout_of(caller).or_else(|| self.clone_of(caller).ok()));
        let agents = crate::sides::Reach::new(self.events.clone());
        let id = id.to_owned();
        tokio::spawn(async move {
            let done = tokio::task::spawn_blocking(move || match call.kind {
                CloudCallKind::Start => {
                    let place = place.ok_or_else(|| "the thread's clone is gone from this machine".to_owned())?;
                    backend.start(&place, &first_prompt(&call)).map(Some)
                }
                CloudCallKind::Send => backend.send(call.session.as_deref().unwrap_or_default(), &call.text).map(|()| None),
            })
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
            agents.send("cloud: called", move |core| Box::pin(core.cloud_done(id, done)));
        });
    }

    async fn cloud_done(&mut self, id: String, done: Result<Option<CloudStarted>, String>) {
        let Some(call) = self.cloud_calls.get(&id).cloned() else {
            return;
        };
        let now = now_ms();
        match done {
            Ok(started) => {
                if let Some(started) = &started {
                    let agent = backend_named(Some(&call.cloud)).map_or(CloudAgent::Claude, |backend| backend.launch_agent());
                    self.cloud_launched(CloudLaunch {
                        agent,
                        id: started.id.clone(),
                        url: Some(started.url.clone()),
                        resume: None,
                        project: None,
                        repo: call.repo.clone(),
                        task: call.title.clone(),
                        started_ms: now,
                        warnings: started.warnings.clone(),
                        thread: None,
                        running: false,
                    });
                }
                self.cloud_calls.changed(&id, |call| {
                    call.state = CloudCallState::Running;
                    if let Some(started) = started {
                        call.session = Some(started.id);
                        call.url = Some(started.url);
                        call.warnings = started.warnings;
                    }
                });
            }
            Err(error) => {
                let limited = backend_named(Some(&call.cloud)).is_ok_and(|backend| backend.usage_limited(&error));
                if limited {
                    self.cloud_calls.kept.holds.insert(call.cloud.clone(), now + HOLD_MS);
                }
                self.cloud_calls.changed(&id, |call| {
                    call.state = CloudCallState::Failed;
                    call.why = Some(error);
                    call.usage_limit = limited;
                    call.ended_ms = Some(now);
                });
            }
        }
        self.cloud_settled(&id).await;
    }

    /// Waits on one of `caller`'s calls: for the person and the start, or
    /// for the session's next turn to end.
    fn cloud_wait(&mut self, caller: ThreadId, to: &str, reply: oneshot::Sender<Response>) {
        let caller_id = caller.to_string();
        let to = to.trim();
        let found = self
            .cloud_calls
            .kept
            .calls
            .iter()
            .rev()
            .find(|call| call.caller == caller_id && (call.id == to || call.session.as_deref() == Some(to)))
            .map(|call| call.id.clone());
        let Some(id) = found else {
            let _ = reply.send(Response::error(format!("no cloud call {to} of this thread")));
            return;
        };
        // A session's own id names its latest call, whose turn is the one to wait for.
        let id = if to == id {
            id
        } else {
            self.cloud_calls
                .kept
                .calls
                .iter()
                .rev()
                .find(|call| call.caller == caller_id && call.session.as_deref() == Some(to))
                .map_or(id, |call| call.id.clone())
        };
        let Some(view) = self.cloud_view(&id) else {
            return;
        };
        if !settled(view.state) {
            return self.cloud_wait_settled(&id, reply);
        }
        if view.state != CloudCallState::Running {
            let _ = reply.send(Response::ok(view));
            return;
        }
        let agents = crate::sides::Reach::new(self.events.clone());
        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + CLOUD_WAIT;
            let mut last = view;
            while tokio::time::Instant::now() < deadline {
                tokio::time::sleep(TURN_POLL).await;
                let id = id.clone();
                match agents.call("cloud: turn ended?", move |core| Box::pin(async move { core.cloud_view(&id) })).await {
                    Ok(Some(view)) => {
                        let moved = view.state != CloudCallState::Running;
                        last = view;
                        if moved {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            let _ = reply.send(Response::ok(last));
        });
    }

    /// The call as it stands: with the thread recording its session, and,
    /// once a turn ended after it, that turn's last message.
    pub(crate) fn cloud_view(&self, id: &str) -> Option<CloudCallView> {
        let mut call = self.cloud_calls.get(id)?.clone();
        let session = call.session.as_deref().and_then(|session| session.parse::<CloudSessionId>().ok());
        if let Some(session) = session {
            let thread = self
                .threads
                .values()
                .find(|record| self.cloud_session_of(record).as_ref() == Some(&session))
                .map(|record| record.id);
            call.thread = thread.map(|thread| thread.to_string());
            if call.state == CloudCallState::Running
                && let (Some(thread), Some(since)) = (thread, call.answered_ms)
                && let Some(report) = self.turn_ended_since(thread, since)
            {
                call.state = CloudCallState::Ended;
                call.report = Some(report);
            }
        }
        Some(call)
    }

    /// Every cloud call, for the web UI.
    pub(crate) fn cloud_calls_view(&self) -> Vec<CloudCallView> {
        self.cloud_calls.kept.calls.iter().filter_map(|call| self.cloud_view(&call.id)).collect()
    }

    /// The sessions `caller` started that may still be running: started
    /// lately, with no turn seen ending since.
    fn cloud_running_of(&self, caller: ThreadId) -> usize {
        let (caller, now) = (caller.to_string(), now_ms());
        let calls = &self.cloud_calls.kept.calls;
        calls
            .iter()
            .filter(|call| call.caller == caller && call.kind == CloudCallKind::Start && call.asked_ms > now - RUNNING_MS)
            .filter(|call| match call.state {
                CloudCallState::Asking | CloudCallState::Starting => true,
                CloudCallState::Running => {
                    // Its latest call decides: a follow-up's turn ending ends it too.
                    let latest = calls.iter().rev().find(|later| later.of.as_deref() == Some(&call.id)).unwrap_or(call);
                    self.cloud_view(&latest.id).is_some_and(|view| view.state != CloudCallState::Ended)
                }
                _ => false,
            })
            .count()
    }

    /// Tells the caller of a call that moved on after its wait, waking it
    /// if Silt runs it and it waits.
    async fn cloud_hand_over(&mut self, call: &CloudCallView) -> Result<(), CoreError> {
        let caller = self.find_thread(&call.caller)?;
        self.store.add_agent_message(caller, caller, AgentMessageKind::Report, &news_of(call), now_ms()).await?;
        self.cloud_calls.news_waiting.insert(caller);
        self.cloud_hand_over_news(caller).await
    }

    /// Wakes a caller Silt runs that waits, with the news it was handed.
    pub(crate) async fn cloud_hand_over_news(&mut self, caller: ThreadId) -> Result<(), CoreError> {
        if !self.cloud_calls.news_waiting.contains(&caller) {
            return Ok(());
        }
        let idle = self.acp.get(&caller).is_some_and(|run| !run.working())
            && self.agent_state(caller) == Some(silt_proto::AgentState::Idle);
        if !idle {
            // A terminal's agent takes it after its next tool call, or with its next prompt.
            if !self.acp.contains_key(&caller) {
                self.cloud_calls.news_waiting.remove(&caller);
            }
            return Ok(());
        }
        self.cloud_calls.news_waiting.remove(&caller);
        self.send_prompt(caller, "Silt", "Your cloud calls moved on.", crate::acp::Given::default()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(state: CloudCallState) -> CloudCallView {
        CloudCallView {
            id: "ab12cd34".into(),
            kind: CloudCallKind::Start,
            of: None,
            caller: "0193000000007000800000000000000a".into(),
            caller_agent: "Claude Code".into(),
            caller_agent_id: "claude-code".into(),
            cloud: "claude".into(),
            cloud_name: "Claude Code on the web".into(),
            vendor: silt_workspace::Vendor::Anthropic,
            plan: "your Claude plan".into(),
            repo: "github.com/acme/api".into(),
            branch: Some("main".into()),
            workspace: "default".into(),
            title: "Port the retry loop".into(),
            text: "Port the retry loop to tokio".into(),
            state,
            approval: Some(CloudApproval::Person),
            words: None,
            why: None,
            usage_limit: false,
            session: Some("session_01abc".into()),
            url: Some("https://claude.ai/code/session_01abc".into()),
            thread: None,
            report: None,
            warnings: Vec::new(),
            asked_ms: 5,
            answered_ms: Some(6),
            ended_ms: None,
        }
    }

    #[test]
    fn the_session_hears_the_whole_task_and_who_sent_it() {
        let prompt = first_prompt(&call(CloudCallState::Starting));
        assert!(prompt.starts_with("Port the retry loop to tokio\n\n"), "{prompt}");
        assert!(prompt.contains("Sent through Silt by Claude Code"));
        assert!(prompt.contains("thread 00000000000a"));
        assert!(prompt.contains("they approved starting this session"));
        let unattended = CloudCallView { approval: Some(CloudApproval::Unattended), ..call(CloudCallState::Starting) };
        assert!(first_prompt(&unattended).contains("without asking them"));
    }

    #[test]
    fn news_says_how_to_go_on() {
        let started = news_of(&call(CloudCallState::Running));
        assert!(started.contains("https://claude.ai/code/session_01abc"), "{started}");
        assert!(started.contains("silt_cloud_wait to=\"ab12cd34\""));
        let refused = news_of(&CloudCallView {
            why: Some("the person refused it".into()),
            words: Some("not today".into()),
            ..call(CloudCallState::Refused)
        });
        assert!(refused.ends_with("was refused: the person refused it. They said: not today"), "{refused}");
        let limited = news_of(&CloudCallView {
            why: Some("Usage limit reached".into()),
            usage_limit: true,
            ..call(CloudCallState::Failed)
        });
        assert!(limited.contains("don't retry"), "{limited}");
    }

    #[test]
    fn a_stopped_daemon_ends_what_waited_or_started() {
        let dir = tempfile::tempdir().unwrap();
        let calls = CloudCalls {
            kept: Kept {
                calls: vec![call(CloudCallState::Asking), CloudCallView { id: "x".into(), ..call(CloudCallState::Starting) }],
                holds: BTreeMap::from([("claude".to_owned(), 99)]),
            },
            ..CloudCalls::default()
        };
        calls.save(dir.path());
        let loaded = CloudCalls::load(dir.path());
        assert_eq!(loaded.kept.calls[0].state, CloudCallState::Refused);
        assert_eq!(loaded.kept.calls[1].state, CloudCallState::Failed);
        assert_eq!(loaded.held("claude", 50), Some(99));
        assert_eq!(loaded.held("claude", 100), None);
    }

    #[test]
    fn the_hour_counts_calls_that_went_through_in_the_workspace() {
        let now = 10 * HOUR_MS;
        let calls = CloudCalls {
            kept: Kept {
                calls: vec![
                    CloudCallView { asked_ms: now - 10, ..call(CloudCallState::Running) },
                    CloudCallView { asked_ms: now - 2 * HOUR_MS, ..call(CloudCallState::Running) },
                    CloudCallView { asked_ms: now - 10, approval: None, ..call(CloudCallState::Refused) },
                    CloudCallView { asked_ms: now - 10, workspace: "other".into(), ..call(CloudCallState::Running) },
                ],
                holds: BTreeMap::new(),
            },
            ..CloudCalls::default()
        };
        assert_eq!(calls.last_hour("default", now), 1);
    }

    #[test]
    fn clouds_by_key_id_or_name() {
        for named in [None, Some("claude"), Some("claude-code"), Some("Claude Code"), Some("claude code on the web")] {
            assert_eq!(backend_named(named).map(|backend| backend.agent()).ok(), Some("claude"), "{named:?}");
        }
        let missing = backend_named(Some("jules")).err().map(|error| error.to_string()).unwrap_or_default();
        assert!(missing.contains("claude (Claude Code on the web)"), "{missing}");
    }

    #[test]
    fn usage_limits_are_told_apart() {
        assert!(crate::cloud::usage_limit_in("Claude usage limit reached; resets at 5pm"));
        assert!(crate::cloud::usage_limit_in("HTTP 429 Too Many Requests"));
        assert!(!crate::cloud::usage_limit_in("Session expired. Please run /login to sign in again."));
    }
}
