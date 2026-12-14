//! What the scenarios of more than one machine share (ADR 0180): machines
//! made from the real-shaped store or from nothing, signed in to one
//! server, how far each has pushed or pulled, a day's work written into a
//! stopped machine's store, and a live thread whose lines are timed from
//! one machine to another.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use exn::{Exn, ResultExt};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use silt_daemon::protocol::Request;
use silt_log::{Author, ConvOp, Delta, Family, Op, SessionFile, SessionRef};
use silt_store::Store;
use silt_types::ActorId;

use super::daemon::{recorded, session_transcript};
use super::real_shape::{Api, resident};
use super::sync::{Server, clone, git, origin};
use crate::daemon::{Daemon, Home};
use crate::fixtures::small_transcript;
use crate::{BenchError, fail};

/// Deltas held for each family, by its id's bytes.
pub(super) type Counts = HashMap<Vec<u8>, u64>;

/// How long a whole store may take to cross between machines.
pub(super) const SYNC_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const POLL: Duration = Duration::from_millis(25);

/// A machine: its data dir, its clones, and its daemon while it runs.
pub(super) struct Machine {
    pub(super) name: &'static str,
    pub(super) home: Home,
    pub(super) root: PathBuf,
    daemon: Option<Daemon>,
    api: Option<Api>,
}

impl Machine {
    pub(super) fn new(silt: &Path, root: &Path, name: &'static str) -> Self {
        let root = root.join(name);
        Self { name, home: Home::new(silt, &root), root, daemon: None, api: None }
    }

    /// Starts its daemon, returning once it answers its web API.
    pub(super) fn start(&mut self) -> Result<(), Exn<BenchError>> {
        let mut daemon = self.home.spawn()?;
        daemon.ready()?;
        let url = self.home.request(&Request::OpenWeb { cwd: None, once: false })?;
        let url = url.as_str().ok_or_else(|| fail(format!("{} gave no web address: {url}", self.name)))?;
        self.api = Some(Api::new(url)?);
        self.daemon = Some(daemon);
        Ok(())
    }

    pub(super) fn stop(&mut self) -> Result<(), Exn<BenchError>> {
        self.api = None;
        match self.daemon.take() {
            Some(daemon) => daemon.stop(),
            None => Ok(()),
        }
    }

    pub(super) fn api(&self) -> Result<&Api, Exn<BenchError>> {
        self.api.as_ref().ok_or_else(|| fail(format!("{}'s daemon isn't running", self.name)))
    }

    pub(super) fn pid(&self) -> Result<u32, Exn<BenchError>> {
        self.daemon.as_ref().map(Daemon::pid).ok_or_else(|| fail(format!("{}'s daemon isn't running", self.name)))
    }

    pub(super) fn memory(&self) -> Result<u64, Exn<BenchError>> {
        resident(self.pid()?)
    }

    pub(super) fn counts(&self) -> Result<Counts, Exn<BenchError>> {
        local_counts(&self.home.data)
    }

    /// The thread's first page as the UI asks for it.
    pub(super) async fn page(&self, thread: &str) -> Result<Value, Exn<BenchError>> {
        Ok(self.api()?.get(&format!("/api/threads/{thread}/history?tail=50")).await?.0)
    }

    /// How many threads its daemon lists.
    pub(super) async fn listed(&self) -> Result<usize, Exn<BenchError>> {
        let (threads, _) = self.api()?.get("/api/threads").await?;
        Ok(threads.as_array().map_or(0, Vec::len))
    }
}

/// Each family's deltas in a daemon's store, read beside the daemon.
pub(super) fn local_counts(data: &Path) -> Result<Counts, Exn<BenchError>> {
    counts(&data.join("silt.sqlite"))
}

/// Each family's deltas on the server.
pub(super) fn server_counts(server: &Server) -> Result<Counts, Exn<BenchError>> {
    counts(&server.data.join("server.sqlite"))
}

