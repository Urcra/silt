//! What the daemon's log says of agents (ADR 0173): asking the installed ones
//! what they offer, each run's milestones, and how long the person was
//! waited on. Each once, never a message or a token.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::{Duration, Instant};

use silt_acp::{Event, Milestone, StopReason};
use silt_types::ThreadId;
use tracing::{debug, info, warn};

/// A probe this slow is told of whatever it found.
const SLOW_PROBE: Duration = Duration::from_secs(2);
/// An agent this slow to initialize or to open its session is warned of.
const SLOW_START: Duration = Duration::from_secs(10);
/// A wait on the person this long is told of at `info`.
const LONG_WAIT: Duration = Duration::from_secs(60);

/// How asking an agent what it offers went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Probe {
    Offered,
    NothingOffered,
    NeedsSignIn,
    TimedOut,
    Failed(String),
    /// Given up on as the daemon stops.
    Ending,
}

impl Probe {
    fn outcome(&self) -> &'static str {
        match self {
            Self::Offered => "offered",
            Self::NothingOffered => "nothing offered",
            Self::NeedsSignIn => "needs signing in",
            Self::TimedOut => "timed out",
            Self::Failed(_) => "failed",
            Self::Ending => "given up as the daemon stops",
        }
    }

    fn is_news(&self, took: Duration) -> bool {
        match self {
            Self::Offered => took >= SLOW_PROBE,
            Self::Ending => false,
            _ => true,
        }
    }
}

pub(crate) fn probed(agent: &str, probe: &Probe, took: Duration) {
    let (ms, outcome) = (took.as_millis(), probe.outcome());
    let error = match probe {
        Probe::Failed(error) => Some(without_urls(error)),
        _ => None,
    };
    if probe.is_news(took) {
        info!(agent, ms, outcome, error, "probed an agent");
    } else {
        debug!(agent, ms, outcome, "probed an agent");
    }
}

/// The probes one look at the agents started, told of once all are done.
#[derive(Debug)]
pub(crate) struct Round {
    left: usize,
    count: usize,
    offered: usize,
    slowest: Option<(String, Duration)>,
    started: Instant,
}

/// What a round of probes came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RoundDone {
    count: usize,
    offered: usize,
    slowest: String,
    slowest_ms: u128,
    ms: u128,
}

impl Round {
    pub(crate) fn new(count: usize, now: Instant) -> Self {
        Self { left: count, count, offered: 0, slowest: None, started: now }
    }

    /// Notes `agent`'s probe; once it's the last, what the round came to.
    pub(crate) fn done(&mut self, agent: &str, probe: &Probe, took: Duration, now: Instant) -> Option<RoundDone> {
        self.left = self.left.saturating_sub(1);
        self.offered += usize::from(*probe == Probe::Offered);
        if self.slowest.as_ref().is_none_or(|(_, slowest)| took > *slowest) {
            self.slowest = Some((agent.to_owned(), took));
        }
        if self.left > 0 {
            return None;
        }
        let (slowest, slowest_took) = self.slowest.take()?;
        Some(RoundDone {
            count: self.count,
            offered: self.offered,
            slowest,
            slowest_ms: slowest_took.as_millis(),
            ms: now.saturating_duration_since(self.started).as_millis(),
        })
    }
}

impl RoundDone {
    pub(crate) fn log(&self) {
        let Self { count, offered, slowest, slowest_ms, ms } = self;
        info!(count, offered, slowest, slowest_ms, ms, "probed the agents installed");
    }
}

/// A run's agent failed before its process started: its command couldn't
/// be found or fetched, or its sandbox couldn't be set up.
pub(crate) fn not_started(agent: &str, thread: ThreadId, error: &str) {
    warn!(agent, thread = %thread, error = without_urls(error), "an agent couldn't be started");
}

/// What a run's log says of its agent, from the events its host sends.
pub(crate) struct RunLog {
    agent: String,
    thread: ThreadId,
    spawned: Option<Instant>,
    initialized: Option<Instant>,
    opened: bool,
    turn: Option<Instant>,
    error: Option<String>,
    ended: Option<(Option<ExitStatus>, String)>,
    /// The run's own secrets, which its stderr and errors are cleaned of
    /// besides those the daemon knows.
    secrets: Vec<String>,
    data_dir: PathBuf,
}

impl RunLog {
    pub(crate) fn new(agent: &str, thread: ThreadId, secrets: Vec<String>, data_dir: PathBuf) -> Self {
        Self {
            agent: agent.to_owned(),
            thread,
            spawned: None,
            initialized: None,
            opened: false,
            turn: None,
            error: None,
            ended: None,
            secrets,
            data_dir,
        }
    }

