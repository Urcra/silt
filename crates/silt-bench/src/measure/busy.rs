//! A busy machine on a store shaped like real use (ADR 0175, ADR 0178):
//! several Claude Code sessions recording at once through `silt claude`
//! and `silt-fake-claude`'s `load` script, with large tool results and many
//! edits, while the UI lists threads, opens threads it hadn't, reads the
//! live threads' pages and opens their Changes. What the UI waits for, what
//! the agents' hooks take as the agent sees them, each side's longest
//! event (ADR 0169), the WAL at its largest, and how long the daemon takes
//! to settle once the agents stop.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use serde_json::Value;
use silt_daemon::protocol::{LongestEvent, Request};

use super::real_shape::{Api, FIRST_PAGE, copy, notable, peak, resident};
use crate::budgets::{
    BUSY_AGENT_EVENT, BUSY_CHANGES, BUSY_FILES_EVENT, BUSY_GROWTH, BUSY_HOOK, BUSY_HOOK_MAX, BUSY_IDLE, BUSY_LIVE, BUSY_MEMORY,
    BUSY_OPEN, BUSY_RETAINED, BUSY_SETTLE, BUSY_THREADS, BUSY_WAL, Measured, quantile,
};
use crate::daemon::Home;
use crate::fixtures::write_repo;
use crate::generate::{self, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

/// Live sessions at once, as a person with several terminals has.
pub const AGENTS: usize = 4;
const TURNS: usize = 12;
const TOOLS: usize = 9;
const RESULT_BYTES: usize = 256 << 10;
/// A model's time between steps; agents aren't always in a hook.
const STEP_MS: u64 = 30;
const REPO_FILES: usize = 5_000;
/// Between the UI's rounds of requests, as a person clicks.
const CLICK: Duration = Duration::from_millis(100);
const AGENTS_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const SETTLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const QUIET_WINDOWS: u64 = 3;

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
    let fake = fake_claude(silt)?;
    let repos: Vec<PathBuf> = (0..AGENTS)
        .map(|index| {
            let repo = root.join(format!("agent{index}"));
            write_repo(&repo, REPO_FILES).or_raise(|| BenchError("cannot write an agent's repository".into()))?;
            silt_os::canonicalize(&repo).or_raise(|| BenchError("cannot resolve a repository".into()))
        })
        .collect::<Result<_, _>>()?;

    let mut daemon = home.spawn()?;
    daemon.ready()?;
    let url = home.request(&Request::OpenWeb { cwd: None, once: false })?;
    let api = Api::new(url.as_str().ok_or_else(|| fail(format!("the daemon gave no web address: {url}")))?)?;
    let known: HashSet<String> = generated.threads.iter().map(|thread| thread.id.clone()).collect();
    // Both sides answered once, so the start isn't what's measured.
    let small = generated.threads.iter().rev().find(|thread| thread.in_project).unwrap_or(&generated.threads[0]);
    api.get(&format!("/api/threads/{}/diff/stats", small.id)).await?;
    let mut unopened: Vec<String> =
        generated.threads.iter().rev().filter(|thread| thread.deltas > 0).map(|thread| thread.id.clone()).collect();

    // The same rounds on the quiet daemon first, to set the busy ones against.
    let quiet_until = Instant::now() + Duration::from_secs(3);
    let mut quiet = Waits::default();
    while Instant::now() < quiet_until {
        quiet.round(&api, &mut unopened, &[]).await?;
        tokio::time::sleep(CLICK).await;
    }
    home.request(&Request::LongestEvents { reset: true })?;
    let before = resident(daemon.pid())?;
    let stored = dir_bytes(&home.data);

    let wal = home.data.join("silt.sqlite-wal");
    let started = Instant::now();
    let mut agents: Vec<Child> =
        repos.iter().enumerate().map(|(index, repo)| start_agent(&home, &fake, repo, root, index)).collect::<Result<_, _>>()?;
    let mut busy = Waits::default();
    let mut live: Vec<String> = Vec::new();
    let mut wal_max = 0u64;
    let mut sampled = 0u64;
    while agents.iter_mut().any(|agent| agent.try_wait().ok().flatten().is_none()) {
        if started.elapsed() > AGENTS_TIMEOUT {
            return Err(fail("the agents were still running after 20 minutes"));
        }
        if live.len() < AGENTS {
            let (listed, _) = api.get("/api/threads").await?;
            live = listed
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|thread| thread["id"].as_str())
                .filter(|id| !known.contains(*id))
                .map(str::to_owned)
                .collect();
        }
        busy.round(&api, &mut unopened, &live).await?;
        wal_max = wal_max.max(fs::metadata(&wal).map_or(0, |meta| meta.len()));
        sampled += 1;
        tokio::time::sleep(CLICK).await;
    }
    let ran = started.elapsed();
    for (index, agent) in agents.iter_mut().enumerate() {
        let status = agent.wait().or_raise(|| BenchError("cannot wait for an agent".into()))?;
        if !status.success() {
            let said = fs::read_to_string(root.join(format!("agent{index}.log"))).unwrap_or_default();
            return Err(fail(format!("agent {index} exited with {status}: {said}")));
        }
    }
    let settle = settle(daemon.pid()).await?;
    let longest = home.request(&Request::LongestEvents { reset: false })?;
    let memory = peak(daemon.pid())?;
    let idle = super::daemon::idle(&daemon)?;
    let steady = resident(daemon.pid())?;
    let retained = steady.saturating_sub(before);
    eprintln!(
        "silt-bench: resident memory: {} MiB before the agents, at most {} MiB, {} MiB once settled",
        before >> 20,
        memory >> 20,
        steady >> 20
    );
    eprintln!("silt-bench: after the agents: {}", super::daemon_resources(daemon.pid()));
    drop(daemon.stop());
    let written = dir_bytes(&home.claude);
    #[expect(clippy::cast_precision_loss, reason = "a ratio of sizes")]
    let growth = dir_bytes(&home.data).saturating_sub(stored) as f64 / written.max(1) as f64;
    eprintln!("silt-bench: the agents wrote {} MiB of transcript; the data dir grew {growth:.2}× that", written >> 20);

    let hooks = hook_times(root)?;
    let expected = AGENTS * (TURNS * (TOOLS * 2 + 2) + 2);
    if hooks.values().map(Vec::len).sum::<usize>() < expected {
        return Err(fail(format!("the agents ran {} hooks of {expected}", hooks.values().map(Vec::len).sum::<usize>())));
    }
    eprintln!("silt-bench: {AGENTS} agents ran {TURNS} turns of {TOOLS} tools each in {ran:.1?}; the UI asked {sampled} rounds");
    let mut all: Vec<Duration> = Vec::new();
    for (event, times) in &hooks {
        let (p50, p95, max) = spread(times);
        eprintln!("silt-bench: hook {event:>16}: p50 {p50:>8.1?}  p95 {p95:>8.1?}  max {max:>8.1?}  ({} runs)", times.len());
        all.extend(times);
    }
    quiet.print("quiet");
    busy.print("busy");
    let longest: Vec<LongestEvent> =
        serde_json::from_value(longest).or_raise(|| BenchError("the daemon's longest events don't read".into()))?;
    let side = |side: &str| {
        let found = longest.iter().find(|event| event.side == side).ok_or_else(|| fail(format!("no {side} side")))?;
        eprintln!("silt-bench: the {side} side's longest event was {} for {} ms", found.event, found.ms);
        Ok::<_, Exn<BenchError>>(Measured::Time(Duration::from_millis(found.ms)))
    };
    for line in notable(&home.data.join("logs").join("daemon.jsonl")).iter().rev().take(15) {
        eprintln!("  {line}");
    }
    let (_, hook_p95, hook_max) = spread(&all);
    Ok(vec![
        (BUSY_HOOK, Measured::Time(hook_p95)),
        (BUSY_HOOK_MAX, Measured::Time(hook_max)),
        (BUSY_THREADS, busy.p95(Ask::Threads)?),
        (BUSY_OPEN, busy.p95(Ask::Open)?),
        (BUSY_LIVE, busy.p95(Ask::Live)?),
        (BUSY_CHANGES, busy.p95(Ask::Changes)?),
        (BUSY_AGENT_EVENT, side("agent")?),
        (BUSY_FILES_EVENT, side("files")?),
        (BUSY_SETTLE, Measured::Time(settle)),
        (BUSY_WAL, Measured::Bytes(wal_max)),
        (BUSY_MEMORY, Measured::Bytes(memory)),
        (BUSY_RETAINED, Measured::Bytes(retained)),
        (BUSY_GROWTH, Measured::Ratio(growth)),
        (BUSY_IDLE, Measured::CoreShare(idle)),
    ])
}

