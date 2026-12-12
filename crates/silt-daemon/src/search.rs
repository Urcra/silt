//! Searching every thread (ADR 0032, ADR 0046) without holding the agent's
//! side (ADR 0176). The servers and the search index are asked off the
//! core; docs' and sheets' text comes from the families' digests; and the
//! threads the hits are in are read from the store off the core, to place
//! each hit in its turn, as a server reads a family from its deltas. The
//! core's turns only pick which hits are shown, so a search for a word in
//! most threads never loads every family while everything else the side
//! answers waits.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use silt_log::{Delta, Op};
use silt_proto::view::opens_turn;
use silt_store::{SearchHit, Store};
use silt_types::{ArtifactId, DeltaId, FamilyId, ThreadId};
use tokio::sync::oneshot;

use crate::core::{Core, CoreError, Event};
use crate::history::{Timeline, entries_of, timeline_of};
use crate::homes::Home;
use crate::protocol::{HistoryEntry, Response, SearchFilters, SearchResult, ThreadSummary};
use crate::remote::Remote;

/// At most how many families are read at once, for searches' reads to
/// share the cores with everything else.
const FAMILIES_AT_ONCE: usize = 4;

/// What the families read at once for searches may store between them:
/// each is decoded whole, and takes about what it stores while read, or
/// more. One storing more is read alone (#676).
const READ_BUDGET_BYTES: u64 = 256 << 20;

/// Shared by every search, as typing a query searches again at each word.
static READ_BUDGET: std::sync::LazyLock<silt_store::ReadBudget> =
    std::sync::LazyLock::new(|| silt_store::ReadBudget::new(READ_BUDGET_BYTES));

/// The moments of threads' timelines kept for the searches after, as
/// typing a query searches again at each word: about 32 MiB.
const MOMENTS_KEPT: usize = 1 << 20;

/// A search whose reads take this long is worth a line in the log.
const SLOW_SEARCH: Duration = Duration::from_secs(2);

/// A doc's or a sheet's text as it stands, which the index doesn't hold:
/// it's the sum of every edit rather than any one delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Edited {
    pub(crate) artifact: String,
    pub(crate) kind: String,
    /// When its latest version was made.
    pub(crate) time_ms: i64,
    pub(crate) text: String,
}

impl Edited {
    fn hit(&self, thread: ThreadId, query: &str) -> Option<SearchResult> {
        let snippet = silt_proto::edited::text_hit(&self.text, query)?;
        Some(SearchResult {
            thread: thread.to_string(),
            kind: self.kind.clone(),
            snippet,
            owner: None,
            status: None,
            repo: None,
            time_ms: Some(self.time_ms),
            turn: None,
            before_compaction: false,
            artifact: Some(self.artifact.clone()),
        })
    }
}

/// The docs and sheets among a thread's history `entries`, with their text
/// as `text` of the artifact and its kind gives it.
fn edited_in(entries: &[(DeltaId, HistoryEntry)], text: impl Fn(ArtifactId, &str) -> String) -> Vec<Edited> {
    silt_proto::view::latest_artifacts(entries.iter().map(|(_, entry)| entry))
        .into_iter()
        .filter(|(artifact, _)| matches!(artifact.kind.as_str(), "doc" | "sheet"))
        .filter_map(|(artifact, time_ms)| {
            let id = artifact.id.parse::<ArtifactId>().ok()?;
            Some(Edited { text: text(id, &artifact.kind), artifact: artifact.id, kind: artifact.kind, time_ms })
        })
        .collect()
}

/// Whether any delta writes page data, without which no thread has a doc
/// or a sheet.
fn has_page_data(log: &[Delta]) -> bool {
    log.iter().any(|delta| matches!(delta.op, Op::Page(_)))
}

/// What a search needs of a thread: where its turns and compactions are,
/// and its docs' and sheets' text.
pub(crate) struct ThreadRead {
    timeline: Timeline,
    edited: Arc<Vec<Edited>>,
}

