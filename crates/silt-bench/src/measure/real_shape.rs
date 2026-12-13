//! The daemon on a store shaped like one person's real use (ADR 0175): its
//! start until each side answers, switching to a small, a typical and the
//! heaviest thread, their changes, the lists and search, its memory and its
//! idle CPU. Each is asked through the web API as the UI asks it, on a copy
//! of the generated store, three starts over, and the median stands.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use serde_json::Value;
use silt_daemon::protocol::Request;

use super::daemon::idle;
use crate::budgets::{
    self, Machine, Measured, REAL_CHANGES_HEAVIEST, REAL_CHANGES_HEAVIEST_REOPENED, REAL_CHANGES_SMALL, REAL_CHANGES_TYPICAL,
    REAL_IDLE, REAL_INBOX, REAL_MEMORY, REAL_MEMORY_HEAVIEST, REAL_MEMORY_PEAK, REAL_MEMORY_RESTED, REAL_MEMORY_SETTLED,
    REAL_MEMORY_UPGRADED, REAL_OPEN_HEAVIEST, REAL_OPEN_HEAVIEST_REOPENED, REAL_OPEN_HEAVIEST_WARM, REAL_OPEN_LONGEST,
    REAL_OPEN_SMALL, REAL_OPEN_SMALL_WARM, REAL_OPEN_TYPICAL, REAL_OPEN_TYPICAL_WARM, REAL_PROJECTS, REAL_SEARCH,
    REAL_SEARCH_THREADS, REAL_SEARCH_UPGRADED, REAL_START_AGENT, REAL_START_FILES, REAL_SWITCH_RECENT, REAL_THREADS, Verdict,
};
use crate::cgroup::Limited;
use crate::daemon::{Daemon, Home};
use crate::generate::{self, Generated, GeneratedThread, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

const STARTS: usize = 3;
/// As the UI asks for a thread's first page (`FIRST_PAGE` in historyLoad.ts).
pub(super) const FIRST_PAGE: &str = "history?tail=50";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// A word in most generated threads.
const SEARCHED: &str = "frontier";
/// How long after a search the thread list is asked, for the search to
/// have reached the daemon.
const SEARCH_UNDER_WAY: Duration = Duration::from_millis(50);
/// What the daemon logs once it placed the families older digests didn't.
const PLACED: &str = "search hits placed in families whose digests predated it";
/// How long the daemon is left after the search before its resident
/// memory is read, about as long as `idle` takes on the last start.
const SETTLE: Duration = Duration::from_secs(12);

/// How long the scenario's daemon holds a family nobody views (ADR 0205):
/// shorter than a person's five minutes so a start can wait it out, longer
/// than the steps before `real.memory.settled`, which it leaves as they were.
const IDLE: Duration = Duration::from_secs(45);

/// How long past the idle time memory is read: a tick lets go of the
/// families, and freed memory goes back within seconds (ADR 0187).
const RESTED_AFTER: Duration = Duration::from_secs(8);

/// Switches between the two threads viewed last, timed.
const SWITCHES: usize = 4;
/// The most lines of the daemon's log printed for a budget over its limit.
const LOG_LINES: usize = 40;

pub async fn measure(
    silt: &Path,
    root: &Path,
    fixtures: &Path,
    profile: &Profile,
    scale: Scale,
    daemon_memory: Option<u64>,
) -> Result<Vec<(&'static str, Measured)>, Exn<BenchError>> {
    if scale == Scale::Full {
        eprintln!("silt-bench: the real.* limits are set for the ci scale; at the full scale they only track");
    }
    let (data, generated) = generate::cached(fixtures, profile, scale, silt).await?;
    if let Some(bytes) = daemon_memory {
        eprintln!("silt-bench: each measured daemon is held to {:.1} GiB, page cache included", gib(bytes));
    }
    let picks = Picks::of(profile, &generated)?;
    eprintln!(
        "silt-bench: {} threads, {} deltas; opening the small ({} deltas), typical ({}), heaviest ({}) and longest ({})",
        generated.threads.len(),
        generated.deltas,
        picks.small.deltas,
        picks.typical.deltas,
        picks.heaviest.deltas,
        picks.longest.deltas,
    );
    let mut runs: Vec<Run> = Vec::new();
    for start in 0..STARTS {
        let run_root = root.join(format!("start{start}"));
        let mut home = Home::new(silt, &run_root);
        home.env.push(("SILT_FAMILY_IDLE_S", IDLE.as_secs().to_string()));
        copy(&data, &home.data)?;
        let last = start + 1 == STARTS;
        runs.push(one_start(&home, &picks, last, daemon_memory).await?);
        // The last copy stays for `--keep` to look into.
        if !last {
            fs::remove_dir_all(&run_root).or_raise(|| BenchError("cannot remove a copy of the store".into()))?;
        }
    }

    let mut measured: Vec<(&'static str, Measured)> = Vec::new();
    let mut names: Vec<&'static str> = runs.iter().flat_map(|run| run.times.keys().copied()).collect();
    names.sort_unstable();
    names.dedup();
    // A start whose daemon was killed measured only what came before.
    for name in names {
        let times: Vec<Duration> = runs.iter().filter_map(|run| run.times.get(name).copied()).collect();
        if let Some(median) = budgets::median(times) {
            measured.push((name, Measured::Time(median)));
        }
    }
    for name in [REAL_MEMORY, REAL_MEMORY_HEAVIEST, REAL_MEMORY_PEAK, REAL_MEMORY_SETTLED, REAL_MEMORY_RESTED] {
        let mut bytes: Vec<u64> = runs.iter().filter_map(|run| run.bytes.get(name).copied()).collect();
        bytes.sort_unstable();
        if let Some(median) = bytes.get(bytes.len() / 2) {
            measured.push((name, Measured::Bytes(*median)));
        }
    }
    for (index, run) in runs.iter().enumerate() {
        if let Some(killed) = &run.killed {
            eprintln!("silt-bench: on start {}, {killed}", index + 1);
        }
    }
    if let Some(share) = runs.iter().find_map(|run| run.idle) {
        measured.push((REAL_IDLE, Measured::CoreShare(share)));
    }
    let home = Home::new(silt, &root.join("upgraded"));
    copy(&data, &home.data)?;
    as_older_builds_left_it(&home.data)?;
    let (searched, peak) = upgraded_start(&home).await?;
    measured.push((REAL_SEARCH_UPGRADED, Measured::Time(searched)));
    measured.push((REAL_MEMORY_UPGRADED, Measured::Bytes(peak)));
    explain_over(&measured, &runs);
    Ok(measured)
}

/// The threads opened, from what was generated.
#[derive(serde::Serialize)]
pub struct Picks {
    pub(super) small: GeneratedThread,
    pub(super) typical: GeneratedThread,
    pub(super) heaviest: GeneratedThread,
    pub(super) longest: GeneratedThread,
    /// Another small thread, whose changes are asked for as the daemon
    /// starts, so the small one's are still unread when they're timed.
    pub(super) starting: GeneratedThread,
}

impl Picks {
    pub fn of(profile: &Profile, generated: &Generated) -> Result<Self, Exn<BenchError>> {
        let distinct = profile.heaviest.distinct();
        let position = |shape| distinct.iter().position(|other| *other == shape).unwrap_or(0);
        let heaviest = generated.threads.first().ok_or_else(|| fail("the generated store has no threads"))?;
        let longest = profile.heaviest.by_stored_bytes.first().map_or(0, position);
        let mut ordinary: Vec<&GeneratedThread> =
            generated.threads[distinct.len()..].iter().filter(|thread| thread.in_project && thread.files > 0).collect();
        if ordinary.len() < 3 {
            ordinary = generated.threads[distinct.len()..].iter().collect();
        }
        ordinary.sort_by_key(|thread| thread.deltas);
        let at = |quantile: f64| {
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss, reason = "an index")]
            let index = ((ordinary.len().saturating_sub(1)) as f64 * quantile).round() as usize;
            ordinary.get(index).map(|thread| (*thread).clone()).ok_or_else(|| fail("the generated store has too few threads"))
        };
        Ok(Self {
            small: at(0.1)?,
            typical: at(0.5)?,
            heaviest: heaviest.clone(),
            longest: generated.threads[longest].clone(),
            starting: at(0.2)?,
        })
    }
}