fn counts(database: &Path) -> Result<Counts, Exn<BenchError>> {
    let failed = || BenchError(format!("cannot count the deltas in {}", database.display()));
    if !database.exists() {
        return Ok(Counts::new());
    }
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .or_raise(failed)?;
    connection.busy_timeout(Duration::from_secs(30)).or_raise(failed)?;
    let mut statement = connection.prepare("SELECT family_id, COUNT(*) FROM deltas GROUP BY family_id").or_raise(failed)?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?)))
        .or_raise(failed)?
        .collect::<Result<Vec<_>, _>>()
        .or_raise(failed)?;
    Ok(rows.into_iter().map(|(family, count)| (family, u64::try_from(count).unwrap_or(0))).collect())
}

/// Whether `have` holds at least what `want` holds of every family.
pub(super) fn covers(have: &Counts, want: &Counts) -> bool {
    want.iter().all(|(family, count)| have.get(family).is_some_and(|held| held >= count))
}

pub(super) fn total(counts: &Counts) -> u64 {
    counts.values().sum()
}

/// How long until `check` holds, polled; it fails after `timeout`.
pub(super) async fn until<F, Fut>(what: &str, timeout: Duration, mut check: F) -> Result<Duration, Exn<BenchError>>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool, Exn<BenchError>>>,
{
    let start = Instant::now();
    while start.elapsed() < timeout {
        if check().await? {
            return Ok(start.elapsed());
        }
        tokio::time::sleep(POLL).await;
    }
    Err(fail(format!("{what} didn't happen within {timeout:?}")))
}

/// Polls the server's deltas until they cover `want`.
pub(super) async fn server_holds(server: &Server, want: &Counts) -> Result<Duration, Exn<BenchError>> {
    server_holds_within(server, want, SYNC_TIMEOUT).await
}

/// [`server_holds`], failing after `timeout` with the families it lacks.
pub(super) async fn server_holds_within(server: &Server, want: &Counts, timeout: Duration) -> Result<Duration, Exn<BenchError>> {
    let held = until("the server holding the store", timeout, || async { Ok(covers(&server_counts(server)?, want)) }).await;
    held.map_err(|error| fail(format!("{error}; it lacks {}", short_of(&server_counts(server).unwrap_or_default(), want))))
}

/// Polls `machine`'s store until it covers what the server holds.
pub(super) async fn machine_holds(machine: &Machine, want: &Counts) -> Result<Duration, Exn<BenchError>> {
    let what = format!("{} holding the server's deltas", machine.name);
    let held = until(&what, SYNC_TIMEOUT, || async { Ok(covers(&machine.counts()?, want)) }).await;
    held.map_err(|error| fail(format!("{error}; it lacks {}", short_of(&machine.counts().unwrap_or_default(), want))))
}

