//! Cloud sessions started and steered from the web UI, through the
//! person's own agent CLI: Claude Code's (ADR 0040), Antigravity's Remote
//! Agents (ADR 0216) and Codex Cloud threads (ADR 0218).

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use silt_agents::antigravity_remote::{self, Project, ProjectName, RemoteError};
use silt_agents::codex_cloud::{self, CloudThreadId, EnvironmentId};
use silt_agents::{cloud, codex};
use silt_log::ConvOp;
use silt_types::CloudSessionId;
use tokio::sync::{mpsc, oneshot};

use crate::core::{Core, CoreError, Event, now_ms};
use crate::protocol::{BusEvent, CloudAgent, CloudLaunch, Request, Response, SessionStarted};
use crate::sessions::Placed;

type Pending<T> = Pin<Box<dyn Future<Output = Result<T, CoreError>> + Send + 'static>>;

/// The Codex Cloud threads whose turn a `codex` of this daemon's streams.
#[derive(Debug, Clone, Default)]
pub(crate) struct CloudTurns(Arc<Mutex<HashSet<String>>>);

impl CloudTurns {
    /// Takes `thread`'s turn: false when one already streams.
    fn take(&self, thread: &str) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(thread.to_owned())
    }

    fn end(&self, thread: &str) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(thread);
    }

    fn streaming(&self, thread: &str) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).contains(thread)
    }
}

/// The agents whose own cloud a new thread can start in from here.
pub(crate) fn cloud_agents() -> Vec<String> {
    let mut agents = vec!["claude".to_owned()];
    if codex_cloud::installed() {
        agents.push(codex::AGENT.to_owned());
    }
    agents
}

fn invalid(error: impl std::fmt::Display) -> CoreError {
    CoreError::Invalid(error.to_string())
}

impl Core {
    /// Where the transcripts Silt writes of Codex Cloud threads are kept.
    fn codex_cloud_dir(&self) -> PathBuf {
        self.data_dir.join("cloud").join("codex")
    }

    /// The clone at `clone`, if it's a project's on this machine, and that
    /// project.
    fn cloud_clone(&self, clone: &Path) -> Result<(PathBuf, String), CoreError> {
        let clone = silt_os::canonicalize(clone).map_err(|_| invalid(format!("no clone at {}", clone.display())))?;
        let repo = self
            .clones
            .iter()
            .find(|(_, path)| silt_os::canonicalize(path).is_ok_and(|path| path == clone))
            .map(|(repo, _)| repo.clone())
            .ok_or_else(|| invalid(format!("{} isn't a project's clone on this machine", clone.display())))?;
        Ok((clone, repo))
    }

    /// Starts a cloud session for a clone this machine knows, in `agent`'s
    /// cloud: Claude Code's unless it's `codex`.
    pub(crate) fn cloud_start(
        &self,
        clone: &Path,
        task: &str,
        agent: Option<&str>,
        environment: Option<&str>,
    ) -> Result<Pending<CloudLaunch>, CoreError> {
        match agent.unwrap_or("claude") {
            "claude" | "claude-code" => {
                if environment.is_some() {
                    return Err(invalid("an environment is chosen only for Codex Cloud"));
                }
                Ok(Box::pin(self.claude_cloud_start(clone, task)?))
            }
            codex::AGENT => Ok(Box::pin(self.codex_cloud_start(clone, task, environment)?)),
            other => Err(invalid(format!("{other} has no cloud Silt can start"))),
        }
    }