/// A fresh copy of the generated store's data dir in `to`, for the
/// browser's scenario (`web/e2e/real.spec.ts`), and what it holds: the
/// threads `RealShape` opens, and every family's first thread.
pub async fn store(silt: &Path, fixtures: &Path, profile: &Profile, scale: Scale, to: &Path) -> Result<Value, Exn<BenchError>> {
    let (data, generated) = generate::cached(fixtures, profile, scale, silt).await?;
    let picks = Picks::of(profile, &generated)?;
    copy(&data, to)?;
    Ok(serde_json::json!({ "data": to, "picks": picks, "threads": generated.threads, "deltas": generated.deltas }))
}

/// What one start measured.
#[derive(Default)]
struct Run {
    times: HashMap<&'static str, Duration>,
    bytes: HashMap<&'static str, u64>,
    idle: Option<f64>,
    /// The lines of the daemon's log that say where its time went.
    log: Vec<String>,
    /// What the daemon was asked when it exited unasked, as the kernel
    /// kills it when the machine runs out of memory.
    killed: Option<String>,
}

/// A fresh copy of the generated data dir, its logs left behind.
pub(super) fn copy(data: &Path, to: &Path) -> Result<(), Exn<BenchError>> {
    let failed = || BenchError(format!("cannot copy the generated store to {}", to.display()));
    fs::create_dir_all(to.parent().expect("in the run's dir")).or_raise(failed)?;
    let status = Command::new("cp").args(["-a", "--reflink=auto"]).arg(data).arg(to).status().or_raise(failed)?;
    if !status.success() {
        return Err(fail(format!("cp of {} failed", data.display())));
    }
    let logs = to.join("logs");
    if logs.exists() {
        fs::remove_dir_all(&logs).or_raise(failed)?;
    }
    Ok(())
}