/// The families `have` holds fewer deltas of than `want`, as `id held/wanted`.
fn short_of(have: &Counts, want: &Counts) -> String {
    let short: Vec<String> = want
        .iter()
        .filter_map(|(family, count)| {
            let held = have.get(family).copied().unwrap_or(0);
            (held < *count).then(|| format!("{} {held}/{count}", hex(family)))
        })
        .collect();
    format!("{} families: {}", short.len(), short.join(", "))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A clone of the generated project `project` (`p<N>`) for another machine,
/// its origin naming the same project.
pub(super) fn clone_project(generated: &Path, project: &str, to: &Path) -> Result<PathBuf, Exn<BenchError>> {
    let from = generated.join("projects").join(project);
    fs::create_dir_all(to.parent().expect("in the machine's dir")).or_raise(|| BenchError("cannot make a clone's dir".into()))?;
    git(Path::new("/"), &["clone", "-q", "--local", &from.to_string_lossy(), &to.to_string_lossy()])?;
    git(to, &["remote", "set-url", "origin", &format!("https://example.com/bench/{project}.git")])?;
    silt_os::canonicalize(to).or_raise(|| BenchError("cannot resolve a clone".into()))
}

/// The generated project (`p<N>`) each thread is in, from the store.
pub(super) async fn projects_of(data: &Path) -> Result<HashMap<String, String>, Exn<BenchError>> {
    let failed = || BenchError("cannot read the threads' projects".into());
    let store = Store::open(data).await.or_raise(failed)?;
    let threads = store.threads().await.or_raise(failed)?;
    store.close().await;
    Ok(threads
        .into_iter()
        .filter_map(|thread| {
            let name = thread.repo.trim_end_matches(".git").rsplit('/').next()?.to_owned();
            (name.starts_with('p') && name[1..].bytes().all(|byte| byte.is_ascii_digit()) && name.len() > 1)
                .then(|| (thread.id.to_string(), name))
        })
        .collect())
}

/// Writes `lines` more lines of conversation into `thread`'s family in a
/// stopped machine's store, as its agent would have recorded them: most a
/// paragraph, every tenth a tool's result of 8 KiB.
pub(super) async fn grow(data: &Path, thread: &str, lines: usize) -> Result<(), Exn<BenchError>> {
    let failed = || BenchError(format!("cannot grow thread {thread}"));
    let store = Store::open(data).await.or_raise(failed)?;
    let record = store
        .threads()
        .await
        .or_raise(failed)?
        .into_iter()
        .find(|record| record.id.to_string() == thread)
        .ok_or_else(|| fail(format!("no thread {thread} in {}", data.display())))?;
    let mut family = Family::new();
    for delta in store.deltas(record.family).await.or_raise(failed)? {
        family.apply(delta, &mut HashMap::new()).or_raise(failed)?;
    }
    let session = family
        .log()
        .iter()
        .rev()
        .find_map(|delta| match &delta.op {
            Op::Conv(ConvOp::Native { session, .. }) if delta.thread == record.id => Some(session.clone()),
            _ => None,
        })
        .unwrap_or_else(|| SessionRef { agent: silt_agents::claude::AGENT.to_owned(), id: uuid::Uuid::new_v4().to_string() });
    let author = Author::Agent { agent: session.agent.clone(), session: session.id.clone(), tool_use_id: None };
    let actor = ActorId(uuid::Uuid::new_v4().as_u128());
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis())).unwrap_or(0);
    let mut batch: Vec<Delta> = Vec::new();
    for index in 0..lines {
        let line = conversation_line(index);
        let op = Op::Conv(ConvOp::Native { session: session.clone(), file: SessionFile::Main, line });
        let time = now + i64::try_from(index).unwrap_or(0);
        let delta = family.delta(actor, record.id, author.clone(), time, family.thread_head(record.id), op);
        family.apply(delta.clone(), &mut HashMap::new()).or_raise(failed)?;
        batch.push(delta);
        if batch.len() == 5_000 {
            store.append_deltas(record.family, &std::mem::take(&mut batch)).await.or_raise(failed)?;
        }
    }
    store.append_deltas(record.family, &batch).await.or_raise(failed)?;
    store.close().await;
    Ok(())
}

