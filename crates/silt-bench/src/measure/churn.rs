//! A person's `git checkout` between an agent's turns, rewriting 20,000
//! files of a watched 30,000-file checkout, on the real-shaped store
//! (ADR 0178), as a branch switch or a big build's output is: the longest
//! the UI's requests wait while it happens, how long the daemon takes to
//! settle, the agent's next prompt hook, then a Bash call whose own
//! `git checkout` rewrites them back, and the files' side's longest event.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use serde_json::Value;
use silt_daemon::protocol::{LongestEvent, Request};
use silt_daemon::{NewRun, Recorder};

use super::hook::run_hook;
use super::real_shape::{Api, FIRST_PAGE, copy, peak};
use crate::budgets::{CHURN_FILES_EVENT, CHURN_MEMORY, CHURN_PROMPT, CHURN_SETTLE, CHURN_TOOL, CHURN_WAIT, Measured};
use crate::daemon::Home;
use crate::fixtures::write_repo;
use crate::generate::{self, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

const FILES: usize = 30_000;
const REWRITTEN: usize = 20_000;
const CLICK: Duration = Duration::from_millis(200);
const SETTLE_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Under this much CPU a second, for [`QUIET`], the daemon is quiet: longer
/// than the watcher waits before it takes a large change in.
const QUIET_NS: u64 = 250_000_000;
const QUIET: Duration = Duration::from_secs(10);
/// The most threads the UI opens through both changes.
const OPENED: usize = 24;

pub async fn measure(
    silt: &Path,
    root: &Path,
    fixtures: &Path,
    profile: &Profile,
    scale: Scale,
) -> Result<Vec<(&'static str, Measured)>, Exn<BenchError>> {
    let (data, generated) = generate::cached(fixtures, profile, scale, silt).await?;
    let home = Home::new(silt, root);
    copy(&data, &home.data)?;
    let repo = root.join("repo");
    let started = Instant::now();
    branches(&repo)?;
    let repo = silt_os::canonicalize(&repo).or_raise(|| BenchError("cannot resolve the repository".into()))?;
    let session = uuid::Uuid::new_v4().to_string();
    let run = NewRun { cwd: &repo, agent: "claude", session_id: Some(&session), isolated: false };
    let (recorder, started_session) =
        Recorder::start(&home.data, run).await.or_raise(|| BenchError("cannot start a session".into()))?;
    drop(recorder);
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    eprintln!("silt-bench: {FILES} files on two branches set up in {:.1?}", started.elapsed());

    let mut daemon = home.spawn()?;
    daemon.ready()?;
    // The session is live, as a `silt claude` wrapper leaves it: what the
    // watcher hears while a tool runs is recorded then, as the tool's.
    home.request(&Request::Adopt { thread: started_session.thread.clone() })?;
    let url = home.request(&Request::OpenWeb { cwd: None, once: false })?;
    let api = Api::new(url.as_str().ok_or_else(|| fail(format!("the daemon gave no web address: {url}")))?)?;
    let hook = |event: &str, tool: usize, command: &str| {
        let input = serde_json::json!({
            "session_id": session,
            "hook_event_name": event,
            "prompt": "go on",
            "tool_name": "Bash",
            "tool_use_id": format!("toolu_{tool}"),
            "tool_input": { "command": command },
        });
        let start = Instant::now();
        run_hook(&home, &repo, event, &input).map(|()| start.elapsed())
    };
    // A first turn, so the checkout's first compare is behind it.
    hook("UserPromptSubmit", 0, "")?;
    hook("Stop", 0, "")?;
    let small = generated.threads.iter().rev().find(|thread| thread.in_project).unwrap_or(&generated.threads[0]);
    let stats = format!("/api/threads/{}/diff/stats", small.id);
    api.get(&stats).await?;
    super::busy::settle(daemon.pid()).await?;
    home.request(&Request::LongestEvents { reset: true })?;

    let mut ui = Ui {
        api: &api,
        stats,
        unopened: generated.threads.iter().rev().filter(|thread| thread.deltas > 0).map(|thread| thread.id.clone()).collect(),
        longest: Duration::ZERO,
        asked: 0,
        opened: 0,
        turn: None,
        behind: format!("/api/threads/{}/behind", started_session.thread),
    };
    let tab_asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tab = std::env::var_os("SILT_BENCH_CHANGES_OPEN").map(|_| {
        let (events, url, thread) =
            (api.events(), url.as_str().unwrap_or_default().to_owned(), started_session.thread.to_string());
        tokio::spawn(changes_open(events, url, thread, tab_asked.clone()))
    });
    let checkout = Instant::now();
    let git = Command::new("git")
        .args(["checkout", "-q", "other"])
        .current_dir(&repo)
        .spawn()
        .or_raise(|| BenchError("cannot run git checkout".into()))?;
    let (person, quiet) = ui.until_quiet(daemon.pid(), Running::Git(git)).await?;
    eprintln!(
        "silt-bench: git checkout of {REWRITTEN} files took {:.1?}; its Changes were current {person:.1?} after, the daemon quiet {quiet:.1?} after; the UI's longest wait was {:.1?} over {} rounds",
        checkout.elapsed().saturating_sub(quiet),
        ui.longest,
        ui.asked
    );
    let person_wait = ui.longest;

    let turn = std::thread::spawn({
        let (home, repo, session) = (Home::new(silt, root), repo.clone(), session.clone());
        move || -> TurnTimes {
            let hook = |event: &str, command: &str| {
                let input = serde_json::json!({
                    "session_id": session,
                    "hook_event_name": event,
                    "prompt": "go on",
                    "tool_name": "Bash",
                    "tool_use_id": "toolu_1",
                    "tool_input": { "command": command },
                });
                let start = Instant::now();
                run_hook(&home, &repo, event, &input).map(|()| start.elapsed())
            };
            let prompt = hook("UserPromptSubmit", "")?;
            hook("PreToolUse", "git checkout main")?;
            let status = Command::new("git").args(["checkout", "-q", "main"]).current_dir(&repo).status();
            if !status.is_ok_and(|status| status.success()) {
                return Err(fail("git checkout main failed"));
            }
            let tool = hook("PostToolUse", "git checkout main")?;
            hook("Stop", "")?;
            Ok((prompt, tool))
        }
    });
    let started = Instant::now();
    ui.longest = Duration::ZERO;
    let (agent_settled, quiet) = ui.until_quiet(daemon.pid(), Running::Turn(Some(turn))).await?;
    eprintln!(
        "silt-bench: the agent's turn with its own checkout ended {:.1?} in; its Changes were current {agent_settled:.1?} after, the daemon quiet {quiet:.1?} after; the UI's longest wait was {:.1?}",
        started.elapsed().saturating_sub(quiet),
        ui.longest
    );
    let (prompt, tool) = ui.turn.take().ok_or_else(|| fail("the agent's turn gave nothing"))??;
    let longest = person_wait.max(ui.longest);
    let settled = person.max(agent_settled);
    if let Some(tab) = tab {
        tab.abort();
        if let Ok(Err(error)) = tab.await {
            return Err(error);
        }
        eprintln!(
            "silt-bench: the open Changes tab asked for its stats {} times",
            tab_asked.load(std::sync::atomic::Ordering::Relaxed)
        );
    }
    let longest_events = home.request(&Request::LongestEvents { reset: false })?;
    let longest_events: Vec<LongestEvent> =
        serde_json::from_value(longest_events).or_raise(|| BenchError("the daemon's longest events don't read".into()))?;
    for event in &longest_events {
        eprintln!("silt-bench: the {} side's longest event was {} for {} ms", event.side, event.event, event.ms);
    }
    let files = longest_events.iter().find(|event| event.side == "files").ok_or_else(|| fail("no files' side"))?;
    let memory = peak(daemon.pid())?;
    eprintln!("silt-bench: the daemon held at most {} MiB; {}", memory >> 20, super::daemon_resources(daemon.pid()));
    drop(daemon.stop());
    Ok(vec![
        (CHURN_WAIT, Measured::Time(longest)),
        (CHURN_SETTLE, Measured::Time(settled)),
        (CHURN_PROMPT, Measured::Time(prompt)),
        (CHURN_TOOL, Measured::Time(tool)),
        (CHURN_FILES_EVENT, Measured::Time(Duration::from_millis(files.ms))),
        (CHURN_MEMORY, Measured::Bytes(memory)),
    ])
}

/// The session's Changes tab left open, asking for its stats as the page
/// does: again 100 ms after an answer still counting, else once the
/// thread has new deltas (`diffStats.ts`, `bus.ts`).
async fn changes_open(
    events: String,
    url: String,
    thread: String,
    asked: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> Result<(), Exn<BenchError>> {
    use futures_util::{SinkExt, StreamExt};
    let api = Api::new(&url)?;
    let failed = || BenchError("cannot open the events socket".into());
    let (mut socket, _) = tokio_tungstenite::connect_async(events).await.or_raise(failed)?;
    let subscribe = serde_json::json!({ "subscribe": [format!("thread:{thread}")] }).to_string();
    socket.send(tokio_tungstenite::tungstenite::Message::Text(subscribe.into())).await.or_raise(failed)?;
    let heard = std::sync::Arc::new(tokio::sync::Notify::new());
    let listening = tokio::spawn({
        let (heard, thread) = (heard.clone(), thread.clone());
        socket.for_each(move |message| {
            if let Ok(tokio_tungstenite::tungstenite::Message::Text(text)) = message
                && let Ok(event) = serde_json::from_str::<Value>(&text)
                && event["event"] == "thread"
                && event["thread"] == thread.as_str()
            {
                heard.notify_one();
            }
            std::future::ready(())
        })
    });
    let stats = format!("/api/threads/{thread}/diff/stats?limit=300");
    let result = async {
        loop {
            let (answer, _) = api.get(&stats).await?;
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if answer["counting"] == true {
                tokio::time::sleep(Duration::from_millis(100)).await;
            } else {
                heard.notified().await;
            }
        }
    }
    .await;
    listening.abort();
    result
}

/// A repository on `main`, and a branch `other` that rewrites
/// [`REWRITTEN`] of its files.
fn branches(repo: &Path) -> Result<(), Exn<BenchError>> {
    let failed = || BenchError("cannot write the two-branch repository".into());
    write_repo(repo, FILES).or_raise(failed)?;
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(["-c", "user.name=bench", "-c", "user.email=bench@example.com"])
            .args(args)
            .current_dir(repo)
            .status()
            .or_raise(failed)?;
        if status.success() { Ok(()) } else { Err(fail(format!("git {} failed", args.join(" ")))) }
    };
    git(&["checkout", "-q", "-b", "other"])?;
    for index in 0..REWRITTEN {
        let file = repo.join(format!("src/d{}/f{index}.rs", index / 100));
        fs::write(file, format!("pub fn f{index}() -> u32 {{ {index} }}\n")).or_raise(failed)?;
    }
    git(&["commit", "-q", "-am", "rewrite"])?;
    git(&["checkout", "-q", "main"])
}

/// The agent's turn's prompt and Bash hooks.
type TurnTimes = Result<(Duration, Duration), Exn<BenchError>>;

/// What's going on while the UI asks.
enum Running {
    Git(std::process::Child),
    Turn(Option<std::thread::JoinHandle<TurnTimes>>),
}

/// The UI asking as a person clicks around: the thread list, a thread not
/// opened yet (while a change is under way, [`OPENED`] at most), and a small
/// thread's Changes.
struct Ui<'a> {
    api: &'a Api,
    stats: String,
    unopened: Vec<String>,
    longest: Duration,
    asked: usize,
    opened: usize,
    turn: Option<TurnTimes>,
    /// The session's thread's `behind`: while it counts files, its Changes
    /// aren't current. Its own Changes aren't asked for each round, as
    /// working them out over 20,000 files would slow what's measured.
    behind: String,
}

