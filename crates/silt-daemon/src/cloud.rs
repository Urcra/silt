//! Claude Code cloud sessions started and steered from the web UI, through
//! the person's own `claude` (ADR 0040).

use std::path::Path;

use silt_agents::cloud;
use silt_types::CloudSessionId;
use tokio::sync::oneshot;

use crate::core::{Core, CoreError, Event, now_ms};
use crate::protocol::{BusEvent, CloudLaunch, Request};

impl Core {
    /// Starts a cloud session for a clone this machine knows. The launch is
    /// kept once claude names the session, until its thread arrives.
    pub(crate) fn cloud_start(
        &self,
        clone: &Path,
        task: &str,
    ) -> Result<impl Future<Output = Result<CloudLaunch, CoreError>> + Send + 'static, CoreError> {
        let clone = silt_os::canonicalize(clone).map_err(|_| CoreError::Invalid(format!("no clone at {}", clone.display())))?;
        let Some(repo) = self
            .clones
            .iter()
            .find(|(_, path)| silt_os::canonicalize(path).is_ok_and(|path| path == clone))
            .map(|(repo, _)| repo)
        else {
            return Err(CoreError::Invalid(format!("{} isn't a project's clone on this machine", clone.display())));
        };
        let (repo, task, events) = (repo.clone(), task.to_owned(), self.events.clone());
        Ok(async move {
            let started = {
                let task = task.clone();
                tokio::task::spawn_blocking(move || cloud::start(&clone, &task, cloud::START_TIMEOUT))
                    .await
                    .map_err(|error| CoreError::Invalid(error.to_string()))?
                    .map_err(|error| CoreError::Invalid(error.to_string()))?
            };
            let launch = CloudLaunch {
                id: started.id.to_string(),
                url: started.id.url(),
                repo,
                task,
                started_ms: now_ms(),
                warnings: started.warnings,
                thread: None,
            };
            let (reply, answer) = oneshot::channel();
            if events.send(Event::Request(Request::CloudLaunched { launch: launch.clone() }, reply)).is_ok() {
                let _ = answer.await;
            }
            Ok(launch)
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
                let id = launch.id.parse::<CloudSessionId>().ok();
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
