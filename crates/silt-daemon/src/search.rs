//! Searching every thread (ADR 0032, ADR 0046) without holding the agent's
//! side (ADR 0176), and without reading the threads its hits are in
//! (ADR 0191). The servers and the search index are asked off the core,
//! with each hit's time; docs' and sheets' text and where each hit goes in
//! its thread come from the families' digests, or from the folds of a family
//! held. Only a family whose digest predates them is read from the store,
//! off the core, a window at a time, and its digest keeps what was read.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use silt_agents::Transcripts;
use silt_log::{Delta, Op};
use silt_proto::view::opens_turn;
use silt_store::{SearchHit, Store, StoreError};
use silt_types::{ArtifactId, DeltaId, FamilyId, ThreadId};
use tokio::sync::oneshot;

use crate::core::{Core, CoreError, Event};
use crate::history::entries_of;
use crate::homes::Home;
use crate::protocol::{HistoryEntry, Response, SearchFilters, SearchResult, ThreadSummary};
use crate::remote::Remote;
use crate::transcripts::native_entries;

/// Families one search reads at once, within [`READ_BUDGET_MIB`].
const FAMILIES_AT_ONCE: usize = 4;

/// The megabytes of stored deltas searches read at once: a family larger
/// than this is read alone (#676).
const READ_BUDGET_MIB: u32 = 256;

/// Deltas decoded at once while a family is read for a search.
const READ_WINDOW: usize = 512;

static READING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(READ_BUDGET_MIB as usize);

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

/// When a thread's delta was recorded, and its lamport, which orders a
/// thread's own deltas as its history does: each follows the one before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Moment {
    lamport: u64,
    time_ms: i64,
}

impl Moment {
    fn of(delta: &Delta) -> Self {
        Self { lamport: delta.span.first().lamport.0, time_ms: delta.time_ms }
    }
}

/// A turn's mark, and what came before it: when the last line said or
/// mark was, and the line said, if one came right before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Marked {
    at: Moment,
    after_ms: Option<i64>,
    follows: Option<u64>,
}

/// The last thing a thread said or marked a turn with, so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Last {
    Said(Moment),
    Marked(Moment),
}

/// Where a thread's turns start and where its agent compacted its context,
/// folded from its own conversation in order: what placing a search hit in
/// its turn needs, without its history (ADR 0191).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Placing {
    marks: Vec<Marked>,
    compactions: Vec<Moment>,
    first_ms: Option<i64>,
    last: Option<Last>,
}

impl Placing {
    /// Takes in the thread's next own delta, with the entries its agent's
    /// main session line reads as.
    pub(crate) fn push(&mut self, delta: &Delta, entries: &[silt_agents::Entry]) {
        let at = Moment::of(delta);
        match &delta.op {
            Op::Conv(silt_log::ConvOp::Turn { mark: silt_log::TurnMark::PromptSubmitted, .. }) => {
                let (after_ms, follows) = match self.last {
                    Some(Last::Said(said)) => (Some(said.time_ms), Some(said.lamport)),
                    Some(Last::Marked(marked)) => (Some(marked.time_ms), None),
                    None => (None, None),
                };
                self.marks.push(Marked { at, after_ms, follows });
                self.last = Some(Last::Marked(at));
            }
            Op::Conv(silt_log::ConvOp::Native { .. }) => {
                if entries.iter().any(|entry| matches!(entry, silt_agents::Entry::Compaction { .. })) {
                    self.compactions.push(at);
                }
                self.last = Some(Last::Said(at));
            }
            Op::Conv(_) => {}
            _ => return,
        }
        self.first_ms.get_or_insert(at.time_ms);
    }