    pub(crate) fn saw(&mut self, event: &Event, now: Instant) {
        let (agent, thread) = (self.agent.as_str(), self.thread);
        match event {
            Event::Milestone(Milestone::Spawned { pid }) => {
                self.spawned = Some(now);
                info!(agent, thread = %thread, agent_pid = pid, "an agent's process started");
            }
            Event::Milestone(Milestone::Initialized) if self.initialized.is_none() => {
                self.initialized = Some(now);
                let took = since(self.spawned, now);
                if took >= SLOW_START {
                    warn!(agent, thread = %thread, ms = took.as_millis(), "an agent initialized");
                } else {
                    info!(agent, thread = %thread, ms = took.as_millis(), "an agent initialized");
                }
            }
            Event::Ready { loaded, .. } if !self.opened => {
                self.opened = true;
                let took = since(self.initialized.or(self.spawned), now);
                let (ms, since_start_ms) = (took.as_millis(), since(self.spawned, now).as_millis());
                if took >= SLOW_START {
                    warn!(agent, thread = %thread, ms, since_start_ms, loaded, "an agent's session opened");
                } else {
                    info!(agent, thread = %thread, ms, since_start_ms, loaded, "an agent's session opened");
                }
            }
            Event::SignIn(_) => info!(agent, thread = %thread, "an agent asked to be signed in"),
            Event::Milestone(Milestone::Prompted) | Event::Working => {
                self.turn.get_or_insert(now);
            }
            Event::TurnEnded { reason } => {
                let ms = self.turn.take().map(|started| now.saturating_duration_since(started).as_millis());
                let stop_reason = reason.as_str();
                match self.error.take() {
                    Some(error) => {
                        let error = self.cleaned(&error);
                        warn!(agent, thread = %thread, ms, stop_reason, error, "an agent's turn ended");
                    }
                    None if *reason == StopReason::Error => {
                        warn!(agent, thread = %thread, ms, stop_reason, "an agent's turn ended")
                    }
                    None => info!(agent, thread = %thread, ms, stop_reason, "an agent's turn ended"),
                }
            }
            Event::Failed(error) => self.error = Some(crate::protocol::error_chain(&**error)),
            Event::Milestone(Milestone::Ended { exited, stderr }) => self.ended = Some((*exited, stderr.clone())),
            Event::Exited => self.exited(now),
            _ => {}
        }
    }

    fn exited(&mut self, now: Instant) {
        let (agent, thread) = (self.agent.as_str(), self.thread);
        let error = self.error.take().map(|error| self.cleaned(&error));
        let Some(spawned) = self.spawned else {
            return warn!(agent, thread = %thread, error, "an agent couldn't be started");
        };
        let ran_ms = now.saturating_duration_since(spawned).as_millis();
        let (exited, stderr) = self.ended.take().unwrap_or_default();
        let (exit, code) = (exited.map(|status| status.to_string()), exited.and_then(|status| status.code()));
        if !failed(error.as_deref(), exited) {
            return info!(agent, thread = %thread, ran_ms, exit, code, ended_by_silt = exited.is_none(), "an agent's process exited");
        }
        let stderr = Some(stderr).filter(|stderr| !stderr.is_empty()).map(|stderr| self.cleaned(&stderr));
        warn!(agent, thread = %thread, ran_ms, exit, code, error, stderr, "an agent's process exited");
    }

    /// `text` with the secrets the daemon and the run know replaced, and
    /// URLs cut to their hosts.
    fn cleaned(&self, text: &str) -> String {
        let redactor = crate::core::redactor(&self.data_dir).with(self.secrets.iter().cloned());
        without_urls(&redactor.replace(text))
    }
}

fn since(start: Option<Instant>, now: Instant) -> Duration {
    start.map_or(Duration::ZERO, |start| now.saturating_duration_since(start))
}

/// Whether an agent's process ended in failure, rather than by itself or
/// as asked.
fn failed(error: Option<&str>, exited: Option<ExitStatus>) -> bool {
    error.is_some() || exited.is_some_and(|status| !status.success())
}

/// What an agent asked the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Asked {
    Permission,
    Question,
}

impl Asked {
    fn name(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
        }
    }
}

/// When each request an agent put to the person was asked.
#[derive(Debug, Default)]
pub(crate) struct Waits(HashMap<(Asked, u64), Instant>);

impl Waits {
    pub(crate) fn asked(&mut self, asked: Asked, id: u64, now: Instant) {
        self.0.entry((asked, id)).or_insert(now);
    }

    /// How long the request `id` waited, now that it's no longer waiting.
    pub(crate) fn ended(&mut self, asked: Asked, id: u64, now: Instant) -> Option<Duration> {
        self.0.remove(&(asked, id)).map(|since| now.saturating_duration_since(since))
    }

    /// How long each of those asked waited, as none waits any more.
    pub(crate) fn all_ended(&mut self, asked: Asked, now: Instant) -> Vec<Duration> {
        let ended: Vec<u64> = self.0.keys().filter(|(kind, _)| *kind == asked).map(|(_, id)| *id).collect();
        ended.into_iter().filter_map(|id| self.ended(asked, id, now)).collect()
    }
}