    /// Starts a Claude Code cloud session. The launch is kept once claude
    /// names the session, until its thread arrives.
    fn claude_cloud_start(
        &self,
        clone: &Path,
        task: &str,
    ) -> Result<impl Future<Output = Result<CloudLaunch, CoreError>> + Send + 'static, CoreError> {
        let (clone, repo) = self.cloud_clone(clone)?;
        let (task, events) = (task.to_owned(), self.events.clone());
        Ok(async move {
            let started = {
                let task = task.clone();
                tokio::task::spawn_blocking(move || cloud::start(&clone, &task, cloud::START_TIMEOUT))
                    .await
                    .map_err(invalid)?
                    .map_err(invalid)?
            };
            let launch = CloudLaunch {
                agent: CloudAgent::Claude,
                id: started.id.to_string(),
                url: Some(started.id.url()),
                resume: None,
                project: None,
                repo,
                task,
                started_ms: now_ms(),
                warnings: started.warnings,
                thread: None,
                running: false,
            };
            Ok(launched(&events, launch).await)
        })
    }

    /// Starts a Codex Cloud thread: once `codex` names it, the thread is
    /// recorded from what it prints, which goes on in the background until
    /// the turn ends.
    fn codex_cloud_start(
        &self,
        clone: &Path,
        task: &str,
        environment: Option<&str>,
    ) -> Result<impl Future<Output = Result<CloudLaunch, CoreError>> + Send + 'static, CoreError> {
        let (clone, repo) = self.cloud_clone(clone)?;
        if task.trim().is_empty() {
            return Err(invalid(codex_cloud::CodexCloudError::Task));
        }
        let environment = environment
            .map(str::trim)
            .filter(|environment| !environment.is_empty())
            .map(str::parse::<EnvironmentId>)
            .transpose()
            .map_err(invalid)?;
        if environment.is_none() {
            let origin = silt_git::Repo::discover(&clone)?.remote_url("origin")?;
            if !origin.as_deref().is_some_and(codex_cloud::is_github_origin) {
                return Err(invalid(codex_cloud::CodexCloudError::NoGitHub));
            }
        }
        let (dir, task, front, events, turns) =
            (self.codex_cloud_dir(), task.to_owned(), self.front.clone(), self.events.clone(), self.cloud_turns.clone());
        Ok(async move {
            let running = {
                let (clone, task) = (clone.clone(), task.clone());
                tokio::task::spawn_blocking(move || codex_cloud::start(&clone, &task, environment.as_ref()))
                    .await
                    .map_err(invalid)?
                    .map_err(invalid)?
            };
            let thread = running.thread.to_string();
            let transcript = dir.join(format!("{thread}.jsonl"));
            turns.take(&thread);
            let mut lines = running.first.clone();
            lines.push(codex_cloud::user_message(&task));
            let recorded = match append(&transcript, &lines) {
                Ok(()) => {
                    let request =
                        Request::CloudThreadStarted { clone, session_id: thread.clone(), transcript: transcript.clone() };
                    ask(&front, request).await.and_then(|data| serde_json::from_value::<SessionStarted>(data).map_err(invalid))
                }
                Err(error) => Err(invalid(error)),
            };
            let started = match recorded {
                Ok(started) => started,
                Err(error) => {
                    turns.end(&thread);
                    tokio::task::spawn_blocking(move || running.kill());
                    return Err(error);
                }
            };
            stream(running, transcript, events.clone(), turns);
            let launch = CloudLaunch {
                resume: Some(format!("codex resume --cloud {thread}")),
                agent: CloudAgent::Codex,
                id: thread,
                url: None,
                project: None,
                repo,
                task,
                started_ms: now_ms(),
                warnings: Vec::new(),
                thread: Some(started.thread),
                running: true,
            };
            Ok(launched(&events, launch).await)
        })
    }

    /// Starts an Antigravity Remote Agents conversation through the person's
    /// own `agy`. Only the person's click reaches it: the hosted app and
    /// other people never do (docs/research/cloud-sessions.md).
    pub(crate) fn antigravity_remote_start(
        &self,
        clone: &Path,
        task: &str,
        project: Option<&str>,
        new_project: bool,
    ) -> Result<impl Future<Output = Result<CloudLaunch, CoreError>> + Send + 'static, CoreError> {
        let (clone, repo) = self.cloud_clone(clone)?;
        let invalid = |error: RemoteError| CoreError::Invalid(error.to_string());
        let project = match (project.map(str::trim).filter(|name| !name.is_empty()), new_project) {
            (Some(_), true) => return Err(CoreError::Invalid("name a project or ask for a new one, not both".into())),
            (Some(name), false) => Project::Named(ProjectName::parse(name).map_err(invalid)?),
            (None, true) => Project::New,
            (None, false) => Project::Default,
        };
        if task.trim().is_empty() {
            return Err(invalid(RemoteError::Task));
        }
        let (task, events, silt) = (task.to_owned(), self.events.clone(), crate::acp::silt_exe());
        Ok(async move {
            let started = {
                let (task, project) = (task.clone(), project.clone());
                tokio::task::spawn_blocking(move || {
                    antigravity_remote::start(&clone, &silt, &project, &task, antigravity_remote::START_TIMEOUT)
                })
                .await
                .map_err(|error| CoreError::Invalid(error.to_string()))?
                .map_err(invalid)?
            };
            let warnings = if started.asking {
                vec![
                    "agy is asking you to allow a tool, and Silt doesn't answer for you: continue in your terminal to answer it."
                        .to_owned(),
                ]
            } else {
                Vec::new()
            };
            let launch = CloudLaunch {
                agent: CloudAgent::Antigravity,
                id: started.conversation.to_string(),
                url: None,
                resume: Some(started.conversation.continue_command()),
                project: match &project {
                    Project::Named(name) => Some(name.to_string()),
                    Project::New => Some("a new project".to_owned()),
                    Project::Default => None,
                },
                repo,
                task,
                started_ms: now_ms(),
                warnings,
                thread: None,
                running: false,
            };
            Ok(launched(&events, launch).await)
        })
    }

    /// Records a Codex Cloud thread this daemon started, with one side.
    pub(crate) async fn cloud_thread_started(
        &mut self,
        clone: &Path,
        session_id: &str,
        transcript: PathBuf,
    ) -> Result<SessionStarted, CoreError> {
        let placed = self.place_session(clone, true, false).await?;
        let started = self.cloud_thread_placed(session_id, transcript, &placed).await?;
        self.bundle_placed(&placed).await?;
        Ok(started)
    }

    /// The agent's side's part of recording a Codex Cloud thread: its
    /// session, read from the transcript Silt writes, in a thread marked as
    /// running in Codex's cloud. Its agent works in the cloud, so the thread
    /// is placed in a checkout of its own, which nothing edits.
    pub(crate) async fn cloud_thread_placed(
        &mut self,
        session_id: &str,
        transcript: PathBuf,
        placed: &Placed,
    ) -> Result<SessionStarted, CoreError> {
        let thread: CloudThreadId = session_id.parse().map_err(invalid)?;
        let expected = self.codex_cloud_dir().join(format!("{thread}.jsonl"));
        if transcript != expected {
            return Err(invalid("a Codex Cloud thread's transcript is the daemon's own"));
        }
        let started = self.session_placed(codex::AGENT, Some(session_id), placed, Some(transcript)).await?;
        if let Ok(thread) = started.thread.parse() {
            let session = silt_log::SessionRef { agent: codex::AGENT.to_owned(), id: session_id.to_owned() };
            self.append_conv(placed.family, thread, crate::sessions::agent_author(&session), ConvOp::CloudThread { session })
                .await?;
        }
        Ok(started)
    }

    pub(crate) fn cloud_launched(&mut self, launch: CloudLaunch) {
        self.cloud_launches.push(launch);
        self.announce(BusEvent::Threads);
    }

    /// The launches, each with the thread recording it once one does.
    pub(crate) fn cloud_launches(&self) -> Vec<CloudLaunch> {
        let recorded: Vec<(CloudSessionId, String)> =
            self.threads.values().filter_map(|record| Some((self.cloud_session_of(record)?, record.id.to_string()))).collect();
        self.cloud_launches
            .iter()
            .map(|launch| {
                let running = self.cloud_turns.streaming(&launch.id);
                if launch.thread.is_some() {
                    return CloudLaunch { running, ..launch.clone() };
                }
                let id = (launch.agent == CloudAgent::Claude).then(|| launch.id.parse::<CloudSessionId>().ok()).flatten();
                let thread =
                    recorded.iter().find(|(recorded, _)| Some(recorded) == id.as_ref()).map(|(_, thread)| thread.clone());
                CloudLaunch { thread, running, ..launch.clone() }
            })
            .collect()
    }

    /// The Codex Cloud thread a thread records here, with its transcript.
    fn codex_cloud_session(&self, thread: silt_types::ThreadId) -> Option<(CloudThreadId, PathBuf, PathBuf)> {
        let dir = self.codex_cloud_dir();
        self.sessions.iter().find_map(|session| {
            let transcript = session.transcript.as_ref().filter(|transcript| transcript.starts_with(&dir))?;
            (session.record.thread == thread && session.agent.id() == codex::AGENT).then_some(())?;
            Some((session.record.session_id.parse().ok()?, transcript.clone(), session.agent_cwd.clone()))
        })
    }

    /// Sends `text` to the cloud session or thread the thread records.
    pub(crate) fn cloud_send(&self, thread: &str, text: &str) -> Result<Pending<()>, CoreError> {
        let thread = self.find_thread(thread)?;
        if text.trim().is_empty() {
            return Err(invalid("the message is empty"));
        }
        if let Some((cloud_thread, transcript, cwd)) = self.codex_cloud_session(thread) {
            return Ok(Box::pin(self.codex_cloud_send(cloud_thread, transcript, cwd, text)?));
        }
        let family = self.threads.get(&thread).map(|record| record.family);
        let Some(id) = family.and_then(|family| self.families.get(&family)?.thread(thread)?.cloud_session().cloned()) else {
            return Err(invalid(
                "the thread records no cloud session here; send a Codex Cloud thread's follow-ups from the machine that started it",
            ));
        };
        let text = text.to_owned();
        Ok(Box::pin(async move {
            tokio::task::spawn_blocking(move || cloud::send(&id, &text)).await.map_err(invalid)?.map_err(invalid)
        }))
    }

    /// Sends a follow-up to a Codex Cloud thread, recorded as its next turn.
    fn codex_cloud_send(
        &self,
        thread: CloudThreadId,
        transcript: PathBuf,
        cwd: PathBuf,
        text: &str,
    ) -> Result<impl Future<Output = Result<(), CoreError>> + Send + 'static, CoreError> {
        let id = thread.to_string();
        if !self.cloud_turns.take(&id) {
            return Err(invalid("Codex Cloud is still working on its turn; send the follow-up once it ends"));
        }
        let (text, events, turns) = (text.to_owned(), self.events.clone(), self.cloud_turns.clone());
        Ok(async move {
            let cwd = if cwd.is_dir() { cwd } else { std::env::temp_dir() };
            let resumed = {
                let text = text.clone();
                tokio::task::spawn_blocking(move || codex_cloud::resume(&cwd, &thread, &text)).await.map_err(invalid)?
            };
            let running = match resumed {
                Ok(running) => running,
                Err(error) => {
                    turns.end(&id);
                    return Err(invalid(error));
                }
            };
            let mut lines = running.first.clone();
            lines.push(codex_cloud::user_message(&text));
            if let Err(error) = append(&transcript, &lines) {
                turns.end(&id);
                tokio::task::spawn_blocking(move || running.kill());
                return Err(invalid(error));
            }
            stream(running, transcript, events, turns);
            Ok(())
        })
    }
}