    /// The turn a hit is in, counted as `silt diff --turn` counts them, and
    /// whether the agent compacted its context after it: by its delta when
    /// known, else by its time. A prompt starts its turn whichever comes
    /// first, its line or the turn's mark: hooks mark the turn first, ACP
    /// agents after the prompt's line.
    pub(crate) fn place(&self, delta: Option<DeltaId>, at: i64, prompt: bool) -> (Option<usize>, bool) {
        let (started, opened, compacted) = match delta {
            Some(delta) => {
                let lamport = delta.lamport.0;
                (
                    self.marks.iter().filter(|mark| mark.at.lamport < lamport).count(),
                    self.marks.iter().any(|mark| mark.follows == Some(lamport)),
                    self.compactions.iter().any(|compaction| compaction.lamport > lamport),
                )
            }
            None => {
                if self.first_ms.is_none_or(|first| at < first) {
                    return (None, false);
                }
                (
                    self.marks.iter().filter(|mark| mark.at.time_ms <= at).count(),
                    self.marks.iter().any(|mark| mark.after_ms.is_some_and(|after| after <= at) && at < mark.at.time_ms),
                    self.compactions.iter().any(|compaction| compaction.time_ms > at),
                )
            }
        };
        let started = started + usize::from(prompt && opened);
        ((started > 0).then_some(started), compacted)
    }
}

/// Whether any delta writes page data, without which no thread has a doc
/// or a sheet.
fn has_page_data(log: &[Delta]) -> bool {
    log.iter().any(|delta| matches!(delta.op, Op::Page(_)))
}

/// What a search read of a thread from its family's deltas, for a family
/// whose digest doesn't say: where its hits go, and its docs' and sheets'
/// text.
pub(crate) struct ThreadRead {
    placing: Placing,
    edited: Vec<Edited>,
}

/// A thread's placing folded from its own deltas, as its summary's fold
/// folds it.
#[derive(Default)]
struct Folding {
    transcripts: Transcripts,
    placing: Placing,
}

impl Folding {
    fn push(&mut self, delta: &Delta) {
        let entries = native_entries(&mut self.transcripts, delta);
        self.placing.push(delta, &entries);
    }
}

/// The docs and sheets of `threads`, with their text, read from a family's
/// whole log.
fn edited_from_log(log: &[Delta], threads: &[ThreadId]) -> HashMap<ThreadId, Vec<Edited>> {
    let graph = crate::page::graph_of(log);
    threads
        .iter()
        .map(|&thread| {
            let items = silt_log::history_in(log, &graph, thread);
            let edited = edited_in(&entries_of(items), |artifact, kind| match kind {
                "doc" => silt_log::doc_text_in(log, &graph, thread, artifact),
                _ => (0..silt_log::sheet_count_in(log, &graph, thread, artifact))
                    .map(|sheet| silt_proto::edited::sheet_text(&silt_log::sheet_cells_in(log, &graph, thread, artifact, sheet)))
                    .collect::<Vec<_>>()
                    .join("\n"),
            });
            (thread, edited)
        })
        .collect()
}

/// Threads read for searches, each as of the length of its family's log.
/// What's kept of each is small: its turns' marks, compactions, and docs.
#[derive(Default)]
pub(crate) struct Reads(HashMap<ThreadId, (usize, Arc<ThreadRead>)>);

impl Reads {
    fn get(&self, thread: ThreadId, version: usize) -> Option<Arc<ThreadRead>> {
        self.0.get(&thread).filter(|(kept, _)| *kept == version).map(|(_, read)| Arc::clone(read))
    }
}

pub(crate) type SharedReads = Arc<Mutex<Reads>>;

/// What a search reads of a family whose digest doesn't place its hits.
#[derive(Default)]
struct Asking {
    threads: HashSet<ThreadId>,
    times: HashSet<DeltaId>,
}

/// What a search read of a family's threads, at its log's length then, for
/// its digest to keep.
type Written = (FamilyId, usize, Vec<(ThreadId, Arc<ThreadRead>)>);

/// What was read of a family, at `version`, its log's length.
struct FamilyRead {
    version: usize,
    threads: HashMap<ThreadId, ThreadRead>,
    times: HashMap<DeltaId, i64>,
}