/// The bytes of the files under `dir`, logs and sockets left out.
pub(super) fn dir_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .filter(|entry| entry.file_name() != "logs")
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_bytes(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
            _ => 0,
        })
        .sum()
}

/// `silt-fake-claude`, built beside `silt`.
pub(super) fn fake_claude(silt: &Path) -> Result<PathBuf, Exn<BenchError>> {
    let fake = silt.with_file_name("silt-fake-claude");
    if !fake.is_file() {
        return Err(fail(format!(
            "{} isn't built; build it with `cargo build --profile perf -p silt-fake-agent`",
            fake.display()
        )));
    }
    Ok(fake)
}

fn start_agent(home: &Home, fake: &Path, repo: &Path, root: &Path, index: usize) -> Result<Child, Exn<BenchError>> {
    let failed = || BenchError("cannot start `silt claude`".into());
    let log = fs::File::create(root.join(format!("agent{index}.log"))).or_raise(failed)?;
    let err = log.try_clone().or_raise(failed)?;
    home.command(repo)
        .arg("claude")
        .env("SILT_CLAUDE_BIN", fake)
        .env("FAKE_SCRIPT", "load")
        .env("FAKE_TURNS", TURNS.to_string())
        .env("FAKE_TOOLS", TOOLS.to_string())
        .env("FAKE_RESULT_BYTES", RESULT_BYTES.to_string())
        .env("FAKE_STEP_MS", STEP_MS.to_string())
        .env("FAKE_HOOK_TIMES", root.join(format!("hooks{index}.jsonl")))
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(err)
        .spawn()
        .or_raise(failed)
}