pub(crate) fn waited(agent: &str, thread: ThreadId, asked: Asked, outcome: &str, waited: Duration) {
    let (asked, ms) = (asked.name(), waited.as_millis());
    if waited >= LONG_WAIT {
        info!(agent, thread = %thread, asked, outcome, ms, "an agent waited on the person");
    } else {
        debug!(agent, thread = %thread, asked, outcome, ms, "an agent waited on the person");
    }
}

/// `text` with each URL cut to its scheme and host: their paths and queries
/// may carry tokens.
pub(crate) fn without_urls(text: &str) -> String {
    let mut cut = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = ["https://", "http://"].iter().filter_map(|scheme| rest.find(scheme)).min() {
        cut.push_str(&rest[..at]);
        let url = &rest[at..];
        let end = url.find(|char: char| char.is_whitespace() || "\"'<>()[]`,".contains(char)).unwrap_or(url.len());
        let (url, after) = url.split_at(end);
        let host_at = url.find("://").map_or(0, |scheme| scheme + 3);
        let host_end = url[host_at..].find(['/', '?', '#']).map_or(url.len(), |end| host_at + end);
        let host = &url[host_at..host_end];
        cut.push_str(&url[..host_at]);
        cut.push_str(host.rsplit_once('@').map_or(host, |(_, host)| host));
        if host_end < url.len() {
            cut.push_str("/…");
        }
        rest = after;
    }
    cut.push_str(rest);
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_is_news_when_it_found_nothing_or_was_slow() {
        let quick = Duration::from_millis(400);
        assert!(!Probe::Offered.is_news(quick));
        assert!(Probe::Offered.is_news(SLOW_PROBE));
        for probe in [Probe::NothingOffered, Probe::NeedsSignIn, Probe::TimedOut, Probe::Failed("npx failed".into())] {
            assert!(probe.is_news(quick), "{probe:?}");
        }
        assert!(!Probe::Ending.is_news(Duration::from_secs(60)), "the daemon stopping is no news of the agent");
        assert_eq!(Probe::TimedOut.outcome(), "timed out");
    }

    #[test]
    fn a_round_is_told_once_its_last_probe_is_done() {
        let start = Instant::now();
        let mut round = Round::new(3, start);
        assert_eq!(round.done("claude-acp", &Probe::Offered, Duration::from_millis(900), start), None);
        assert_eq!(round.done("gemini", &Probe::TimedOut, Duration::from_secs(90), start), None);
        let done = round.done("codex", &Probe::Offered, Duration::from_secs(3), start + Duration::from_secs(91));
        assert_eq!(done, Some(RoundDone { count: 3, offered: 2, slowest: "gemini".into(), slowest_ms: 90_000, ms: 91_000 }));
    }

    #[test]
    fn a_wait_is_timed_from_its_ask_to_its_end() {
        let start = Instant::now();
        let mut waits = Waits::default();
        waits.asked(Asked::Permission, 1, start);
        waits.asked(Asked::Question, 1, start + Duration::from_secs(1));
        waits.asked(Asked::Permission, 2, start + Duration::from_secs(2));
        waits.asked(Asked::Permission, 1, start + Duration::from_secs(5));
        assert_eq!(waits.ended(Asked::Permission, 1, start + Duration::from_secs(70)), Some(Duration::from_secs(70)));
        assert_eq!(waits.ended(Asked::Permission, 1, start + Duration::from_secs(71)), None, "told of once");
        assert_eq!(waits.all_ended(Asked::Permission, start + Duration::from_secs(10)), [Duration::from_secs(8)]);
        assert_eq!(waits.all_ended(Asked::Question, start + Duration::from_secs(10)), [Duration::from_secs(9)]);
        assert!(waits.0.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_process_failed_when_it_erred_or_exited_badly_by_itself() {
        use std::os::unix::process::ExitStatusExt as _;
        assert!(!failed(None, None), "ended by Silt");
        assert!(!failed(None, Some(ExitStatus::from_raw(0))));
        assert!(failed(None, Some(ExitStatus::from_raw(3 << 8))));
        assert!(failed(Some("the agent didn't start within 180 seconds"), None));
    }

    #[test]
    fn urls_keep_only_their_hosts() {
        assert_eq!(
            without_urls("error sending request for url (https://cdn.example.com/repo/file.gguf?X-Amz-Signature=abc)"),
            "error sending request for url (https://cdn.example.com/…)"
        );
        assert_eq!(without_urls("fetch http://user:secret@proxy.local:8080 failed"), "fetch http://proxy.local:8080 failed");
        assert_eq!(without_urls("see https://example.com, then"), "see https://example.com, then");
        assert_eq!(without_urls("no address here"), "no address here");
        assert_eq!(without_urls("a http://a/b and https://c/d?e"), "a http://a/… and https://c/…");
    }
}