/// Reads what's asked of a family from the store off the core: its deltas
/// a window at a time, each folded and dropped, within the bytes searches
/// may read at once. Docs' and sheets' text needs the whole log, read only
/// for a family that has page data.
async fn read_family(store: &Store, family: FamilyId, asking: Asking) -> Result<FamilyRead, StoreError> {
    let size = store.family_size(family).await.unwrap_or(0);
    let permits = u32::try_from((size >> 20).clamp(1, u64::from(READ_BUDGET_MIB))).unwrap_or(READ_BUDGET_MIB);
    let _permit = READING.acquire_many(permits).await.ok();
    let stored = store.stored_deltas(family).await?;
    let read = tokio::task::spawn_blocking(move || {
        let threads: Vec<ThreadId> = asking.threads.into_iter().collect();
        let mut folds: HashMap<ThreadId, Folding> = threads.iter().map(|thread| (*thread, Folding::default())).collect();
        let mut times = HashMap::new();
        let mut paged = false;
        let len = stored.len();
        for from in (0..len).step_by(READ_WINDOW) {
            for delta in stored.decode(from..len.min(from + READ_WINDOW))? {
                paged |= matches!(delta.op, Op::Page(_));
                if asking.times.contains(&delta.span.first()) {
                    times.insert(delta.span.first(), delta.time_ms);
                }
                if let Some(fold) = folds.get_mut(&delta.thread) {
                    fold.push(&delta);
                }
            }
        }
        let mut edited = if paged { edited_from_log(&stored.decode(0..len)?, &threads) } else { HashMap::new() };
        let threads = folds
            .into_iter()
            .map(|(thread, fold)| {
                (thread, ThreadRead { placing: fold.placing, edited: edited.remove(&thread).unwrap_or_default() })
            })
            .collect();
        Ok::<_, StoreError>(FamilyRead { version: len, threads, times })
    })
    .await;
    read.unwrap_or_else(|_| Err(StoreError::Corrupt { what: "a search's read of a family" }))
}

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

