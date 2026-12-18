//! Each thread's history kept as rows in the store, taken in from its
//! family's stored deltas, so a page reads only the rows it shows and never
//! waits for its family to load (ADR 0214). The rows are a cache: what a
//! hook stores without a daemon is taken in when a page next asks.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use silt_log::{ConvOp, Delta, Op};
use silt_proto::view::opens_turn;
use silt_store::{HistoryBatch, HistoryRewind, HistoryRow, HistoryRowsAsked, HistoryThreadRow, HistoryTurnRow, Store};
use silt_types::{DeltaId, FamilyId, ThreadId};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::core::CoreError;
use crate::history::{PageAsked, RowsReading};
use crate::protocol::{HistoryEntry, HistoryPage, TurnInfo};

/// How the rows are written; rows in another are taken in again.
pub(crate) const ROWS_FORMAT: i64 = 2;

/// Deltas taken in for each write: a stored chunk's worth, so a long
/// family's rows are written as they're read rather than held, and a write
/// holds the store's lock only briefly.
const BATCH: i64 = 1000;

/// What a family's growth waits before it's taken in, so a turn's lines are
/// taken in together.
const GREW_SETTLES: Duration = Duration::from_millis(250);

/// What a start waits before taking in families behind, so it doesn't
/// compete with the start's own reads; a page of a thread without rows is
/// answered as before meanwhile.
const BEHIND_AFTER: Duration = Duration::from_secs(3);

/// A thread of the family being taken in, as its rows have it.
enum Thread {
    Paged(RowsReading),
    /// A fork or a merge reaches past its own deltas: its history is read
    /// whole, as before.
    Unpaged,
}

/// What taking in a run of deltas found: the rows, and the reverts whose
/// targets are looked up in the store before they're written.
#[derive(Default)]
struct Taken {
    entries: Vec<(ThreadId, HistoryRow)>,
    turns: Vec<(ThreadId, HistoryTurnRow)>,
    reverts: Vec<(ThreadId, DeltaId, i64)>,
    changed: HashSet<ThreadId>,
}

/// Takes in the family's delta stored at `seq`.
fn take(threads: &mut HashMap<ThreadId, Thread>, delta: &Delta, seq: i64, taken: &mut Taken) {
    let reaches_past = matches!(delta.op, Op::Fork { .. } | Op::Merge { .. });
    let first = !threads.contains_key(&delta.thread);
    if !first && !reaches_past && !matches!(delta.op, Op::Conv(_)) {
        return;
    }
    let thread = threads.entry(delta.thread).or_insert_with(|| Thread::Paged(RowsReading::new()));
    taken.changed.insert(delta.thread);
    if !reaches_past && !matches!(delta.op, Op::Conv(_)) {
        return;
    }
    if reaches_past {
        *thread = Thread::Unpaged;
        return;
    }
    let Thread::Paged(reading) = thread else {
        return;
    };
    if let Op::Conv(ConvOp::Rewound { to }) = delta.op {
        taken.reverts.push((delta.thread, to, seq));
    }
    let changed = u64::try_from(seq + 1).unwrap_or_default();
    let (entries, turns) = reading.push(delta);
    for (id, entry) in entries {
        let Ok(json) = serde_json::to_vec(&entry) else {
            *thread = Thread::Unpaged;
            return;
        };
        let row = HistoryRow {
            idx: entry.index,
            pos: seq,
            delta: id,
            len: delta.span.len,
            opens: opens_turn(&entry.kind) && entry.side.is_none(),
            task: entry.task.is_some(),
            changed,
            entry: json,
        };
        taken.entries.push((delta.thread, row));
    }
    for turn in turns {
        taken.turns.push((delta.thread, HistoryTurnRow { number: turn.number, entry: turn.entry, prompt: turn.prompt }));
    }
}

/// The threads' rows as they are after `taken`, saying what reading on needs.
fn thread_rows(threads: &mut HashMap<ThreadId, Thread>, changed: &HashSet<ThreadId>) -> Vec<HistoryThreadRow> {
    let mut rows = Vec::with_capacity(changed.len());
    for id in changed {
        let Some(thread) = threads.get_mut(id) else { continue };
        let saved = match &*thread {
            Thread::Paged(reading) => reading.saved().map(|state| (reading.entries(), reading.turns(), state)),
            Thread::Unpaged => None,
        };
        let row = match saved {
            Some((entries, turns, state)) => HistoryThreadRow { thread: *id, paged: true, entries, turns, state: Some(state) },
            None => {
                *thread = Thread::Unpaged;
                HistoryThreadRow { thread: *id, paged: false, entries: 0, turns: 0, state: None }
            }
        };
        rows.push(row);
    }
    rows
}