impl Ui<'_> {
    /// Asks until `running` ended and the daemon was quiet for [`QUIET`].
    /// Returns how long after `running` ended the session's thread was last
    /// seen behind, and how long the daemon was busy.
    async fn until_quiet(&mut self, pid: u32, mut running: Running) -> Result<(Duration, Duration), Exn<BenchError>> {
        let started = Instant::now();
        let mut ended: Option<Instant> = None;
        let mut current = Instant::now();
        let mut quiet_since: Option<Instant> = None;
        let mut window = (Instant::now(), super::cpu_ns(pid)?);
        loop {
            if ended.is_none() {
                let done = match &mut running {
                    Running::Git(git) => git.try_wait().ok().flatten().is_some(),
                    Running::Turn(turn) => turn.as_ref().is_some_and(std::thread::JoinHandle::is_finished),
                };
                if done {
                    ended = Some(Instant::now());
                    if let Running::Turn(turn) = &mut running {
                        let result = turn.take().expect("running").join().map_err(|_| fail("the agent's turn panicked"))?;
                        self.turn = Some(result);
                    }
                }
            }
            self.longest = self.longest.max(self.api.time("/api/threads").await?);
            // New threads are opened only while the change is under way,
            // and few of them: each loads a family, and once it's over the
            // bench's own loads would keep the daemon from going quiet and
            // add to its memory.
            if ended.is_none()
                && self.opened < OPENED
                && let Some(thread) = self.unopened.pop()
            {
                self.opened += 1;
                self.longest = self.longest.max(self.api.time(&format!("/api/threads/{thread}/{FIRST_PAGE}")).await?);
            }
            self.longest = self.longest.max(self.api.time(&self.stats).await?);
            let (behind, _) = self.api.get(&self.behind).await?;
            let caught_up = behind.get("files").and_then(Value::as_u64) == Some(0)
                && behind.get("looking").and_then(Value::as_bool) != Some(true);
            if !caught_up {
                current = Instant::now();
            }
            self.asked += 1;
            tokio::time::sleep(CLICK).await;
            if window.0.elapsed() >= Duration::from_secs(1) {
                let used = super::cpu_ns(pid)?.saturating_sub(window.1);
                if used < QUIET_NS {
                    quiet_since.get_or_insert(window.0);
                } else {
                    quiet_since = None;
                }
                window = (Instant::now(), super::cpu_ns(pid)?);
            }
            // Quiet from before it ended counts from when it ended.
            if let (Some(ended), Some(quiet)) = (ended, quiet_since)
                && quiet.max(ended).elapsed() >= QUIET
            {
                return Ok((current.saturating_duration_since(ended), quiet.saturating_duration_since(ended)));
            }
            if started.elapsed() > SETTLE_TIMEOUT {
                return Err(fail("the daemon was still busy after 20 minutes"));
            }
        }
    }
}