async fn one_start(home: &Home, picks: &Picks, last: bool, memory: Option<u64>) -> Result<Run, Exn<BenchError>> {
    let mut run = Run::default();
    let limited = match memory {
        Some(bytes) => Some(Limited::new(&format!("silt-bench-{}", std::process::id()), bytes)?),
        None => None,
    };
    let start = Instant::now();
    let mut daemon = home.spawn()?;
    if let Some(limited) = &limited {
        limited.add(daemon.pid())?;
    }
    let peak = Peak::watch(daemon.pid());
    let mut step = "starting";
    let asked = ask(home, picks, last, start, &mut daemon, &mut run, &mut step).await;
    let held = peak.stop();
    match asked {
        Ok(()) => {
            run.bytes.insert(REAL_MEMORY_PEAK, peak_resident(daemon.pid()).unwrap_or(held).max(held));
            Daemon::stop(daemon)?;
        }
        Err(error) => match daemon.exited() {
            Some(status) => {
                // At least what it held when last looked at.
                run.bytes.insert(REAL_MEMORY_PEAK, held);
                let by = match (&limited, memory) {
                    (Some(limited), Some(bytes)) if limited.oom_kills() > 0 => {
                        format!(", killed for going over its limit of {:.1} GiB", gib(bytes))
                    }
                    _ => String::new(),
                };
                run.killed =
                    Some(format!("the daemon exited ({status}) while {step}, having held at least {:.1} GiB{by}", gib(held)));
            }
            None => return Err(error),
        },
    }
    run.log = notable(&home.data.join("logs").join("daemon.jsonl"));
    Ok(run)
}