/// Each hook event's times, as the agents saw them.
pub(super) fn hook_times(root: &Path) -> Result<HashMap<String, Vec<Duration>>, Exn<BenchError>> {
    let mut times: HashMap<String, Vec<Duration>> = HashMap::new();
    for entry in fs::read_dir(root).or_raise(|| BenchError("cannot read the run's dir".into()))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("hooks") && name.ends_with(".jsonl")) {
            continue;
        }
        for line in fs::read_to_string(entry.path()).unwrap_or_default().lines() {
            let Ok(record) = serde_json::from_str::<Value>(line) else { continue };
            if let (Some(event), Some(us)) = (record["event"].as_str(), record["us"].as_u64()) {
                times.entry(event.to_owned()).or_default().push(Duration::from_micros(us));
            }
        }
    }
    Ok(times)
}

pub(super) fn spread(times: &[Duration]) -> (Duration, Duration, Duration) {
    let at = |q| quantile(times.to_vec(), q).unwrap_or_default();
    (at(0.5), at(0.95), at(1.0))
}

/// How long the daemon keeps working from now: until it used under 2 % of
/// a core for three seconds running, so a watcher's pause before it starts
/// isn't taken for settling. What's returned leaves those seconds out.
pub(super) async fn settle(pid: u32) -> Result<Duration, Exn<BenchError>> {
    let started = Instant::now();
    let mut quiet = 0;
    while quiet < QUIET_WINDOWS {
        let ran = super::cpu_ns(pid)?;
        tokio::time::sleep(Duration::from_secs(1)).await;
        quiet = if super::cpu_ns(pid)?.saturating_sub(ran) < 20_000_000 { quiet + 1 } else { 0 };
        if started.elapsed() > SETTLE_TIMEOUT {
            return Err(fail("the daemon was still busy after 5 minutes"));
        }
    }
    Ok(started.elapsed().saturating_sub(Duration::from_secs(QUIET_WINDOWS)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Ask {
    /// The thread list.
    Threads,
    /// A thread not opened before: its first page.
    Open,
    /// A live thread's first page.
    Live,
    /// A live thread's Changes: its stats.
    Changes,
}

/// What each of the UI's requests waited.
#[derive(Default)]
struct Waits {
    times: HashMap<Ask, Vec<Duration>>,
    turn: usize,
}

impl Waits {
    async fn round(&mut self, api: &Api, unopened: &mut Vec<String>, live: &[String]) -> Result<(), Exn<BenchError>> {
        self.turn += 1;
        let mut ask = |kind, time| self.times.entry(kind).or_default().push(time);
        ask(Ask::Threads, api.time("/api/threads").await?);
        if let Some(thread) = unopened.pop() {
            ask(Ask::Open, api.time(&format!("/api/threads/{thread}/{FIRST_PAGE}")).await?);
        }
        if !live.is_empty() {
            let thread = &live[self.turn % live.len()];
            ask(Ask::Live, api.time(&format!("/api/threads/{thread}/{FIRST_PAGE}")).await?);
            ask(Ask::Changes, api.time(&format!("/api/threads/{thread}/diff/stats")).await?);
        }
        Ok(())
    }

    fn p95(&self, kind: Ask) -> Result<Measured, Exn<BenchError>> {
        let times = self.times.get(&kind).filter(|times| !times.is_empty()).ok_or_else(|| fail(format!("no {kind:?} asked")))?;
        Ok(Measured::Time(spread(times).1))
    }

    fn print(&self, label: &str) {
        for kind in [Ask::Threads, Ask::Open, Ask::Live, Ask::Changes] {
            if let Some(times) = self.times.get(&kind) {
                let (p50, p95, max) = spread(times);
                eprintln!(
                    "silt-bench: {label:>5} {kind:>8?}: p50 {p50:>8.1?}  p95 {p95:>8.1?}  max {max:>8.1?}  ({} asked)",
                    times.len()
                );
            }
        }
    }
}