/// A cloud session a backend started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CloudStarted {
    /// As the vendor names it.
    pub(crate) id: String,
    /// Its page on the vendor's site.
    pub(crate) url: String,
    pub(crate) warnings: Vec<String>,
}

/// A vendor's own cloud, reached only through the person's own CLI, which
/// alone holds their sign-in (ADR 0217). Codex's and Antigravity's join
/// Claude's as more implementations.
pub(crate) trait CloudBackend: Send + Sync {
    /// The key its rules name it by: its agent's.
    fn agent(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn vendor(&self) -> silt_workspace::Vendor;
    /// Which cloud its launches list as, beside the web UI's (ADR 0040).
    fn launch_agent(&self) -> CloudAgent;
    /// What a session spends, as the person's permission card says it.
    fn plan(&self) -> &'static str;
    /// Starts a session for the clone at `cwd`, at its remote and branch,
    /// with `task` as its first message. Blocks.
    fn start(&self, cwd: &Path, task: &str) -> Result<CloudStarted, String>;
    /// Sends `session` a follow-up through the vendor's own user-message
    /// path, never peer messaging. Blocks.
    fn send(&self, session: &str, text: &str) -> Result<(), String>;
    /// Whether `error` says the person's plan reached its usage limit, when
    /// Silt stops calling rather than retrying.
    fn usage_limited(&self, error: &str) -> bool {
        usage_limit_in(error)
    }
}

/// Words the vendors' CLIs use when a plan's limit is reached.
pub(crate) fn usage_limit_in(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    ["usage limit", "rate limit", "limit reached", "quota", "too many requests", "out of credits", "429"]
        .iter()
        .any(|said| error.contains(said))
}

/// Claude Code on the web, through `claude --cloud` and `claude -p --cloud`
/// (ADR 0040).
pub(crate) struct ClaudeCloud;

impl CloudBackend for ClaudeCloud {
    fn agent(&self) -> &'static str {
        "claude"
    }