/// Asks what the UI asks, in order, noting in `step` what's being asked.
async fn ask(
    home: &Home,
    picks: &Picks,
    last: bool,
    start: Instant,
    daemon: &mut Daemon,
    run: &mut Run,
    step: &mut &'static str,
) -> Result<(), Exn<BenchError>> {
    daemon.ready()?;
    let url = home.request(&Request::OpenWeb { cwd: None, once: false })?;
    let api = Api::new(url.as_str().ok_or_else(|| fail(format!("the daemon gave no web address: {url}")))?)?;
    let threads: Vec<Value> = {
        let starting = format!("/api/threads/{}/diff/stats", api_id(&picks.starting));
        let (listed, changes) = tokio::join!(api.get("/api/threads"), api.get(&starting));
        let (listed, listed_at) = listed?;
        let (_, changed_at) = changes?;
        run.times.insert(REAL_START_AGENT, listed_at - start);
        run.times.insert(REAL_START_FILES, changed_at - start);
        serde_json::from_value(listed).or_raise(|| BenchError("the thread list doesn't read".into()))?
    };
    for pick in [&picks.small, &picks.typical, &picks.heaviest, &picks.longest] {
        if !threads.iter().any(|thread| thread["id"].as_str() == Some(&api_id(pick))) {
            return Err(fail(format!("the daemon doesn't list thread {}", pick.id)));
        }
    }
    run.bytes.insert(REAL_MEMORY, resident(daemon.pid())?);
    *step = "opening threads";
    // Threads are opened first, while their families are still unread: the
    // search after reads every family.
    for (pick, cold, warm) in [
        (&picks.small, REAL_OPEN_SMALL, Some(REAL_OPEN_SMALL_WARM)),
        (&picks.typical, REAL_OPEN_TYPICAL, Some(REAL_OPEN_TYPICAL_WARM)),
        (&picks.heaviest, REAL_OPEN_HEAVIEST, Some(REAL_OPEN_HEAVIEST_WARM)),
        (&picks.longest, REAL_OPEN_LONGEST, None),
    ] {
        let page = format!("/api/threads/{}/{FIRST_PAGE}", api_id(pick));
        run.times.insert(cold, api.time(&page).await?);
        if let Some(warm) = warm {
            run.times.insert(warm, api.time(&page).await?);
        }
    }
    for (pick, name) in
        [(&picks.small, REAL_CHANGES_SMALL), (&picks.typical, REAL_CHANGES_TYPICAL), (&picks.heaviest, REAL_CHANGES_HEAVIEST)]
    {
        *step = "showing a thread's changes";
        run.times.insert(name, changes(&api, pick).await?);
    }
    run.bytes.insert(REAL_MEMORY_HEAVIEST, resident(daemon.pid())?);
    *step = "listing";
    run.times.insert(REAL_THREADS, api.time("/api/threads").await?);
    run.times.insert(REAL_PROJECTS, api.time("/api/projects").await?);
    run.times.insert(REAL_INBOX, api.time("/api/inbox").await?);
    *step = "searching";
    // The thread list asked once the search is under way waits for nothing
    // the search does (ADR 0176).
    let search = format!("/api/search?q={SEARCHED}");
    let searching = api.time(&search);
    let meanwhile = async {
        tokio::time::sleep(SEARCH_UNDER_WAY).await;
        api.time("/api/threads").await
    };
    let (searched, meanwhile) = tokio::join!(searching, meanwhile);
    run.times.insert(REAL_SEARCH, searched?);
    run.times.insert(REAL_SEARCH_THREADS, meanwhile?);
    if last {
        *step = "idle";
        run.idle = Some(idle(daemon)?);
    } else {
        *step = "settling";
        tokio::time::sleep(SETTLE).await;
    }
    run.bytes.insert(REAL_MEMORY_SETTLED, resident(daemon.pid())?);
    *step = "resting";
    tokio::time::sleep(IDLE + RESTED_AFTER).await;
    run.bytes.insert(REAL_MEMORY_RESTED, resident(daemon.pid())?);
    *step = "reopening";
    run.times
        .insert(REAL_OPEN_HEAVIEST_REOPENED, api.time(&format!("/api/threads/{}/{FIRST_PAGE}", api_id(&picks.heaviest))).await?);
    run.times.insert(REAL_CHANGES_HEAVIEST_REOPENED, changes(&api, &picks.heaviest).await?);
    *step = "switching";
    let pages = [&picks.small, &picks.typical].map(|pick| format!("/api/threads/{}/{FIRST_PAGE}", api_id(pick)));
    for page in &pages {
        api.time(page).await?;
    }
    let mut switches = Vec::with_capacity(SWITCHES);
    for switch in 0..SWITCHES {
        switches.push(api.time(&pages[switch % 2]).await?);
    }
    if let Some(median) = budgets::median(switches) {
        run.times.insert(REAL_SWITCH_RECENT, median);
    }
    Ok(())
}

#[expect(clippy::cast_precision_loss, reason = "a size to show")]
fn gib(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1u32 << 30)
}

fn api_id(thread: &GeneratedThread) -> String {
    thread.id.clone()
}