fn conversation_line(index: usize) -> String {
    let text = format!("Step {index}: reading the module, then changing the function it names and running the tests again. ")
        .repeat(if index % 10 == 9 { 80 } else { 6 });
    if index.is_multiple_of(2) {
        json!({ "type": "user", "message": { "role": "user", "content": text } }).to_string()
    } else {
        json!({ "type": "assistant", "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] } })
            .to_string()
    }
}

/// A small thread recorded on `machine` from a transcript its agent keeps
/// writing, so a line it adds can be timed to another machine.
pub(super) struct Live {
    pub(super) thread: String,
    session: String,
    transcript: PathBuf,
    repo: PathBuf,
    probes: usize,
}

/// A thread started on `from` with `silt track`, in a clone of the live
/// thread's origin of its own: how long until `to`, running and caught up,
/// lists it.
pub(super) async fn new_thread(from: &Machine, to: &Machine, root: &Path, probe: usize) -> Result<Duration, Exn<BenchError>> {
    let session = format!("11fe0000-0000-4000-8000-{:012x}", 0x200 + probe);
    let repo = clone(&root.join("live-origin"), &from.root.join(format!("new-{probe}")))?;
    let transcript = session_transcript(&from.home, &repo, &session);
    small_transcript(&transcript, &repo, 3).or_raise(|| BenchError("cannot write the new thread's transcript".into()))?;
    let start = Instant::now();
    let tracked = from.home.silt(&repo, &["track"])?;
    let thread = tracked.split_whitespace().last().ok_or_else(|| fail(format!("no thread in {tracked:?}")))?.to_owned();
    let tracked_in = start.elapsed();
    while start.elapsed() < Duration::from_secs(120) {
        let (threads, _) = to.api()?.get("/api/threads").await?;
        let listed = threads
            .as_array()
            .is_some_and(|threads| threads.iter().any(|listed| listed["id"].as_str().is_some_and(|id| id.ends_with(&thread))));
        if listed {
            let shown = start.elapsed();
            eprintln!(
                "silt-bench: a new thread on {}: tracked in {tracked_in:.1?}, listed on {} after {shown:.1?}",
                from.name, to.name
            );
            return Ok(shown);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Err(fail(format!("{} never listed the thread {thread} started on {}", to.name, from.name)))
}

impl Live {
    pub(super) async fn start(machine: &Machine, root: &Path) -> Result<Self, Exn<BenchError>> {
        const SESSION: &str = "11fe0000-0000-4000-8000-000000000176";
        let origin = origin(&root.join("live-origin"))?;
        let repo = clone(&origin, &machine.root.join("live"))?;
        let transcript = session_transcript(&machine.home, &repo, SESSION);
        small_transcript(&transcript, &repo, 3).or_raise(|| BenchError("cannot write the live transcript".into()))?;
        let length = fs::metadata(&transcript).or_raise(|| BenchError("cannot read the live transcript".into()))?.len();
        let tracked = machine.home.silt(&repo, &["track"])?;
        recorded(&machine.home, SESSION, length).await?;
        let thread = tracked.split_whitespace().last().ok_or_else(|| fail(format!("no thread in {tracked:?}")))?.to_owned();
        Ok(Self { thread, session: SESSION.to_owned(), transcript, repo, probes: 0 })
    }

    /// Adds a line to the transcript and ends the turn as Claude Code
    /// does, returning the text that line says.
    pub(super) fn say(&mut self, machine: &Machine) -> Result<String, Exn<BenchError>> {
        self.probes += 1;
        let text = format!("probe {} of the live turn {:x}", self.probes, uuid::Uuid::new_v4().as_u128());
        let line = json!({
            "parentUuid": null,
            "isSidechain": false,
            "type": "assistant",
            "uuid": uuid::Uuid::new_v4().to_string(),
            "sessionId": self.session,
            "cwd": self.repo,
            "timestamp": "2026-12-12T00:00:00.000Z",
            "message": { "role": "assistant", "type": "message", "content": [{ "type": "text", "text": text }] },
        });
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&self.transcript)
            .or_raise(|| BenchError("cannot open the live transcript".into()))?;
        writeln!(file, "{line}").or_raise(|| BenchError("cannot write the live transcript".into()))?;
        drop(file);
        let input = json!({ "session_id": self.session, "hook_event_name": "Stop" });
        machine.home.request(&Request::Hook { event: "Stop".to_owned(), input })?;
        Ok(text)
    }

    /// How long from a line said on `from` until each of `to` shows it on
    /// the thread's first page.
    pub(super) async fn time(&mut self, from: &Machine, to: &[&Machine]) -> Result<Vec<Duration>, Exn<BenchError>> {
        let text = self.say(from)?;
        let start = Instant::now();
        let mut seen: Vec<Option<Duration>> = vec![None; to.len()];
        while seen.iter().any(Option::is_none) {
            if start.elapsed() > Duration::from_secs(120) {
                return Err(fail(format!(
                    "a live line never reached {}",
                    to[seen.iter().position(Option::is_none).unwrap_or(0)].name
                )));
            }
            for (index, machine) in to.iter().enumerate() {
                if seen[index].is_none() && machine.page(&self.thread).await?.to_string().contains(&text) {
                    seen[index] = Some(start.elapsed());
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(seen.into_iter().flatten().collect())
    }
}

/// The CPU time a process's threads have run.
pub(super) fn cpu(pid: u32) -> Result<Duration, Exn<BenchError>> {
    Ok(Duration::from_nanos(super::cpu_ns(pid)?))
}