    fn name(&self) -> &'static str {
        "Claude Code on the web"
    }

    fn vendor(&self) -> silt_workspace::Vendor {
        silt_workspace::Vendor::Anthropic
    }

    fn launch_agent(&self) -> CloudAgent {
        CloudAgent::Claude
    }

    fn plan(&self) -> &'static str {
        "your Claude plan"
    }

    fn start(&self, cwd: &Path, task: &str) -> Result<CloudStarted, String> {
        let started = cloud::start(cwd, task, cloud::START_TIMEOUT).map_err(|error| error.to_string())?;
        Ok(CloudStarted { id: started.id.to_string(), url: started.id.url(), warnings: started.warnings })
    }

    fn send(&self, session: &str, text: &str) -> Result<(), String> {
        let id: CloudSessionId = session.parse().map_err(|_| format!("{session} isn't a Claude Code cloud session"))?;
        cloud::send(&id, text).map_err(|error| error.to_string())
    }
}

/// The clouds agents may start sessions in, by their agent's key.
pub(crate) fn backends() -> Vec<Box<dyn CloudBackend>> {
    vec![Box::new(ClaudeCloud)]
}

pub(crate) fn backend(agent: &str) -> Option<Box<dyn CloudBackend>> {
    let key = silt_workspace::agent_key(agent.trim());
    backends().into_iter().find(|backend| backend.agent() == key.as_str())
}