/// The store as a build before ADR 0191 left it: digests without threads'
/// placings or docs, and search rows without their times or kinds.
fn as_older_builds_left_it(data: &Path) -> Result<(), Exn<BenchError>> {
    let failed = || BenchError("cannot make the store as an older build left it".into());
    let connection = rusqlite::Connection::open(data.join("silt.sqlite")).or_raise(failed)?;
    let digests: Vec<(Vec<u8>, Vec<u8>)> = {
        let mut query = connection.prepare("SELECT family_id, data FROM family_digests").or_raise(failed)?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).or_raise(failed)?;
        rows.collect::<Result<_, _>>().or_raise(failed)?
    };
    for (family, data) in digests {
        let mut digest: Value = serde_json::from_slice(&data).or_raise(failed)?;
        for thread in digest["threads"].as_object_mut().into_iter().flat_map(|threads| threads.values_mut()) {
            if let Some(thread) = thread.as_object_mut() {
                thread.remove("placing");
                thread.remove("edited");
            }
        }
        let data = serde_json::to_vec(&digest).or_raise(failed)?;
        connection.execute("UPDATE family_digests SET data = ?1 WHERE family_id = ?2", (data, family)).or_raise(failed)?;
    }
    connection.execute("UPDATE search_threads SET time_ms = NULL, kind = NULL", ()).or_raise(failed)?;
    Ok(())
}