/// The hits to show, before the threads they're in are placed.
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
    /// The hits, each timed and placed in its turn: the servers', then docs'
    /// and sheets' newest first, then the index's.
    fn answer(
        self,
        placings: &HashMap<ThreadId, Placing>,
        read: &HashMap<ThreadId, Arc<ThreadRead>>,
        times: &HashMap<DeltaId, i64>,
    ) -> Vec<SearchResult> {
        let Self { query, limit, servers, mut edited, edited_from, indexed, window } = self;
        for thread in edited_from {
            let Some(read) = read.get(&thread) else { continue };
            edited.extend(read.edited.iter().filter_map(|text| Some((thread, text.hit(thread, &query)?))));
        }
        edited.sort_by_key(|(_, hit)| std::cmp::Reverse(hit.time_ms));
        edited.truncate(limit);
        let indexed = indexed.into_iter().map(|(thread, mut hit, delta)| {
            hit.time_ms = hit.time_ms.or_else(|| times.get(&delta).copied());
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
                let placing = thread.and_then(|thread| placings.get(&thread));
                if let (Some(at), Some(placing)) = (hit.time_ms, placing) {
                    (hit.turn, hit.before_compaction) = placing.place(delta, at, opens_turn(&hit.kind));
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

/// Reads the families asked of, as many at once as the bytes searches may
/// read at once allow.
async fn read_families(store: &Store, asking: HashMap<FamilyId, Asking>) -> Vec<(FamilyId, FamilyRead)> {
    futures_util::stream::iter(asking)
        .map(|(family, asking)| async move {
            match read_family(store, family, asking).await {
                Ok(read) => Some((family, read)),
                Err(error) => {
                    tracing::warn!(%error, %family, "could not read a family's deltas to place search hits in it");
                    None
                }
            }
        })
        .buffer_unordered(FAMILIES_AT_ONCE)
        .filter_map(std::future::ready)
        .collect()
        .await
}

/// The times of hits whose index rows were written before rows kept them,
/// each read from its delta alone.
async fn times_of(store: &Store, untimed: HashMap<FamilyId, Vec<DeltaId>>) -> HashMap<DeltaId, i64> {
    let mut times = HashMap::new();
    for (family, ids) in untimed {
        match store.deltas_by_id(family, &ids).await {
            Ok(deltas) => times.extend(deltas.iter().map(|delta| (delta.span.first(), delta.time_ms))),
            Err(error) => tracing::warn!(%error, %family, "could not read when search hits were recorded"),
        }
    }
    times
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
            let _ = events.send(Event::Job(Box::new(move |core| {
                Box::pin(async move {
                    let unscoped = std::mem::replace(&mut core.scope, asked.scope.clone());
                    core.searched(asked, found, reply);
                    core.scope = unscoped;
                })
            })));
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
        let mut placings = HashMap::new();
        let mut read = HashMap::new();
        let mut asking: HashMap<FamilyId, Asking> = HashMap::new();
        {
            let reads = self.search_reads.lock().unwrap_or_else(PoisonError::into_inner);
            let family = |thread: ThreadId| self.threads[&thread].family;
            let kept = |thread: ThreadId| reads.get(thread, self.local_log_len(family(thread)));
            for thread in std::mem::take(&mut plan.edited_from) {
                match kept(thread) {
                    Some(known) => {
                        let hits = known.edited.iter().filter_map(|text| text.hit(thread, &plan.query)).collect::<Vec<_>>();
                        plan.edited.extend(hits.into_iter().map(|hit| (thread, hit)));
                    }
                    None => plan.edited_from.push(thread),
                }
            }
            let unread: HashSet<ThreadId> = plan.edited_from.iter().copied().collect();
            for thread in plan.threads().collect::<HashSet<_>>() {
                match self.placing_of(thread).filter(|_| !unread.contains(&thread)) {
                    Some(placing) => {
                        placings.insert(thread, placing);
                    }
                    None => match kept(thread) {
                        Some(known) => {
                            placings.insert(thread, known.placing.clone());
                            read.insert(thread, known);
                        }
                        None => {
                            asking.entry(family(thread)).or_default().threads.insert(thread);
                        }
                    },
                }
            }
        }
        let mut untimed: HashMap<FamilyId, Vec<DeltaId>> = HashMap::new();
        for (thread, hit, delta) in &plan.indexed {
            if hit.time_ms.is_some() {
                continue;
            }
            let family = self.threads[thread].family;
            match asking.get_mut(&family) {
                Some(asked) => {
                    asked.times.insert(*delta);
                }
                None => untimed.entry(family).or_default().push(*delta),
            }
        }
        let store = self.store.clone();
        let reads = Arc::clone(&self.search_reads);
        let events = self.events.clone();
        tokio::spawn(async move {
            let began = Instant::now();
            let families = asking.len();
            let (families_read, mut times) = tokio::join!(read_families(&store, asking), times_of(&store, untimed));
            let took = began.elapsed();
            if took >= SLOW_SEARCH {
                tracing::info!(families, ms = took.as_millis(), "a search took a while to read the families its hits are in");
            }
            let mut written = Vec::new();
            {
                let mut kept = reads.lock().unwrap_or_else(PoisonError::into_inner);
                for (family, family_read) in families_read {
                    times.extend(family_read.times);
                    let mut threads = Vec::new();
                    for (thread, thread_read) in family_read.threads {
                        let thread_read = Arc::new(thread_read);
                        placings.insert(thread, thread_read.placing.clone());
                        read.insert(thread, Arc::clone(&thread_read));
                        kept.0.insert(thread, (family_read.version, Arc::clone(&thread_read)));
                        threads.push((thread, thread_read));
                    }
                    written.push((family, family_read.version, threads));
                }
            }
            let _ = reply.send(Response::ok(plan.answer(&placings, &read, &times)));
            if !written.is_empty() {
                let _ = events.send(Event::Job(Box::new(move |core| Box::pin(core.digest_reads(written)))));
            }
        });
    }

    /// Where the thread's hits go, from its family's digest, or from what was
    /// folded of its log when the family is held; none for a family neither
    /// says, which is read from the store.
    fn placing_of(&self, thread: ThreadId) -> Option<Placing> {
        let family = self.threads.get(&thread)?.family;
        if let Some(placing) = self.digested(family).and_then(|digest| digest.threads.get(&thread)?.placing.clone()) {
            return Some(placing);
        }
        self.families().is_loaded(&family).then(|| {
            self.folded(family, |folded| folded.threads.get(&thread).map(|fold| fold.placing.clone()).unwrap_or_default())
        })
    }

    /// Keeps in each family's digest what a search read of it, while the
    /// digest still says what the store holds: a digest taken before it held
    /// threads' placings and docs is read once, not at every search.
    async fn digest_reads(&mut self, written: Vec<Written>) {
        for (family, version, threads) in written {
            if self.families().is_loaded(&family) {
                continue;
            }
            let Some(digest) = self.digests.get_mut(&family).filter(|digest| digest.log_len == version) else {
                continue;
            };
            let mut changed = false;
            for (thread, read) in threads {
                let Some(kept) = digest.threads.get_mut(&thread) else { continue };
                if kept.placing.is_none() {
                    kept.placing = Some(read.placing.clone());
                    changed = true;
                }
                if kept.edited.is_none() {
                    kept.edited = Some(read.edited.clone());
                    changed = true;
                }
            }
            if !changed {
                continue;
            }
            let Ok(data) = serde_json::to_vec(&*digest) else { continue };
            let position = self.log.position(family).await.unwrap_or(-1);
            let stored = silt_store::StoredDigest { format: crate::digest::DIGEST_FORMAT, position, data };
            if let Err(error) = self.store.put_digest(family, &stored).await {
                tracing::warn!(%error, %family, "could not keep what a search read in the family's digest");
            }
        }
    }

    /// Adds the index's hits in the threads `keep` keeps, and their docs'
    /// and sheets' hits, or the threads to read them in.
    fn plan_here(&self, plan: &mut Plan, hits: Vec<SearchHit>, keep: impl Fn(ThreadId) -> bool) {
        let shown = |thread: ThreadId| self.threads.contains_key(&thread) && keep(thread) && self.shows(thread);
        for hit in hits.into_iter().filter(|hit| shown(hit.thread)) {
            let result = SearchResult {
                time_ms: hit.time_ms,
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
                rows.push(SearchRow {
                    thread: THREAD,
                    delta: delta.span.first(),
                    kind: "user".into(),
                    body: body.into(),
                    time_ms: at,
                });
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
            // The answer is sent before the job that keeps what was read, which
            // the test after takes itself.
            tokio::select! {
                biased;
                response = &mut answer => break response.expect("answered"),
                Some(event) = inbox.recv() => {
                    if let Event::Job(job) = event {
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
        assert!(core.search_reads.lock().expect("lock").0.is_empty(), "placed from the family's digest: nothing read");
    }

    #[tokio::test]
    async fn a_digest_taken_before_placings_is_read_once_and_keeps_what_was_read() {
        let (data, _repo, store) = two_turns().await;
        let (mut core, mut inbox) = loaded_core(store.clone(), data.path()).await;
        for thread in core.digests.get_mut(&FAMILY).expect("digested").threads.values_mut() {
            (thread.placing, thread.edited) = (None, None);
        }
        let mut found = search(&mut core, &mut inbox, "farewell").await;
        found.sort_by_key(|hit| hit.turn);
        let placed: Vec<_> = found.iter().map(|hit| (hit.turn, hit.time_ms)).collect();
        assert_eq!(placed, [(Some(1), Some(11)), (Some(2), Some(14))], "read from the store off the core: {found:?}");
        assert!(!core.families().is_loaded(&FAMILY));
        // What was read goes into the digest, in a job of the core's own.
        let job = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(Event::Job(job)) = inbox.recv().await {
                    break job;
                }
            }
        })
        .await
        .expect("the digest's job");
        job(&mut core).await;
        let kept = &core.digested(FAMILY).expect("digested").threads[&THREAD];
        assert!(kept.placing.is_some() && kept.edited == Some(Vec::new()), "kept for the next search");
        let stored = store.digests().await.expect("reads");
        assert!(String::from_utf8_lossy(&stored[&FAMILY].data).contains("placing"), "and for the next start");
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
                    if let Event::Job(job) = event {
                        job(&mut core).await;
                    }
                }
            }
        };
        let Response::Ok { data } = response else { panic!("{response:?}") };
        assert_eq!(data, serde_json::json!([]), "the thread is in another workspace than the run's");
        assert!(core.scope.is_none());
    }

    /// A thread's own deltas from `lines`, each a session line or `None` for
    /// a turn's mark, folded as its summary folds them, with each line's delta.
    fn folded(agent: &str, lines: &[Option<&str>]) -> (Placing, Vec<DeltaId>) {
        let session = SessionRef { agent: agent.into(), id: "s".into() };
        let mut family = Family::new();
        let mut fold = Folding::default();
        let mut said = Vec::new();
        for (at, line) in (100..).zip(lines) {
            let op = match line {
                Some(line) => {
                    Op::Conv(ConvOp::Native { session: session.clone(), file: SessionFile::Main, line: (*line).into() })
                }
                None => Op::Conv(ConvOp::Turn { session: session.clone(), mark: TurnMark::PromptSubmitted }),
            };
            let delta = family.delta(ActorId(2), THREAD, Author::User, at, family.thread_head(THREAD), op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            fold.push(&delta);
            if line.is_some() {
                said.push(delta.span.first());
            }
        }
        (fold.placing, said)
    }

    #[test]
    fn a_hit_is_placed_in_its_turn_whether_the_turn_is_marked_before_or_after_its_prompt() {
        let user = |text: &str| format!(r#"{{"type":"user","message":{{"role":"user","content":"{text}"}}}}"#);
        let answer = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}"#;
        let boundary = r#"{"type":"system","subtype":"compact_boundary","content":"Conversation compacted"}"#;
        let (first, second) = (user("first"), user("second"));
        // Hooks mark a turn before its prompt's line.
        let (placing, said) =
            folded("claude", &[None, Some(&first), Some(answer), None, Some(&second), Some(boundary), Some(answer)]);
        let at = |index: usize, prompt: bool| placing.place(Some(said[index]), 0, prompt);
        assert_eq!(at(0, true), (Some(1), true), "the first prompt, before the compaction");
        assert_eq!(at(2, true), (Some(2), true));
        assert_eq!(at(4, false), (Some(2), false), "after the compaction");
        assert_eq!(placing.place(None, 104, true), (Some(2), true), "by its time, the second prompt");
        assert_eq!(placing.place(None, 99, true), (None, false), "before anything was said");

        // ACP agents mark it after.
        let acp = |text: &str| serde_json::json!({"t": "prompt", "text": text}).to_string();
        let (one, two) = (acp("one"), acp("two"));
        let (placing, said) = folded(silt_agents::acp::AGENT, &[Some(&one), None, Some("{}"), Some(&two), None, Some("{}")]);
        assert_eq!(placing.place(Some(said[0]), 0, true), (Some(1), false), "its prompt starts the turn its mark counts");
        assert_eq!(placing.place(Some(said[1]), 0, false), (Some(1), false));
        assert_eq!(placing.place(Some(said[2]), 0, true), (Some(2), false));
        assert_eq!(placing.place(None, 103, true), (Some(2), false), "by its time");
        assert_eq!(placing.place(Some(said[0]), 0, false), (None, false), "not a prompt: before the first turn's mark");
    }

    #[tokio::test]
    async fn a_digest_keeps_a_threads_docs_and_sheets_for_search_to_read() {
        let (data, _repo, store) = two_turns().await;
        let (core, _inbox) = loaded_core(store, data.path()).await;
        let digest = core.digested(FAMILY).expect("digested");
        assert_eq!(digest.threads[&THREAD].edited, Some(Vec::new()), "a family with no page data has no docs or sheets");
        assert!(digest.threads[&THREAD].placing.is_some(), "the digest places the thread's hits");
    }
}