/// The `threads` of a family read from its deltas alone, as a server reads
/// them.
fn read_threads(log: &[Delta], threads: &[ThreadId]) -> Vec<(ThreadId, ThreadRead)> {
    let graph = crate::page::graph_of(log);
    let paged = has_page_data(log);
    threads
        .iter()
        .map(|&thread| {
            let items = silt_log::history_in(log, &graph, thread);
            let edited = if paged {
                edited_in(&entries_of(items.iter().copied()), |artifact, kind| match kind {
                    "doc" => silt_log::doc_text_in(log, &graph, thread, artifact),
                    _ => (0..silt_log::sheet_count_in(log, &graph, thread, artifact))
                        .map(|sheet| {
                            silt_proto::edited::sheet_text(&silt_log::sheet_cells_in(log, &graph, thread, artifact, sheet))
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                })
            } else {
                Vec::new()
            };
            (thread, ThreadRead { timeline: timeline_of(items), edited: Arc::new(edited) })
        })
        .collect()
}

/// Threads read for searches, each as of the length of its family's log,
/// the least recently used let go of first. Their docs' and sheets' text is
/// kept apart and never let go of: it's small, and a thread whose digest
/// lacks it would otherwise be read again at each search.
#[derive(Default)]
pub(crate) struct Reads {
    kept: HashMap<ThreadId, KeptRead>,
    moments: usize,
    edited: HashMap<ThreadId, (usize, Arc<Vec<Edited>>)>,
}

struct KeptRead {
    version: usize,
    read: Arc<ThreadRead>,
    used: Instant,
}

impl Reads {
    fn get(&mut self, thread: ThreadId, version: usize) -> Option<Arc<ThreadRead>> {
        let kept = self.kept.get_mut(&thread).filter(|kept| kept.version == version)?;
        kept.used = Instant::now();
        Some(Arc::clone(&kept.read))
    }

    fn edited(&self, thread: ThreadId, version: usize) -> Option<Arc<Vec<Edited>>> {
        self.edited.get(&thread).filter(|(kept, _)| *kept == version).map(|(_, edited)| Arc::clone(edited))
    }

    fn keep(&mut self, thread: ThreadId, version: usize, read: Arc<ThreadRead>) {
        self.edited.insert(thread, (version, Arc::clone(&read.edited)));
        if let Some(before) = self.kept.remove(&thread) {
            self.moments -= before.read.timeline.len();
        }
        while self.moments + read.timeline.len() > MOMENTS_KEPT {
            let Some(oldest) = self.kept.iter().min_by_key(|(_, kept)| kept.used).map(|(thread, _)| *thread) else {
                break;
            };
            if let Some(dropped) = self.kept.remove(&oldest) {
                self.moments -= dropped.read.timeline.len();
            }
        }
        self.moments += read.timeline.len();
        self.kept.insert(thread, KeptRead { version, read, used: Instant::now() });
    }
}

pub(crate) type SharedReads = Arc<Mutex<Reads>>;

/// What was asked, and the workspace a scoped request may read, which
/// holds only while the request is taken.
struct Asked {
    query: String,
    limit: u32,
    filters: SearchFilters,
    scope: Option<crate::workspaces::Scope>,
}

/// What the servers and the index found.
struct Found {
    /// The servers' hits, if any answered.
    servers: Option<Vec<SearchResult>>,
    here: Vec<SearchHit>,
}

/// Asks every server signed in to, unless there's none and the search is
/// filtered, which this machine answers alone, and the index.
async fn found(store: &Store, remotes: &[Remote], asked: &Asked) -> Result<Found, CoreError> {
    let filtered = !asked.filters.is_empty();
    let request = silt_proto::SearchQuery {
        q: asked.query.clone(),
        repo: asked.filters.repo.clone(),
        author: asked.filters.author.clone(),
        status: asked.filters.status,
        branch: asked.filters.branch.clone(),
        file: asked.filters.file.clone(),
        since: asked.filters.since,
        until: asked.filters.until,
        limit: Some(asked.limit),
    };
    let mut servers: Option<Vec<SearchResult>> = None;
    for remote in remotes {
        match remote.search(&request).await {
            Ok(reply) => servers.get_or_insert_with(Vec::new).extend(reply.hits.into_iter().map(|hit| SearchResult {
                thread: hit.thread.to_string(),
                kind: hit.kind,
                snippet: hit.snippet,
                owner: Some(hit.owner),
                status: Some(hit.status),
                repo: Some(hit.repo),
                time_ms: Some(hit.time_ms),
                turn: None,
                before_compaction: false,
                artifact: hit.artifact,
            })),
            Err(error) if filtered => {
                return Err(CoreError::Invalid(format!("{} could not search: {error}", remote.config.url)));
            }
            Err(error) => tracing::warn!(%error, server = remote.config.url, "server search failed"),
        }
    }
    let here = store.search(&asked.query, asked.limit).await?;
    Ok(Found { servers, here })
}

/// The hits to show, before the threads they're in are read.
#[derive(Default)]
struct Plan {
    query: String,
    limit: usize,
    /// The servers' hits, with the thread here they're in.
    servers: Vec<(Option<ThreadId>, SearchResult)>,
    /// Docs' and sheets' hits known from digests.
    edited: Vec<(ThreadId, SearchResult)>,
    /// Threads whose docs and sheets are read with them.
    edited_from: Vec<ThreadId>,
    /// The index's hits, each with the delta it's in.
    indexed: Vec<(ThreadId, SearchResult, DeltaId)>,
    /// The times a filtered search keeps hits between.
    window: Option<(Option<i64>, Option<i64>)>,
}

impl Plan {
    /// The hits, each placed in its turn when its thread was read: the
    /// servers', then docs' and sheets' newest first, then the index's.
    fn answer(self, reads: &HashMap<ThreadId, Arc<ThreadRead>>) -> Vec<SearchResult> {
        let Self { query, limit, servers, mut edited, edited_from, indexed, window } = self;
        let timeline = |thread: Option<ThreadId>| thread.and_then(|thread| reads.get(&thread)).map(|read| &read.timeline);
        for thread in edited_from {
            let Some(read) = reads.get(&thread) else { continue };
            edited.extend(read.edited.iter().filter_map(|text| Some((thread, text.hit(thread, &query)?))));
        }
        edited.sort_by_key(|(_, hit)| std::cmp::Reverse(hit.time_ms));
        edited.truncate(limit);
        let indexed = indexed.into_iter().map(|(thread, mut hit, delta)| {
            hit.time_ms = timeline(Some(thread)).and_then(|timeline| timeline.time_of(delta));
            (Some(thread), hit, Some(delta))
        });
        let mut hits: Vec<(Option<ThreadId>, SearchResult, Option<DeltaId>)> = servers
            .into_iter()
            .map(|(thread, hit)| (thread, hit, None))
            .chain(edited.into_iter().map(|(thread, hit)| (Some(thread), hit, None)))
            .chain(indexed)
            .collect();
        if let Some((since, until)) = window {
            hits.retain(|(_, hit, _)| {
                let at = hit.time_ms.unwrap_or(0);
                since.is_none_or(|since| at >= since) && until.is_none_or(|until| at <= until)
            });
        }
        hits.into_iter()
            .map(|(thread, mut hit, delta)| {
                if let (Some(at), Some(timeline)) = (hit.time_ms, timeline(thread)) {
                    (hit.turn, hit.before_compaction) = timeline.place(delta, at, opens_turn(&hit.kind));
                }
                hit
            })
            .collect()
    }

    fn threads(&self) -> impl Iterator<Item = ThreadId> + '_ {
        let servers = self.servers.iter().filter_map(|(thread, _)| *thread);
        let edited = self.edited.iter().map(|(thread, _)| *thread);
        let indexed = self.indexed.iter().map(|(thread, _, _)| *thread);
        servers.chain(edited).chain(self.edited_from.iter().copied()).chain(indexed)
    }
}

/// Reads the `threads` of each family from the store, a few families at a
/// time, keeping each in `reads` as of the length of its family's log.
async fn read_families(
    store: &Store,
    reads: &SharedReads,
    families: HashMap<FamilyId, Vec<ThreadId>>,
) -> HashMap<ThreadId, Arc<ThreadRead>> {
    let read = futures_util::stream::iter(families)
        .map(|(family, threads)| async move {
            let size = store.family_size(family).await.unwrap_or_default();
            let _reserved = READ_BUDGET.reserve(size).await;
            let reader = store.delta_reader().clone();
            let decoded = tokio::task::spawn_blocking(move || {
                let log = reader.read(family, 0..i64::MAX)?;
                Ok::<_, silt_store::StoreError>((log.len(), read_threads(&log, &threads)))
            })
            .await;
            match decoded {
                Ok(Ok((version, read))) => read.into_iter().map(|(thread, read)| (thread, version, Arc::new(read))).collect(),
                Ok(Err(error)) => {
                    tracing::warn!(%error, %family, "could not read a family's deltas to place search hits in it");
                    Vec::new()
                }
                Err(_) => Vec::new(),
            }
        })
        .buffer_unordered(FAMILIES_AT_ONCE)
        .collect::<Vec<_>>()
        .await;
    let mut kept = reads.lock().unwrap_or_else(PoisonError::into_inner);
    read.into_iter()
        .flatten()
        .map(|(thread, version, read)| {
            kept.keep(thread, version, Arc::clone(&read));
            (thread, read)
        })
        .collect()
}

impl Core {
    /// Searches every server signed in to, and this machine for the threads
    /// it keeps to itself (ADR 0032). Without a server answering, it
    /// searches this machine alone. Answers `reply` once done; the core
    /// goes on meanwhile.
    pub(crate) fn search(&self, query: String, limit: u32, filters: SearchFilters, reply: oneshot::Sender<Response>) {
        let remotes = self.asked_remotes().unwrap_or_default();
        let asked = Asked { query, limit, filters, scope: self.scope.clone() };
        let store = self.store.clone();
        let events = self.events.clone();
        tokio::spawn(async move {
            let found = found(&store, &remotes, &asked).await;
            let _ = events.send(Event::Job {
                name: "search: place hits",
                job: Box::new(move |core| {
                    Box::pin(async move {
                        let unscoped = std::mem::replace(&mut core.scope, asked.scope.clone());
                        core.searched(asked, found, reply);
                        core.scope = unscoped;
                    })
                }),
            });
        });
    }

    /// Picks the hits to show from what was found, and reads the threads
    /// they're in off the core to answer.
    fn searched(&self, asked: Asked, found: Result<Found, CoreError>, reply: oneshot::Sender<Response>) {
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                let _ = reply.send(Response::failure(&error));
                return;
            }
        };
        let filtered = !asked.filters.is_empty();
        let mut plan = Plan { query: asked.query.clone(), limit: asked.limit as usize, ..Plan::default() };
        match found.servers {
            Some(servers) => {
                // A person's memory is a thread only to sync it (ADR 0137).
                let servers: Vec<SearchResult> = servers
                    .into_iter()
                    .filter(|hit| {
                        let repo =
                            hit.repo.clone().or_else(|| self.local_thread(&hit.thread).map(|(_, record)| record.repo.clone()));
                        !repo.as_deref().is_some_and(silt_types::is_memory)
                    })
                    .collect();
                plan.servers = self
                    .scoped_results(servers)
                    .into_iter()
                    .map(|hit| (self.local_thread(&hit.thread).map(|(thread, _)| thread), hit))
                    .collect();
                if !filtered {
                    let kept_here = |thread: ThreadId| {
                        self.threads.get(&thread).is_some_and(|record| self.homes.get(&record.family) == Some(&Home::Local))
                    };
                    self.plan_here(&mut plan, found.here, kept_here);
                }
            }
            None if filtered => {
                let keep = self.filtered(&asked.filters);
                self.plan_here(&mut plan, found.here, keep);
                plan.window = Some((asked.filters.since, asked.filters.until));
            }
            None => self.plan_here(&mut plan, found.here, |_| true),
        }
        let mut known = HashMap::new();
        let mut to_read: HashMap<FamilyId, Vec<ThreadId>> = HashMap::new();
        {
            let mut reads = self.search_reads.lock().unwrap_or_else(PoisonError::into_inner);
            let version = |thread: ThreadId| self.local_log_len(self.threads[&thread].family);
            let (kept, unread): (Vec<_>, Vec<_>) = std::mem::take(&mut plan.edited_from)
                .into_iter()
                .map(|thread| (thread, reads.edited(thread, version(thread))))
                .partition(|(_, edited)| edited.is_some());
            plan.edited_from = unread.into_iter().map(|(thread, _)| thread).collect();
            for (thread, edited) in kept {
                let hits = edited.iter().flat_map(|edited| edited.iter()).filter_map(|text| text.hit(thread, &plan.query));
                plan.edited.extend(hits.map(|hit| (thread, hit)).collect::<Vec<_>>());
            }
            for thread in plan.threads().collect::<HashSet<_>>() {
                let family = self.threads[&thread].family;
                match reads.get(thread, version(thread)) {
                    Some(read) => {
                        known.insert(thread, read);
                    }
                    None => to_read.entry(family).or_default().push(thread),
                }
            }
        }
        let store = self.store.clone();
        let reads = Arc::clone(&self.search_reads);
        tokio::spawn(async move {
            let began = Instant::now();
            let families = to_read.len();
            known.extend(read_families(&store, &reads, to_read).await);
            let took = began.elapsed();
            if took >= SLOW_SEARCH {
                tracing::info!(families, ms = took.as_millis(), "a search took a while to read the threads its hits are in");
            }
            let _ = reply.send(Response::ok(plan.answer(&known)));
        });
    }

    /// Adds the index's hits in the threads `keep` keeps, and their docs'
    /// and sheets' hits, or the threads to read them in.
    fn plan_here(&self, plan: &mut Plan, hits: Vec<SearchHit>, keep: impl Fn(ThreadId) -> bool) {
        let shown = |thread: ThreadId| self.threads.contains_key(&thread) && keep(thread) && self.shows(thread);
        for hit in hits.into_iter().filter(|hit| shown(hit.thread)) {
            let result = SearchResult {
                time_ms: None,
                thread: hit.thread.to_string(),
                kind: hit.kind,
                snippet: hit.snippet,
                owner: None,
                status: None,
                repo: None,
                turn: None,
                before_compaction: false,
                artifact: None,
            };
            plan.indexed.push((hit.thread, result, hit.delta));
        }
        for (&thread, record) in &self.threads {
            if self.deleted.contains(&thread) || !shown(thread) {
                continue;
            }
            let digested = self.digested(record.family).and_then(|digest| digest.threads.get(&thread)?.edited.as_ref());
            match digested {
                Some(edited) => {
                    plan.edited.extend(edited.iter().filter_map(|text| Some((thread, text.hit(thread, &plan.query)?))))
                }
                None => plan.edited_from.push(thread),
            }
        }
    }

    /// Whether a thread here is searched: not a person's memory (ADR 0137),
    /// and in the workspace this daemon is scoped to, if it is.
    fn shows(&self, thread: ThreadId) -> bool {
        let Some(record) = self.threads.get(&thread) else {
            return false;
        };
        !silt_types::is_memory(&record.repo)
            && self.scope.as_ref().is_none_or(|scope| {
                self.family_workspace(record.family).id == scope.workspace
                    && scope.project.as_deref().is_none_or(|project| project == record.repo)
            })
    }

    fn local_thread(&self, id: &str) -> Option<(ThreadId, &silt_store::ThreadRecord)> {
        let thread = self.find_thread(id).ok()?;
        self.threads.get(&thread).map(|record| (thread, record))
    }

    /// Which threads `filters` keep, worked out from what this machine has
    /// as a server works them out from what it has: no server needed
    /// (ADR 0046). The times are kept once the hits' are known.
    fn filtered(&self, filters: &SearchFilters) -> impl Fn(ThreadId) -> bool + '_ {
        let summaries: HashMap<String, ThreadSummary> =
            self.thread_summaries().into_iter().map(|summary| (summary.id.clone(), summary)).collect();
        let now = crate::core::now_ms();
        let filters = filters.clone();
        move |thread: ThreadId| {
            let Some(summary) = summaries.get(&thread.to_string()) else {
                return false;
            };
            let status = if summary.merged {
                silt_proto::ThreadStatus::Merged
            } else if now - summary.last_ms < silt_proto::ACTIVE_MS {
                silt_proto::ThreadStatus::Active
            } else {
                silt_proto::ThreadStatus::Idle
            };
            filters.repo.as_ref().is_none_or(|repo| summary.repo == *repo)
                && filters.author.as_ref().is_none_or(|author| summary.owner == *author)
                && filters.status.is_none_or(|wanted| status == wanted)
                && filters.branch.as_ref().is_none_or(|branch| {
                    self.commits(thread).iter().any(|commit| commit.branch.as_deref() == Some(branch.as_str()))
                })
                && filters.file.as_ref().is_none_or(|file| !self.changed_under(thread, file).0.is_empty())
        }
    }

    /// The docs and sheets of a thread whose family is held, with their
    /// text, for its digest; none when the family isn't held.
    pub(crate) fn edited_now(&self, family: FamilyId, thread: ThreadId) -> Option<Vec<Edited>> {
        let paged = match self.families().loaded(&family) {
            Some(projected) => projected.threads().any(|(_, state)| state.has_page_data()),
            None => has_page_data(self.families().loaded_raw(&family)?),
        };
        if !paged {
            return Some(Vec::new());
        }
        let entries = self.history_entries(thread);
        Some(edited_in(&entries, |artifact, kind| match kind {
            "doc" => self.doc_text(thread, artifact),
            _ => (0..self.sheet_count(thread, artifact))
                .map(|sheet| silt_proto::edited::sheet_text(&self.sheet_cells(thread, artifact, sheet)))
                .collect::<Vec<_>>()
                .join("\n"),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use silt_log::{Author, ConvOp, Family, SessionFile, SessionRef, TurnMark};
    use silt_store::{SearchRow, ThreadRecord};
    use silt_types::ActorId;
    use tokio::sync::mpsc;

    use super::*;
    use crate::protocol::Request;

    const THREAD: ThreadId = ThreadId(7);
    const FAMILY: FamilyId = FamilyId(9);

    fn line(text: &str) -> Op {
        let session = SessionRef { agent: silt_agents::acp::AGENT.into(), id: "s".into() };
        let line = serde_json::json!({"t": "prompt", "text": text}).to_string();
        Op::Conv(ConvOp::Native { session, file: SessionFile::Main, line })
    }

    fn turn() -> Op {
        let session = SessionRef { agent: silt_agents::acp::AGENT.into(), id: "s".into() };
        Op::Conv(ConvOp::Turn { session, mark: TurnMark::PromptSubmitted })
    }

    /// A store with one thread of two turns, each prompt found by the
    /// index, as a daemon that ran before left it: its family's digest kept.
    async fn two_turns() -> (tempfile::TempDir, tempfile::TempDir, Store) {
        let (data, repo) = (tempfile::tempdir().expect("temp dir"), tempfile::tempdir().expect("temp dir"));
        assert!(Command::new("git").args(["init", "-q"]).current_dir(repo.path()).status().expect("git").success());
        let store = Store::open(data.path()).await.expect("opens");
        let record = ThreadRecord {
            id: THREAD,
            family: FAMILY,
            repo_root: repo.path().to_owned(),
            repo: "example.com/repo".into(),
            created_ms: 1,
            owner: String::new(),
        };
        store.create_thread(&record).await.expect("thread");
        let mut family = Family::new();
        let (mut log, mut rows) = (Vec::new(), Vec::new());
        let ops = [turn(), line("plan the farewell"), line("planned"), turn(), line("say farewell again"), line("said")];
        for (at, op) in (10..).zip(ops) {
            let prompt = matches!(&op, Op::Conv(ConvOp::Native { line, .. }) if line.contains("farewell"));
            let delta = family.delta(ActorId(2), THREAD, Author::User, at, family.thread_head(THREAD), op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            if prompt {
                let body = if at < 13 { "plan the farewell" } else { "say farewell again" };
                rows.push(SearchRow { thread: THREAD, delta: delta.span.first(), kind: "user".into(), body: body.into() });
            }
            log.push(delta);
        }
        store.append_deltas_with(FAMILY, &log, &rows, None).await.expect("appends");
        (data, repo, store)
    }

    async fn loaded_core(store: Store, data: &std::path::Path) -> (Core, mpsc::UnboundedReceiver<Event>) {
        let (events, inbox) = mpsc::unbounded_channel();
        let mut core = Core::load(store, ActorId(1), data, events).await.expect("loads");
        while !core.stale_digests.is_empty() {
            core.take_stale_digest().await;
        }
        (core, inbox)
    }

    /// Asks the core, running the jobs it hands itself until it answers.
    async fn search(core: &mut Core, inbox: &mut mpsc::UnboundedReceiver<Event>, query: &str) -> Vec<SearchResult> {
        let (reply, mut answer) = oneshot::channel();
        let asked = Request::Search { query: query.into(), limit: 50, filters: SearchFilters::default() };
        core.request(asked, reply).await;
        let response = loop {
            tokio::select! {
                response = &mut answer => break response.expect("answered"),
                Some(event) = inbox.recv() => {
                    if let Event::Job { job, .. } = event {
                        job(core).await;
                    }
                }
            }
        };
        match response {
            Response::Ok { data } => serde_json::from_value(data).expect("hits"),
            Response::Error { message } => panic!("{message}"),
        }
    }

    #[tokio::test]
    async fn a_search_places_its_hits_in_their_turns_without_loading_their_family() {
        let (data, _repo, store) = two_turns().await;
        let (mut core, mut inbox) = loaded_core(store, data.path()).await;
        assert!(!core.families().is_loaded(&FAMILY));
        let mut found = search(&mut core, &mut inbox, "farewell").await;
        found.sort_by_key(|hit| hit.turn);
        let placed: Vec<_> = found.iter().map(|hit| (hit.turn, hit.time_ms)).collect();
        assert_eq!(placed, [(Some(1), Some(11)), (Some(2), Some(14))], "{found:?}");
        assert!(
            !core.families().is_loaded(&FAMILY),
            "the hits were placed from the family's deltas read off the core, not by loading it on the agent's side"
        );
        assert_eq!(core.search_reads.lock().expect("lock").kept.len(), 1, "the thread read is kept for the next search");
    }

    #[tokio::test]
    async fn a_scoped_search_keeps_to_its_workspace_after_its_request_is_taken() {
        let (data, _repo, store) = two_turns().await;
        let (mut core, mut inbox) = loaded_core(store, data.path()).await;
        let elsewhere = silt_workspace::WorkspaceId::new("elsewhere").expect("an id");
        // As `Request::Scoped` takes it: scoped while the request is taken,
        // and not once it returned, though the search answers later.
        core.scope = Some(crate::workspaces::Scope { workspace: elsewhere, project: None });
        let (reply, mut answer) = oneshot::channel();
        let asked = Request::Search { query: "farewell".into(), limit: 50, filters: SearchFilters::default() };
        core.request(asked, reply).await;
        core.scope = None;
        let response = loop {
            tokio::select! {
                response = &mut answer => break response.expect("answered"),
                Some(event) = inbox.recv() => {
                    if let Event::Job { job, .. } = event {
                        job(&mut core).await;
                    }
                }
            }
        };
        let Response::Ok { data } = response else { panic!("{response:?}") };
        assert_eq!(data, serde_json::json!([]), "the thread is in another workspace than the run's");
        assert!(core.scope.is_none());
    }

    #[tokio::test]
    async fn a_digest_keeps_a_threads_docs_and_sheets_for_search_to_read() {
        let (data, _repo, store) = two_turns().await;
        let (core, _inbox) = loaded_core(store, data.path()).await;
        let digest = core.digested(FAMILY).expect("digested");
        assert_eq!(digest.threads[&THREAD].edited, Some(Vec::new()), "a family with no page data has no docs or sheets");
        let mut reads = Reads::default();
        let read = Arc::new(ThreadRead { timeline: Timeline::default(), edited: Arc::default() });
        reads.keep(THREAD, 6, Arc::clone(&read));
        assert!(reads.get(THREAD, 6).is_some() && reads.edited(THREAD, 6).is_some());
        assert!(reads.get(THREAD, 7).is_none(), "a read of an older log isn't the thread as it is");
        assert!(reads.edited(THREAD, 7).is_none());
    }
}