/// What wakes the writer.
enum Wake {
    Grew(FamilyId),
    Behind(Vec<FamilyId>),
}

/// The daemon's history rows: one writer taking in families' deltas, and the
/// pages read from what it wrote.
#[derive(Clone)]
pub(crate) struct HistoryRows {
    store: Store,
    /// Whether each thread with rows has them whole, as last written.
    paged: Arc<Mutex<HashMap<ThreadId, bool>>>,
    /// Threads a page found without rows, to answer as before once.
    declined: Arc<Mutex<HashSet<ThreadId>>>,
    writing: Arc<Mutex<HashMap<FamilyId, Arc<tokio::sync::Mutex<()>>>>>,
    wake: mpsc::UnboundedSender<Wake>,
}

impl HistoryRows {
    pub(crate) fn start(store: Store) -> Self {
        let (wake, woken) = mpsc::unbounded_channel();
        let rows = Self { store, paged: Arc::default(), declined: Arc::default(), writing: Arc::default(), wake };
        tokio::spawn(rows.clone().write(woken));
        rows
    }

    /// Where a family's growth is told, to take it in.
    pub(crate) fn grew_sender(&self) -> mpsc::UnboundedSender<FamilyId> {
        let (grew, mut heard) = mpsc::unbounded_channel();
        let wake = self.wake.clone();
        tokio::spawn(async move {
            while let Some(family) = heard.recv().await {
                if wake.send(Wake::Grew(family)).is_err() {
                    return;
                }
            }
        });
        grew
    }

    /// Takes in, after anything grown, the families whose rows are behind
    /// their deltas, in the order given.
    pub(crate) fn take_in_behind(&self, families: Vec<FamilyId>) {
        let wake = self.wake.clone();
        tokio::spawn(async move {
            tokio::time::sleep(BEHIND_AFTER).await;
            let _ = wake.send(Wake::Behind(families));
        });
    }

    /// Whether a page of the thread is read from its rows.
    pub(crate) fn pages(&self, thread: ThreadId) -> bool {
        if self.declined.lock().unwrap_or_else(PoisonError::into_inner).remove(&thread) {
            return false;
        }
        self.paged.lock().unwrap_or_else(PoisonError::into_inner).get(&thread).copied().unwrap_or(false)
    }

    /// The thread is answered as before at its next ask: its rows didn't
    /// answer this one.
    pub(crate) fn decline(&self, thread: ThreadId) {
        self.declined.lock().unwrap_or_else(PoisonError::into_inner).insert(thread);
    }

    async fn write(self, mut woken: mpsc::UnboundedReceiver<Wake>) {
        match self.store.history_paged_threads().await {
            Ok(paged) => self.paged.lock().unwrap_or_else(PoisonError::into_inner).extend(paged),
            Err(error) => warn!(%error, "could not read which threads' histories are kept as rows"),
        }
        let mut grew: Vec<FamilyId> = Vec::new();
        let mut behind: VecDeque<FamilyId> = VecDeque::new();
        let mut taken_behind = 0_usize;
        let mut retried: HashSet<FamilyId> = HashSet::new();
        loop {
            while let Ok(wake) = woken.try_recv() {
                match wake {
                    Wake::Grew(family) if !grew.contains(&family) => grew.push(family),
                    Wake::Grew(_) => {}
                    Wake::Behind(families) => behind.extend(families),
                }
            }
            if !grew.is_empty() {
                tokio::time::sleep(GREW_SETTLES).await;
                while let Ok(wake) = woken.try_recv() {
                    match wake {
                        Wake::Grew(family) if !grew.contains(&family) => grew.push(family),
                        Wake::Grew(_) => {}
                        Wake::Behind(families) => behind.extend(families),
                    }
                }
                for family in std::mem::take(&mut grew) {
                    if let Err(error) = self.catch_up(family).await {
                        warn!(%error, %family, "could not keep a thread's history as rows");
                    }
                }
                continue;
            }
            if let Some(family) = behind.pop_front() {
                match self.catch_up(family).await {
                    Ok(took) if took > 0 => taken_behind += 1,
                    Ok(_) => {}
                    Err(error) => {
                        warn!(%error, %family, "could not keep a thread's history as rows");
                        // Once more after the others, as a store busy for
                        // longer than its timeout refuses a write.
                        if retried.insert(family) {
                            behind.push_back(family);
                        }
                    }
                }
                if behind.is_empty() && taken_behind > 0 {
                    info!(families = taken_behind, "threads' histories kept as rows");
                    taken_behind = 0;
                }
                continue;
            }
            match woken.recv().await {
                Some(Wake::Grew(family)) => grew.push(family),
                Some(Wake::Behind(families)) => behind.extend(families),
                None => return,
            }
        }
    }

