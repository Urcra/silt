//! Cloud sessions started and steered from the web UI through the person's
//! own CLI: Claude Code's (ADR 0040) and Antigravity's Remote Agents
//! (ADR 0216).

use std::path::{Path, PathBuf};

use silt_agents::antigravity_remote::{self, Project, ProjectName, RemoteError};
use silt_agents::cloud;
use silt_types::CloudSessionId;
use tokio::sync::{mpsc, oneshot};

use crate::core::{Core, CoreError, Event, now_ms};
use crate::protocol::{BusEvent, CloudAgent, CloudLaunch, Request};

impl Core {
    /// The project a clone this machine knows belongs to, with the clone's
    /// real path.
    fn cloud_clone(&self, clone: &Path) -> Result<(String, PathBuf), CoreError> {
        let clone = silt_os::canonicalize(clone).map_err(|_| CoreError::Invalid(format!("no clone at {}", clone.display())))?;
        let repo = self
            .clones
            .iter()
            .find(|(_, path)| silt_os::canonicalize(path).is_ok_and(|path| path == clone))
            .map(|(repo, _)| repo.clone())
            .ok_or_else(|| CoreError::Invalid(format!("{} isn't a project's clone on this machine", clone.display())))?;
        Ok((repo, clone))
    }

    /// Starts a cloud session for a clone this machine knows. The launch is
    /// kept once claude names the session, until its thread arrives.
    pub(crate) fn cloud_start(
        &self,
        clone: &Path,
        task: &str,
    ) -> Result<impl Future<Output = Result<CloudLaunch, CoreError>> + Send + 'static, CoreError> {
        let (repo, clone) = self.cloud_clone(clone)?;
        let (task, events) = (task.to_owned(), self.events.clone());
        Ok(async move {
            let started = {
                let task = task.clone();
                tokio::task::spawn_blocking(move || cloud::start(&clone, &task, cloud::START_TIMEOUT))
                    .await
                    .map_err(|error| CoreError::Invalid(error.to_string()))?
                    .map_err(|error| CoreError::Invalid(error.to_string()))?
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
        let (repo, clone) = self.cloud_clone(clone)?;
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
            };
            Ok(launched(&events, launch).await)
        })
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
                let id = (launch.agent == CloudAgent::Claude).then(|| launch.id.parse::<CloudSessionId>().ok()).flatten();
                let thread =
                    recorded.iter().find(|(recorded, _)| Some(recorded) == id.as_ref()).map(|(_, thread)| thread.clone());
                CloudLaunch { thread, ..launch.clone() }
            })
            .collect()
    }

    /// Queues `text` into the cloud session the thread records.
    pub(crate) fn cloud_send(
        &self,
        thread: &str,
        text: &str,
    ) -> Result<impl Future<Output = Result<(), CoreError>> + Send + 'static, CoreError> {
        let thread = self.find_thread(thread)?;
        let family = self.threads.get(&thread).map(|record| record.family);
        let id = family
            .and_then(|family| self.families.get(&family)?.thread(thread)?.cloud_session().cloned())
            .ok_or_else(|| CoreError::Invalid("the thread records no cloud session".into()))?;
        if text.trim().is_empty() {
            return Err(CoreError::Invalid("the message is empty".into()));
        }
        let text = text.to_owned();
        Ok(async move {
            tokio::task::spawn_blocking(move || cloud::send(&id, &text))
                .await
                .map_err(|error| CoreError::Invalid(error.to_string()))?
                .map_err(|error| CoreError::Invalid(error.to_string()))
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