/// A person's first start after updating: the first search once the
/// agent's side answers, and the daemon's highest memory until it placed
/// what the older digests didn't.
async fn upgraded_start(home: &Home) -> Result<(Duration, u64), Exn<BenchError>> {
    let mut daemon = home.spawn()?;
    daemon.ready()?;
    let url = home.request(&Request::OpenWeb { cwd: None, once: false })?;
    let api = Api::new(url.as_str().ok_or_else(|| fail(format!("the daemon gave no web address: {url}")))?)?;
    api.get("/api/threads").await?;
    let searched = api.time(&format!("/api/search?q={SEARCHED}")).await?;
    let log = home.data.join("logs").join("daemon.jsonl");
    let began = Instant::now();
    while !fs::read_to_string(&log).unwrap_or_default().contains(PLACED) {
        if began.elapsed() > REQUEST_TIMEOUT {
            return Err(fail("the daemon didn't place the older digests' families in time"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let peak = high_water(daemon.pid())?;
    Daemon::stop(daemon)?;
    Ok((searched, peak))
}

/// The daemon's highest resident memory so far.
fn high_water(pid: u32) -> Result<u64, Exn<BenchError>> {
    let status =
        fs::read_to_string(format!("/proc/{pid}/status")).or_raise(|| BenchError("cannot read the daemon's memory".into()))?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        .map(|kib| kib * 1024)
        .ok_or_else(|| fail("the daemon's status has no VmHWM"))
}

/// The Changes tab: the thread's files with their counts, then the first
/// one's diff, as the tab shows it.
async fn changes(api: &Api, thread: &GeneratedThread) -> Result<Duration, Exn<BenchError>> {
    let start = Instant::now();
    let (stats, _) = api.get(&format!("/api/threads/{}/diff/stats", api_id(thread))).await?;
    if let Some(path) = stats["stats"].as_array().and_then(|stats| stats.first()).and_then(|first| first["path"].as_str()) {
        api.get(&format!("/api/threads/{}/diff?path={}", api_id(thread), encode(path))).await?;
    }
    Ok(start.elapsed())
}

pub(super) fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// The web API, as the UI on this machine calls it.
pub(super) struct Api {
    client: reqwest::Client,
    base: String,
    token: String,
}

impl Api {
    pub(super) fn new(url: &str) -> Result<Self, Exn<BenchError>> {
        let (page, token) = url.trim().split_once("#token=").ok_or_else(|| fail(format!("no token in {url}")))?;
        let base = page.split_once("/?").map_or(page.trim_end_matches('/'), |(base, _)| base).to_owned();
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .or_raise(|| BenchError("cannot make an HTTP client".into()))?;
        Ok(Self { client, base, token: token.to_owned() })
    }

    /// The answer to `path`, and when it was read whole.
    pub(super) async fn get(&self, path: &str) -> Result<(Value, Instant), Exn<BenchError>> {
        let failed = || BenchError(format!("the daemon didn't answer {path}"));
        let response = self.client.get(format!("{}{path}", self.base)).bearer_auth(&self.token).send().await.or_raise(failed)?;
        let status = response.status();
        let body = response.bytes().await.or_raise(failed)?;
        let read = Instant::now();
        if !status.is_success() {
            return Err(fail(format!("the daemon refused {path}: {status} {}", String::from_utf8_lossy(&body))));
        }
        let value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        Ok((value, read))
    }

    /// Posts `body` to `path`, returning the answer.
    pub(super) async fn post(&self, path: &str, body: &Value) -> Result<Value, Exn<BenchError>> {
        let failed = || BenchError(format!("the daemon didn't answer {path}"));
        let response =
            self.client.post(format!("{}{path}", self.base)).bearer_auth(&self.token).json(body).send().await.or_raise(failed)?;
        let status = response.status();
        let body = response.bytes().await.or_raise(failed)?;
        if !status.is_success() {
            return Err(fail(format!("the daemon refused {path}: {status} {}", String::from_utf8_lossy(&body))));
        }
        Ok(serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    pub(super) async fn time(&self, path: &str) -> Result<Duration, Exn<BenchError>> {
        let start = Instant::now();
        let (_, read) = self.get(path).await?;
        Ok(read - start)
    }
}

/// The daemon's resident memory.
pub(super) fn resident(pid: u32) -> Result<u64, Exn<BenchError>> {
    status_bytes(pid, "VmRSS:").ok_or_else(|| fail("the daemon's status has no VmRSS"))
}

/// The most the daemon has held resident since it started.
pub(super) fn peak(pid: u32) -> Result<u64, Exn<BenchError>> {
    peak_resident(pid).ok_or_else(|| fail("the daemon's status has no VmHWM"))
}

/// The most resident memory the daemon held since it started, as the
/// kernel counts it.
fn peak_resident(pid: u32) -> Option<u64> {
    status_bytes(pid, "VmHWM:")
}

fn status_bytes(pid: u32, field: &str) -> Option<u64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        .map(|kib| kib * 1024)
}

/// The daemon's peak resident memory, looked at every so often, so that
/// what it held is known even once the kernel killed it.
struct Peak {
    held: Arc<AtomicU64>,
    watching: tokio::task::JoinHandle<()>,
}

impl Peak {
    const EVERY: Duration = Duration::from_millis(100);

    fn watch(pid: u32) -> Self {
        let held = Arc::new(AtomicU64::new(0));
        let seen = Arc::clone(&held);
        let watching = tokio::spawn(async move {
            while let Some(peak) = peak_resident(pid) {
                seen.fetch_max(peak, Ordering::Relaxed);
                tokio::time::sleep(Self::EVERY).await;
            }
        });
        Self { held, watching }
    }

    fn stop(&self) -> u64 {
        self.watching.abort();
        self.held.load(Ordering::Relaxed)
    }
}

/// The lines of the daemon's log that say where a start's time went
/// (ADR 0173): its loads, its first turn, slow turns and what they waited
/// for, and warnings.
pub(super) fn notable(log: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(log) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| {
            let Ok(record) = serde_json::from_str::<Value>(line) else { return false };
            let msg = record["msg"].as_str().unwrap_or_default();
            matches!(record["level"].as_str(), Some("WARN" | "ERROR"))
                || record.get("parts").is_some()
                || msg == "loaded"
                || msg.starts_with("first turn taken")
                || msg.contains("slow")
                || msg.contains("still")
        })
        .map(str::to_owned)
        .collect()
}

/// For each budget measured over its limit on this machine, what the
/// daemon's log said of the starts.
fn explain_over(measured: &[(&'static str, Measured)], runs: &[Run]) {
    let Ok(machine) = Machine::from_env() else { return };
    let over: Vec<&str> = measured
        .iter()
        .filter(|(name, value)| {
            budgets::budget(name).is_some_and(|budget| budgets::verdict(budget.limit(machine), *value) == Verdict::Over)
        })
        .map(|(name, _)| *name)
        .collect();
    if over.is_empty() {
        return;
    }
    eprintln!("silt-bench: over their limits: {}; what the daemon's log said (ADR 0173):", over.join(", "));
    for (index, run) in runs.iter().enumerate() {
        eprintln!("silt-bench: start {}:", index + 1);
        for line in run.log.iter().take(LOG_LINES) {
            eprintln!("  {line}");
        }
        if run.log.len() > LOG_LINES {
            eprintln!("  … and {} more lines", run.log.len() - LOG_LINES);
        }
    }
}