    fn writer(&self, family: FamilyId) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(self.writing.lock().unwrap_or_else(PoisonError::into_inner).entry(family).or_default())
    }

    /// Takes in what the family stored past its rows, returning how many
    /// deltas that was.
    pub(crate) async fn catch_up(&self, family: FamilyId) -> Result<i64, CoreError> {
        let writer = self.writer(family);
        let _writing = writer.lock().await;
        let mut through = match self.store.history_family(family).await? {
            Some((ROWS_FORMAT, through)) => through,
            Some(_) => {
                self.store.forget_history_rows(family).await?;
                -1
            }
            None => -1,
        };
        let Some(last) = self.store.position(family).await? else {
            return Ok(0);
        };
        if last <= through {
            return Ok(0);
        }
        let from = through;
        let mut threads: HashMap<ThreadId, Thread> = HashMap::new();
        for row in self.store.history_threads(family).await? {
            let thread = match (row.paged, row.state.as_deref()) {
                (true, Some(state)) => {
                    RowsReading::restored(row.entries, row.turns, state).map_or(Thread::Unpaged, Thread::Paged)
                }
                _ => Thread::Unpaged,
            };
            threads.insert(row.thread, thread);
        }
        while through < last {
            let start = through + 1;
            let end = ((start / BATCH + 1) * BATCH).min(last + 1);
            let reader = self.store.delta_reader().clone();
            let read = tokio::task::spawn_blocking(move || {
                let mut taken = Taken::default();
                let mut seq = start;
                for delta in reader.deltas(family, start..end) {
                    take(&mut threads, &delta?, seq, &mut taken);
                    seq += 1;
                }
                Ok::<_, silt_store::StoreError>((threads, taken, seq))
            })
            .await
            .map_err(|error| CoreError::Invalid(format!("taking in a family's history stopped: {error}")))?;
            let (back, mut taken, read_to) = read?;
            threads = back;
            if read_to != end {
                return Err(CoreError::Invalid(format!(
                    "the store holds {} of family {family}'s deltas {start}..{end}",
                    read_to - start
                )));
            }
            let mut rewinds = Vec::new();
            for (thread, to, revert) in std::mem::take(&mut taken.reverts) {
                if let Some(rewind) = self.rewind(family, thread, to, revert).await? {
                    rewinds.push(rewind);
                }
            }
            let batch = HistoryBatch {
                through: end - 1,
                threads: thread_rows(&mut threads, &taken.changed),
                entries: taken.entries,
                turns: taken.turns,
                rewinds,
            };
            self.store.put_history_batch(family, ROWS_FORMAT, &batch).await?;
            let mut paged = self.paged.lock().unwrap_or_else(PoisonError::into_inner);
            for row in &batch.threads {
                paged.insert(row.thread, row.paged);
            }
            drop(paged);
            through = end - 1;
        }
        Ok(through - from)
    }

    /// What the thread's revert stored at `revert` rewound, as
    /// `silt_log::rewound_in` finds it: the thread's own conversation after
    /// `to`, one of its earlier deltas.
    async fn rewind(
        &self,
        family: FamilyId,
        thread: ThreadId,
        to: DeltaId,
        revert: i64,
    ) -> Result<Option<HistoryRewind>, CoreError> {
        let Some(after) = self.store.delta_seq(family, to).await?.filter(|after| *after < revert) else {
            return Ok(None);
        };
        let own = self
            .store
            .deltas_in(family, after..after + 1)
            .await?
            .first()
            .is_some_and(|delta| delta.thread == thread && matches!(delta.op, Op::Conv(_)));
        let changed = u64::try_from(revert + 1).unwrap_or_default();
        Ok(own.then_some(HistoryRewind { thread, after, before: revert, changed }))
    }

    /// A page of the thread's history from its rows, once they've taken in
    /// everything stored; none if they aren't its whole history.
    pub(crate) async fn page(
        &self,
        family: FamilyId,
        thread: ThreadId,
        asked: PageAsked,
    ) -> Result<Option<HistoryPage>, CoreError> {
        self.catch_up(family).await?;
        let Some((_, through)) = self.store.history_family(family).await? else {
            return Ok(None);
        };
        let asked = HistoryRowsAsked {
            offset: asked.offset,
            limit: asked.limit,
            known: asked.known,
            tail: asked.tail,
            before: asked.before,
        };
        let Some(page) = self.store.history_rows_page(thread, asked).await? else {
            self.paged.lock().unwrap_or_else(PoisonError::into_inner).insert(thread, false);
            return Ok(None);
        };
        let read = |rows: Vec<(usize, bool, Vec<u8>)>| -> Result<Vec<HistoryEntry>, CoreError> {
            rows.into_iter()
                .map(|(index, rewound, entry)| {
                    let entry: HistoryEntry = serde_json::from_slice(&entry)
                        .map_err(|error| CoreError::Invalid(format!("a history row doesn't read: {error}")))?;
                    Ok(HistoryEntry { index, rewound, ..entry })
                })
                .collect()
        };
        Ok(Some(HistoryPage {
            thread: thread.to_string(),
            total: page.total,
            entries: read(page.entries)?,
            from: Some(page.from),
            version: Some(usize::try_from(through + 1).unwrap_or_default()),
            tasks: read(page.tasks)?,
        }))
    }

    /// The thread's turns from its rows, as [`Self::page`] reads them.
    pub(crate) async fn turns(&self, family: FamilyId, thread: ThreadId) -> Result<Option<Vec<TurnInfo>>, CoreError> {
        self.catch_up(family).await?;
        let turns = self.store.history_rows_turns(thread).await?;
        Ok(turns.map(|turns| {
            turns.into_iter().map(|turn| TurnInfo { number: turn.number, entry: turn.entry, prompt: turn.prompt }).collect()
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use silt_crdt::{InodeId, InodeKind, Parent, TextOp};
    use silt_log::{Author, Content, Family, SessionFile, SessionRef, TurnMark};
    use silt_types::ActorId;

    use super::*;
    use crate::history::read_whole;

    const THREAD: ThreadId = ThreadId(1);
    const FORK: ThreadId = ThreadId(2);
    const FAMILY: FamilyId = FamilyId(7);

    /// A conversation of `turns` turns, typing into a file between them,
    /// the typing alone filling whole batches, with a revert to the fourth
    /// prompt at the sixth turn and a fork at the end.
    fn talked(turns: usize) -> (Family, Vec<Delta>) {
        let mut family = Family::new();
        let mut stored = Vec::new();
        let session = SessionRef { agent: "claude-code".into(), id: "s".into() };
        let mut write = |family: &mut Family, thread: ThreadId, op: Op| {
            let parents = family.thread_head(thread);
            let delta = family.delta(ActorId(1), thread, Author::User, 0, parents, op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            stored.push(delta);
        };
        let said = |line: serde_json::Value| {
            Op::Conv(ConvOp::Native { session: session.clone(), file: SessionFile::Main, line: line.to_string() })
        };
        let create = Op::Create {
            kind: InodeKind::File,
            parent: Parent::Root,
            name: "a".into(),
            content: Content::Empty,
            executable: false,
        };
        write(&mut family, THREAD, create);
        let inode = InodeId(family.log()[0].span.first());
        let (mut pos, mut prompts) = (0, Vec::new());
        for turn in 0..turns {
            if turn == 5 {
                write(&mut family, THREAD, Op::Conv(ConvOp::Rewound { to: prompts[3] }));
            }
            write(
                &mut family,
                THREAD,
                said(serde_json::json!({"type": "user", "message": {"role": "user", "content": format!("turn {turn}")}})),
            );
            prompts.push(family.log().last().expect("written").span.first());
            write(&mut family, THREAD, Op::Conv(ConvOp::Turn { session: session.clone(), mark: TurnMark::PromptSubmitted }));
            let typing = if turn == 10 { 2_500 } else { 40 };
            for _ in 0..typing {
                write(&mut family, THREAD, Op::Text { inode, op: TextOp::Insert { pos, content: "x".into() } });
                pos += 1;
            }
            let content = serde_json::json!([{"type": "text", "text": format!("typed {typing}")}]);
            write(
                &mut family,
                THREAD,
                said(serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": content}})),
            );
        }
        write(&mut family, FORK, Op::Fork { from: THREAD });
        write(
            &mut family,
            FORK,
            said(serde_json::json!({"type": "user", "message": {"role": "user", "content": "in the fork"}})),
        );
        (family, stored)
    }

    async fn store_with(stored: &[Delta]) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path()).await.expect("opens");
        for thread in [THREAD, FORK] {
            let record = silt_store::ThreadRecord {
                id: thread,
                family: FAMILY,
                repo_root: std::path::PathBuf::new(),
                repo: "example.com/repo".into(),
                created_ms: 1,
                owner: String::new(),
            };
            store.create_thread(&record).await.expect("thread");
        }
        store.append_deltas(FAMILY, stored).await.expect("stores");
        (dir, store)
    }

    fn asked(tail: Option<usize>, known: Option<usize>) -> PageAsked {
        PageAsked { offset: 0, limit: usize::MAX, known, cut: true, tail, before: None }
    }

    #[tokio::test]
    async fn rows_taken_in_over_several_writes_page_as_the_history_read_whole() {
        let (family, stored) = talked(30);
        assert!(stored.len() > 3 * usize::try_from(BATCH).expect("fits"), "several writes, one of typing alone");
        let split = stored.len() - 60;
        let (_dir, store) = store_with(&stored[..split]).await;
        let rows = HistoryRows::start(store.clone());
        assert!(rows.catch_up(FAMILY).await.expect("takes in") > 0);
        store.append_deltas(FAMILY, &stored[split..]).await.expect("stores the rest");

        let whole = read_whole(&family, THREAD);
        let page = rows.page(FAMILY, THREAD, asked(None, None)).await.expect("reads").expect("paged");
        let entries: Vec<HistoryEntry> = whole.entries().iter().map(|(_, entry)| entry.clone()).collect();
        assert_eq!(page.entries, entries, "the rows read on from where they were saved");
        assert!(page.entries.iter().any(|entry| entry.rewound), "what the revert left behind is marked");
        assert_eq!(page.version, Some(stored.len()));
        assert_eq!(page.total, entries.len());
        let turns = rows.turns(FAMILY, THREAD).await.expect("reads").expect("paged");
        assert_eq!(turns, whole.turns());
        assert!(rows.pages(THREAD));
        assert!(!rows.pages(FORK), "a fork reaches past its own deltas");
        assert_eq!(rows.page(FAMILY, FORK, asked(None, None)).await.expect("reads"), None);
    }

    #[tokio::test]
    async fn a_tail_page_starts_at_its_turn_and_carries_what_changed_since_a_version() {
        let (family, stored) = talked(12);
        let (_dir, store) = store_with(&stored).await;
        let rows = HistoryRows::start(store.clone());
        rows.catch_up(FAMILY).await.expect("takes in");
        let whole = read_whole(&family, THREAD);
        let all: Vec<HistoryEntry> = whole.entries().iter().map(|(_, entry)| entry.clone()).collect();

        let tail = rows.page(FAMILY, THREAD, asked(Some(3), None)).await.expect("reads").expect("paged");
        let from = silt_proto::view::tail_from(|at| &all[at], all.len(), 3);
        assert_eq!(tail.from, Some(from));
        assert_eq!(tail.entries, all[from..]);
        assert_eq!(tail.entries[0].kind, "user", "it opens on a prompt");

        // The revert, at the sixth turn, rewound entries before it: a viewer
        // holding the version before it reads from the first of those.
        let revert = stored.iter().position(|delta| matches!(delta.op, Op::Conv(ConvOp::Rewound { .. }))).expect("a revert");
        let since = rows.page(FAMILY, THREAD, asked(Some(3), Some(revert))).await.expect("reads").expect("paged");
        let first_rewound = all.iter().position(|entry| entry.rewound).expect("rewound");
        assert_eq!(since.from, Some(first_rewound));
        let current = rows.page(FAMILY, THREAD, asked(Some(3), Some(stored.len()))).await.expect("reads").expect("paged");
        assert_eq!(current.from, Some(from), "nothing changed since the version it names");
    }

    /// Every thread of the data dir copy `SILT_ROWS_PARITY` names whose rows
    /// are its whole history pages as its history read whole: run by hand
    /// on a real store's copy, as rows are written to it.
    #[tokio::test]
    #[ignore = "reads a real store's copy, which SILT_ROWS_PARITY names"]
    async fn rows_page_as_a_real_stores_histories_read_whole() {
        let Some(data) = std::env::var_os("SILT_ROWS_PARITY") else {
            return;
        };
        let store = Store::open(std::path::Path::new(&data)).await.expect("opens");
        let rows = HistoryRows::start(store.clone());
        let mut by_family: HashMap<FamilyId, Vec<silt_store::ThreadRecord>> = HashMap::new();
        for record in store.threads().await.expect("threads") {
            by_family.entry(record.family).or_default().push(record);
        }
        let (mut same, mut unpaged, mut no_clone) = (0, 0, 0);
        let mut differ = Vec::new();
        for (family_id, records) in by_family {
            rows.catch_up(family_id).await.expect("takes in");
            let Some(repo) = records.iter().find_map(|record| silt_git::Repo::discover(&record.repo_root).ok()) else {
                no_clone += records.len();
                continue;
            };
            let Ok(crate::load::Loaded::Projected { family, .. }) =
                crate::load::family_unread(&store, family_id, Some(&repo)).await
            else {
                no_clone += records.len();
                continue;
            };
            for record in records {
                let Some(page) = rows.page(family_id, record.id, asked(None, None)).await.expect("reads") else {
                    unpaged += 1;
                    assert!(family.plain_history(record.id).is_none(), "{} reads its own conversation alone", record.id);
                    continue;
                };
                let whole = read_whole(&family, record.id);
                let entries: Vec<HistoryEntry> = whole.entries().iter().map(|(_, entry)| entry.clone()).collect();
                let turns = rows.turns(family_id, record.id).await.expect("reads").expect("paged");
                if page.entries == entries && turns == whole.turns() && page.version == Some(family.log_len()) {
                    same += 1;
                } else {
                    let first = page.entries.iter().zip(&entries).position(|(row, read)| row != read);
                    let stored = store.position(family_id).await.expect("reads");
                    let own = family.plain_history(record.id).map(<[usize]>::len);
                    eprintln!(
                        "{}: log {} stored {stored:?} own {own:?} last row {:?} last read {:?}",
                        record.id,
                        family.log_len(),
                        page.entries.last().map(|entry| (&entry.kind, entry.time_ms)),
                        entries.last().map(|entry| (&entry.kind, entry.time_ms))
                    );
                    differ.push((record.id, page.entries.len(), entries.len(), first));
                }
            }
        }
        eprintln!("same: {same}, unpaged: {unpaged}, without a clone: {no_clone}, differ: {differ:?}");
        assert!(differ.is_empty());
    }

    #[tokio::test]
    async fn a_family_whose_log_is_replaced_is_taken_in_again() {
        let (_, stored) = talked(4);
        let (_dir, store) = store_with(&stored).await;
        let rows = HistoryRows::start(store.clone());
        rows.catch_up(FAMILY).await.expect("takes in");
        let before = rows.page(FAMILY, THREAD, asked(None, None)).await.expect("reads").expect("paged");
        store.replace_deltas(FAMILY, &stored).await.expect("replaces");
        assert_eq!(store.history_family(FAMILY).await.expect("reads"), None, "its rows went with its log");
        let after = rows.page(FAMILY, THREAD, asked(None, None)).await.expect("reads").expect("paged");
        assert_eq!(after.entries, before.entries);
        assert_eq!(store.history_rows_behind().await.expect("counts"), 0);
    }
}