/// Keeps `launch` on the side that lists launches, and answers with it.
async fn launched(events: &mpsc::UnboundedSender<Event>, launch: CloudLaunch) -> CloudLaunch {
    let (reply, answer) = oneshot::channel();
    if events.send(Event::Request(Request::CloudLaunched { launch: launch.clone() }, reply)).is_ok() {
        let _ = answer.await;
    }
    launch
}

/// Asks whichever side answers `request`.
async fn ask(front: &crate::front::FrontDoor, request: Request) -> Result<serde_json::Value, CoreError> {
    let (reply, answer) = oneshot::channel();
    if !front.send(request, reply) {
        return Err(invalid("the daemon is stopping"));
    }
    match answer.await.map_err(|_| invalid("the daemon is stopping"))? {
        Response::Ok { data } => Ok(data),
        Response::Error { message } => Err(CoreError::Invalid(message)),
    }
}

fn append(transcript: &Path, lines: &[String]) -> std::io::Result<()> {
    if let Some(dir) = transcript.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(transcript)?;
    for line in lines {
        writeln!(file, "{line}")?;
    }
    file.flush()
}

/// Writes what `codex` prints into the transcript until it exits, and how
/// it failed if it did, asking the agent's side to read each line as it
/// comes. Nothing is retried: a usage limit or a wait for approval ends the
/// turn.
fn stream(mut running: codex_cloud::Running, transcript: PathBuf, events: mpsc::UnboundedSender<Event>, turns: CloudTurns) {
    let session_id = running.thread.to_string();
    tokio::task::spawn_blocking(move || {
        let read = || {
            let _ = events.send(Event::Drain { session_id: session_id.clone() });
        };
        read();
        while let Some(line) = running.next_line() {
            if let Err(error) = append(&transcript, std::slice::from_ref(&line)) {
                tracing::warn!(%error, thread = session_id, "could not keep a Codex Cloud thread's line");
            }
            read();
        }
        let thread = running.thread.clone();
        if let Err(error) = running.finish() {
            let _ = append(&transcript, &[codex_cloud::exited(&error, &thread)]);
        }
        turns.end(&session_id);
        read();
    });
}
