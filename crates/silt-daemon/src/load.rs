//! Loading one family from the store and nothing else, as a hook capturing
//! without the daemon does (ADR 0018), and saving its snapshots.

use std::sync::Arc;

use silt_git::Repo;
use silt_log::{BaseText, Delta, Family, ReadCovered, ReadFile, SNAPSHOT_FORMAT, is_readable_format, snapshot_files};
use silt_store::{DeltaReader, Snapshot, Store};
use silt_types::{BlobHash, DeltaId, FamilyId, ThreadId};
use tracing::warn;

use crate::core::{CoreError, RepoBases};
use crate::history::RestOf;

/// Deltas recorded since a family's last snapshot before it gets a new one.
pub(crate) const SNAPSHOT_EVERY: usize = 1000;

/// How long a family's log stays the same length before its due snapshot
/// is taken: a large change grows it for seconds on end.
pub(crate) const SNAPSHOT_IDLE: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether a family of `len` deltas, which a resume projected from its
/// deltas when it was `projected` long and has no snapshot here (`covered`
/// 0), leaves its first for later: until it's let go of, the daemon stops,
/// or it has grown as much as a snapshot waits for.
pub(crate) fn first_snapshot_later(covered: usize, projected: Option<usize>, len: usize) -> bool {
    covered == 0 && projected.is_some_and(|projected| len < projected + SNAPSHOT_EVERY)
}

/// A family as the store holds it.
#[derive(Debug)]
pub(crate) enum Loaded {
    /// With how much of its log its stored snapshot covers, and whether
    /// that snapshot is in an older format, to take again.
    Projected { family: Box<Family>, covered: usize, outdated: bool },
    /// No clone was there to supply the git texts it starts from.
    Raw(Vec<Delta>),
}

pub(crate) async fn family(store: &Store, family_id: FamilyId, repo: Option<&Repo>) -> Result<Loaded, CoreError> {
    let deltas = store.deltas(family_id).await?;
    let Some(repo) = repo else {
        return Ok(Loaded::Raw(deltas));
    };
    let snapshot = usable(store, store.snapshot(family_id).await?);
    let outdated = is_outdated(snapshot.as_ref());
    let (family, covered) = replay(snapshot.as_ref(), deltas, &mut RepoBases::new(repo, store.blobs()), Some(file_reader(store)));
    Ok(Loaded::Projected { family: Box::new(family), covered, outdated })
}

/// Reads families' files' states from the store as they're first used.
pub(crate) fn file_reader(store: &Store) -> ReadFile {
    let states = store.file_states().clone();
    Arc::new(move |hashes| states.read_many(hashes))
}

/// How many of the file states a snapshot names are looked up as it's
/// loaded. Each is stored with its snapshot in one transaction, and the
/// sweep keeps every state a snapshot names (ADR 0151), so they're there
/// unless something went wrong. Looking up every one is a random read of the
/// store each, 190,000 for a long family: minutes on Windows (#645). A few,
/// spread over the snapshot, catch states lost wholesale; one lost alone is
/// found as it's read, and the family replayed then (`files_unreadable`).
const STATES_LOOKED_UP: usize = 256;

/// The states of `hashes` to look up: all of a few, else
/// [`STATES_LOOKED_UP`] spread evenly over them.
fn states_to_look_up(hashes: &[BlobHash]) -> Vec<BlobHash> {
    if hashes.len() <= STATES_LOOKED_UP {
        return hashes.to_vec();
    }
    (0..STATES_LOOKED_UP).map(|index| hashes[index * hashes.len() / STATES_LOOKED_UP]).collect()
}

/// The snapshot, if it can be read: in a format this build reads, with
/// the file states it names stored, as far as a look at some says.
fn usable(store: &Store, snapshot: Option<Snapshot>) -> Option<Snapshot> {
    let snapshot = snapshot.filter(|snapshot| is_readable_format(snapshot.format))?;
    match snapshot_files(&snapshot.data, snapshot.format) {
        Ok(hashes) if store.file_states().contains_all(&states_to_look_up(&hashes)) => Some(snapshot),
        Ok(_) => {
            warn!("replaying the family instead of reading its snapshot, whose files aren't all stored");
            None
        }
        Err(error) => {
            warn!(%error, "replaying the family instead of reading its snapshot");
            None
        }
    }
}

/// Whether the snapshot is to be taken again: in an older format, or
/// stored whole, which a history read early reads all of (#815).
fn is_outdated(snapshot: Option<&Snapshot>) -> bool {
    snapshot.is_some_and(|snapshot| snapshot.format != SNAPSHOT_FORMAT || snapshot.parts.is_empty())
}

/// [`family`] that leaves the deltas its snapshot covers unread until
/// something reads the log, which a capture, a page of history and most
/// views don't: decoding them was most of a long family's load. Only the
/// deltas from the last it covers on are read; the rest are read from the
/// store again when needed, rather than held meanwhile, which held a long
/// family's whole store in memory (#650).
pub(crate) async fn family_unread(store: &Store, family_id: FamilyId, repo: Option<&Repo>) -> Result<Loaded, CoreError> {
    family_unread_after(store, family_id, repo, None, &mut Vec::new()).await
}

/// Where a snapshot's rest is among the parts a store keeps of it.
const REST: i64 = 2;

/// Reads `early`'s threads' histories from the snapshot's `rest` and sends
/// them, saying which.
async fn send_early(store: &Store, family_id: FamilyId, rest: RestOf<'_>, early: Early) -> Vec<ThreadId> {
    crate::history::read_early(store, family_id, rest, &early.threads, &early.send).await
}

/// The threads whose histories someone waits for, read before the family
/// they're in is decoded whole, and where they go.
#[derive(Debug)]
pub(crate) struct Early {
    pub(crate) threads: Vec<ThreadId>,
    pub(crate) send: tokio::sync::mpsc::UnboundedSender<crate::history::EarlyRead>,
}

/// Reads `early`'s histories from the family's snapshot's rest, if it's
/// stored apart, on a thread of its own, so the family's load goes on
/// beside it rather than after it. Its answer: the threads sent, or
/// `early` back when there's no rest stored apart to read.
pub(crate) fn read_early_apart(store: &Store, family_id: FamilyId, early: Early) -> Option<ReadingEarly> {
    let store = store.clone();
    let read = move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return Err(early);
        };
        runtime.block_on(async {
            match store.snapshot_part(family_id, REST).await {
                Ok(Some(rest)) => {
                    let rest = RestOf { format: rest.format, covers: rest.covers, data: &rest.data };
                    Ok(send_early(&store, family_id, rest, early).await)
                }
                _ => Err(early),
            }
        })
    };
    std::thread::Builder::new().name("silt-early-history".into()).spawn(read).ok()
}

/// An early read under way: the threads it sent, or what it was to read
/// when there was no rest stored apart to read it from.
pub(crate) type ReadingEarly = std::thread::JoinHandle<Result<Vec<ThreadId>, Early>>;

/// The histories someone waits for: to read, or being read already, as a
/// load that waits behind another's starts them as it's queued (#798).
#[derive(Debug)]
pub(crate) enum EarlyReads {
    Read(Early),
    Reading(ReadingEarly),
}

/// [`family_unread`], sending `early`'s threads' histories as soon as
/// they're read from the snapshot's threads and graph alone (#815), and
/// noting in `sent` which were.
pub(crate) async fn family_unread_after(
    store: &Store,
    family_id: FamilyId,
    repo: Option<&Repo>,
    early: Option<EarlyReads>,
    sent: &mut Vec<ThreadId>,
) -> Result<Loaded, CoreError> {
    let Some(repo) = repo else {
        if let Some(EarlyReads::Reading(reading)) = early
            && let Ok(Ok(read)) = reading.join()
        {
            sent.extend(read);
        }
        return family(store, family_id, None).await;
    };
    let reading = early.and_then(|early| match early {
        EarlyReads::Read(early) => read_early_apart(store, family_id, early),
        EarlyReads::Reading(reading) => Some(reading),
    });
    let snapshot = usable(store, store.snapshot(family_id).await?);
    let stored_apart = snapshot.as_ref().is_some_and(|snapshot| !snapshot.parts.is_empty());
    // Stored whole, it's read from the whole, now that's read.
    let (reading, mut early) = match reading {
        Some(reading) if !stored_apart => match reading.join() {
            Ok(Err(early)) => (None, Some(early)),
            Ok(Ok(read)) => {
                sent.extend(read);
                (None, None)
            }
            Err(_) => (None, None),
        },
        reading => (reading, None),
    };
    if let (Some(snapshot), Some(_)) = (snapshot.as_ref(), early.as_ref())
        && let Some(cut) = silt_log::snapshot_cuts(&snapshot.data).last().copied()
        && let Some(early) = early.take()
    {
        let rest = RestOf { format: snapshot.format, covers: snapshot.covers, data: &snapshot.data[cut..] };
        sent.extend(send_early(store, family_id, rest, early).await);
    }
    let loaded = family_unread_from(store, family_id, repo, snapshot).await;
    if let Some(Ok(Ok(read))) = reading.map(std::thread::JoinHandle::join) {
        sent.extend(read);
    }
    loaded
}

/// The family as its `snapshot`, if any, and the deltas stored say.
async fn family_unread_from(
    store: &Store,
    family_id: FamilyId,
    repo: &Repo,
    snapshot: Option<Snapshot>,
) -> Result<Loaded, CoreError> {
    if let Some(snapshot) = snapshot.as_ref()
        && let Some(loaded) = unread(store, family_id, snapshot, repo).await?
    {
        return Ok(loaded);
    }
    let stored = store.deltas(family_id).await?;
    let outdated = is_outdated(snapshot.as_ref());
    let (family, covered) = replay(snapshot.as_ref(), stored, &mut RepoBases::new(repo, store.blobs()), Some(file_reader(store)));
    Ok(Loaded::Projected { family: Box::new(family), covered, outdated })
}

/// The family `snapshot` was taken of, with the deltas it covers left
/// unread, when they're the first of those stored, every one of them.
async fn unread(store: &Store, family_id: FamilyId, snapshot: &Snapshot, repo: &Repo) -> Result<Option<Loaded>, CoreError> {
    let covered = usize::try_from(snapshot.covers).unwrap_or(usize::MAX);
    let Some(last_covered) = covered.checked_sub(1).and_then(|last| i64::try_from(last).ok()) else {
        return Ok(None);
    };
    let mut after = store.deltas_in(family_id, last_covered..i64::MAX).await?.into_iter();
    let Some(last) = after.next().map(|delta| delta.span.first()) else {
        return Ok(None);
    };
    let read = read_covered(store.delta_reader().clone(), family_id, covered, last);
    let files = Some(file_reader(store));
    let family = match Family::from_snapshot_unread(&snapshot.data, snapshot.format, covered, last, read, files) {
        Ok(family) => Ok(family),
        // Taken before marks were kept: they're found from the deltas a
        // chunk at a time when first needed, rather than keeping the whole
        // log for them, and the snapshot is taken again once they are, as
        // an outdated one is (#710).
        Err(silt_log::SnapshotError::Unmarked) => {
            let marking = store.delta_reader().clone();
            let marks: silt_log::ReadMarks = Arc::new(move || {
                marks_of(&marking, family_id, covered).unwrap_or_else(|error| {
                    warn!(%error, "could not read the stored deltas to find a family's marks");
                    silt_log::Marks::default()
                })
            });
            let read = read_covered(store.delta_reader().clone(), family_id, covered, last);
            Family::from_snapshot_unread_marked(
                &snapshot.data,
                snapshot.format,
                covered,
                last,
                read,
                Some(file_reader(store)),
                marks,
            )
        }
        Err(error) => Err(error),
    };
    let Ok(mut family) = family else {
        return Ok(None);
    };
    apply_stored(&mut family, after.collect(), &mut RepoBases::new(repo, store.blobs()));
    let outdated = is_outdated(Some(snapshot));
    Ok(Some(Loaded::Projected { family: Box::new(family), covered, outdated }))
}

/// The marks of the family's first `covered` stored deltas, streamed a page
/// at a time: a long family's log decoded whole is gigabytes.
fn marks_of(reader: &DeltaReader, family_id: FamilyId, covered: usize) -> Result<silt_log::Marks, CoreError> {
    let mut marks = silt_log::Marks::default();
    let end = i64::try_from(covered).unwrap_or(i64::MAX);
    for delta in reader.deltas(family_id, 0..end) {
        marks.record(&delta?);
    }
    Ok(marks)
}

/// Reads the family's first `covered` stored deltas again from the store,
/// the last of them `last`, as they were when the family was loaded.
pub(crate) fn read_covered(reader: DeltaReader, family_id: FamilyId, covered: usize, last: DeltaId) -> ReadCovered {
    Box::new(move || {
        let end = i64::try_from(covered).unwrap_or(i64::MAX);
        let deltas = reader.read(family_id, 0..end).expect("deltas that were read from the store read again");
        assert_eq!(deltas.last().map(|delta| delta.span.first()), Some(last), "the store holds the deltas the log was read from");
        deltas
    })
}

/// Applies deltas read from the store, skipping those that no longer apply.
/// One lost delta leaves every later one built on it without a parent, so
/// what was skipped is told once, not for each of thousands.
pub(crate) fn apply_stored(family: &mut Family, stored: Vec<Delta>, bases: &mut dyn BaseText) {
    let mut skipped = 0;
    let mut first = None;
    for delta in stored {
        let id = delta.span.first();
        if let Err(error) = family.apply(delta, bases) {
            tracing::debug!(%error, %id, "skipping a delta that no longer applies");
            skipped += 1;
            first.get_or_insert((id, error));
        }
    }
    if let Some((id, error)) = first {
        warn!(skipped, first = %id, %error, "skipping stored deltas that no longer apply");
    }
}

/// Saves the family's projection, its files' new states first; returns how
/// much of its log it covers.
pub(crate) async fn save_snapshot(store: &Store, family_id: FamilyId, family: &mut Family) -> Result<usize, CoreError> {
    let covers = family.log_len();
    let taken = family.snapshot().map_err(CoreError::Encode)?;
    let parts = silt_log::snapshot_cuts(&taken.data);
    let snapshot = Snapshot { format: SNAPSHOT_FORMAT, covers: covers as u64, data: taken.data.clone(), parts };
    let states: Vec<&[u8]> = taken.files.iter().map(|file| file.data.as_slice()).collect();
    store.put_snapshot_with_states(family_id, &snapshot, &states).await?;
    family.snapshot_stored(&taken, file_reader(store));
    Ok(covers)
}

/// A family rebuilt from its stored deltas, starting from `snapshot` when it
/// is a snapshot of them, and how much of its log that snapshot covers.
pub(crate) fn replay(
    snapshot: Option<&Snapshot>,
    mut stored: Vec<Delta>,
    bases: &mut dyn BaseText,
    files: Option<ReadFile>,
) -> (Family, usize) {
    let restored = snapshot.filter(|snapshot| is_readable_format(snapshot.format)).and_then(|snapshot| {
        Family::from_snapshot(&snapshot.data, snapshot.format, &mut stored, files)
            .inspect_err(|error| warn!(%error, "replaying the family instead of reading its snapshot"))
            .ok()
    });
    let mut family = restored.unwrap_or_default();
    let covered = family.log_len();
    apply_stored(&mut family, stored, bases);
    (family, covered)
}

#[cfg(test)]
mod tests {
    /// More deltas than one stored page holds, so the marks are read across pages.
    const MORE_THAN_A_PAGE: usize = 4106;

    use std::collections::HashMap;

    use silt_crdt::{InodeId, InodeKind, Parent, TextOp};
    use silt_log::{Author, Content, FileView, Op};
    use silt_types::{ActorId, ThreadId};

    use silt_log::MemoryFiles;

    use super::*;

    #[test]
    fn a_snapshot_stored_whole_or_in_an_older_format_is_taken_again() {
        let snapshot = |format, parts: Vec<usize>| Snapshot { format, covers: 1, data: b"tree-rest".to_vec(), parts };
        assert!(!is_outdated(Some(&snapshot(SNAPSHOT_FORMAT, vec![4]))));
        assert!(is_outdated(Some(&snapshot(SNAPSHOT_FORMAT, Vec::new()))), "in parts, so its rest is read alone");
        assert!(is_outdated(Some(&snapshot(SNAPSHOT_FORMAT - 1, vec![4]))));
        assert!(!is_outdated(None));
    }

    #[test]
    fn a_resumed_familys_first_snapshot_waits_until_it_has_grown() {
        assert!(first_snapshot_later(0, Some(104_000), 104_001), "the lease's one delta");
        assert!(!first_snapshot_later(0, Some(104_000), 105_000));
        assert!(!first_snapshot_later(0, None, 104_001), "a family not projected by a resume");
        assert!(!first_snapshot_later(104_000, Some(104_000), 104_001), "one with a snapshot here");
    }

    #[test]
    fn a_long_familys_states_are_looked_up_a_few_spread_over_it() {
        let hashes: Vec<BlobHash> = (0..100_000_u32).map(|n| BlobHash(*blake3::hash(&n.to_le_bytes()).as_bytes())).collect();
        let looked_up = states_to_look_up(&hashes);
        assert_eq!(looked_up.len(), STATES_LOOKED_UP);
        assert_eq!(looked_up[0], hashes[0]);
        assert!(looked_up.contains(&hashes[99_609]), "as far as its end, not its first few");
        assert_eq!(states_to_look_up(&hashes[..10]), hashes[..10], "a short family's are all looked up");
    }

    /// A file created and then typed into, one character per delta.
    fn typed(characters: usize) -> Vec<Delta> {
        let thread = ThreadId(1);
        let mut family = Family::new();
        let mut stored = Vec::new();
        let mut write = |family: &mut Family, op: Op| {
            let delta = family.delta(ActorId(1), thread, Author::User, 0, family.thread_head(thread), op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            stored.push(delta);
        };
        let create = Op::Create {
            kind: InodeKind::File,
            parent: Parent::Root,
            name: "a".into(),
            content: Content::Empty,
            executable: false,
        };
        write(&mut family, create);
        let inode = InodeId(family.log()[0].span.first());
        for pos in 0..characters {
            write(&mut family, Op::Text { inode, op: TextOp::Insert { pos, content: "x".into() } });
        }
        stored
    }

    fn text(family: &Family) -> Option<FileView> {
        family.file(InodeId(family.log()[0].span.first()))
    }

    /// The family's snapshot, its files kept in `files`.
    fn snapshot_of(family: &mut Family, files: &MemoryFiles, format: i64, covers: u64) -> Snapshot {
        let taken = family.snapshot().expect("encodes");
        files.store(&taken);
        family.snapshot_stored(&taken, files.reader());
        Snapshot { format, covers, data: taken.data, parts: Vec::new() }
    }

    #[test]
    fn a_family_starts_from_its_snapshot_and_applies_what_came_after() {
        let files = MemoryFiles::default();
        let stored = typed(20);
        let (mut partway, _) = replay(None, stored[..12].to_vec(), &mut HashMap::new(), None);
        let snapshot = snapshot_of(&mut partway, &files, SNAPSHOT_FORMAT, 12);
        let (restored, covered) = replay(Some(&snapshot), stored.clone(), &mut HashMap::new(), Some(files.reader()));
        let (replayed, nothing) = replay(None, stored, &mut HashMap::new(), None);
        assert_eq!((covered, nothing), (12, 0));
        assert_eq!(restored.log(), replayed.log());
        assert_eq!(text(&restored), Some(FileView::Text("x".repeat(20))));
    }

    #[test]
    fn a_snapshot_that_does_not_fit_is_replayed_instead() {
        let files = MemoryFiles::default();
        let stored = typed(3);
        let (mut other, _) = replay(None, typed(5), &mut HashMap::new(), None);
        let foreign = snapshot_of(&mut other, &files, SNAPSHOT_FORMAT, 6);
        let (mut partway, _) = replay(None, stored[..2].to_vec(), &mut HashMap::new(), None);
        let later_format = snapshot_of(&mut partway, &files, SNAPSHOT_FORMAT + 1, 2);
        let garbage = Snapshot { format: SNAPSHOT_FORMAT, covers: 2, data: b"not a snapshot".to_vec(), parts: Vec::new() };
        for snapshot in [foreign, later_format, garbage] {
            let (family, covered) = replay(Some(&snapshot), stored.clone(), &mut HashMap::new(), Some(files.reader()));
            assert_eq!(covered, 0);
            assert_eq!(text(&family), Some(FileView::Text("xxx".into())));
        }
    }

    #[tokio::test]
    async fn a_family_loaded_from_its_snapshot_reads_its_log_from_the_store_and_a_history_without_keeping_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path()).await.expect("opens");
        let family_id = FamilyId(7);
        let repo_dir = tempfile::tempdir().expect("temp dir");
        let repo = Repo::init(repo_dir.path()).expect("inits");
        let thread = silt_store::ThreadRecord {
            id: ThreadId(1),
            family: family_id,
            repo_root: repo_dir.path().to_owned(),
            repo: "example.com/repo".into(),
            created_ms: 1,
            owner: String::new(),
        };
        store.create_thread(&thread).await.expect("thread");
        let stored = typed(4);
        store.append_deltas(family_id, &stored).await.expect("stores");
        let (mut family, _) = replay(None, stored.clone(), &mut HashMap::new(), None);
        save_snapshot(&store, family_id, &mut family).await.expect("saves");
        let Loaded::Projected { family, covered, .. } = family_unread(&store, family_id, Some(&repo)).await.expect("loads")
        else {
            panic!("a family with a clone is projected");
        };
        assert_eq!(covered, 5);
        assert!(!family.log_decoded(), "its log is left unread");
        let held = family.held_bytes();
        crate::history::read_whole(&family, ThreadId(1));
        assert!(!family.log_decoded(), "and stays so once a history is read whole");
        assert_eq!(family.held_bytes(), held);
        assert_eq!(family.log(), stored, "read from the store when something reads it");
        assert!(family.held_bytes() > held);
    }

    /// A file typed into between turns of a conversation, the typing alone
    /// filling windows of the log no history reads.
    fn talked_and_typed() -> Vec<Delta> {
        let thread = ThreadId(1);
        let mut family = Family::new();
        let mut stored = Vec::new();
        let mut write = |family: &mut Family, op: Op| {
            let delta = family.delta(ActorId(1), thread, Author::User, 0, family.thread_head(thread), op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            stored.push(delta);
        };
        let session = silt_log::SessionRef { agent: "claude-code".into(), id: "s".into() };
        let said = |line: serde_json::Value| {
            Op::Conv(silt_log::ConvOp::Native {
                session: session.clone(),
                file: silt_log::SessionFile::Main,
                line: line.to_string(),
            })
        };
        let create = Op::Create {
            kind: InodeKind::File,
            parent: Parent::Root,
            name: "a".into(),
            content: Content::Empty,
            executable: false,
        };
        write(&mut family, create);
        let inode = InodeId(family.log()[0].span.first());
        let mut pos = 0;
        let mut prompts = Vec::new();
        for turn in 0..30 {
            if turn == 5 {
                write(&mut family, Op::Conv(silt_log::ConvOp::Rewound { to: prompts[3] }));
            }
            write(
                &mut family,
                said(serde_json::json!({"type": "user", "message": {"role": "user", "content": format!("turn {turn}")}})),
            );
            prompts.push(family.log().last().expect("written").span.first());
            let typing = if turn == 10 { 2_500 } else { 40 };
            for _ in 0..typing {
                write(&mut family, Op::Text { inode, op: TextOp::Insert { pos, content: "x".into() } });
                pos += 1;
            }
            let content = serde_json::json!([{"type": "text", "text": format!("typed {typing}")}]);
            write(
                &mut family,
                said(serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": content}})),
            );
        }
        // A fork of the thread, which says a line of its own.
        let fork = ThreadId(2);
        for op in [
            Op::Fork { from: thread },
            said(serde_json::json!({"type": "user", "message": {"role": "user", "content": "in the fork"}})),
        ] {
            let parents = family.thread_head(if matches!(op, Op::Fork { .. }) { thread } else { fork });
            let delta = family.delta(ActorId(1), fork, Author::User, 0, parents, op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            stored.push(delta);
        }
        stored
    }

    #[tokio::test]
    async fn a_history_read_from_the_store_a_window_at_a_time_reads_as_one_read_whole() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path()).await.expect("opens");
        let family_id = FamilyId(7);
        let repo_dir = tempfile::tempdir().expect("temp dir");
        let repo = Repo::init(repo_dir.path()).expect("inits");
        let thread = silt_store::ThreadRecord {
            id: ThreadId(1),
            family: family_id,
            repo_root: repo_dir.path().to_owned(),
            repo: "example.com/repo".into(),
            created_ms: 1,
            owner: String::new(),
        };
        store.create_thread(&thread).await.expect("thread");
        let stored = talked_and_typed();
        assert!(stored.len() > 3_000, "several windows, one of typing alone");
        let (split, more) = stored.split_at(stored.len() - 30);
        store.append_deltas(family_id, split).await.expect("stores");
        let (mut family, _) = replay(None, split.to_vec(), &mut HashMap::new(), None);
        save_snapshot(&store, family_id, &mut family).await.expect("saves");
        store.append_deltas(family_id, more).await.expect("stores what came after the snapshot");
        let Loaded::Projected { family, .. } = family_unread(&store, family_id, Some(&repo)).await.expect("loads") else {
            panic!("a family with a clone is projected");
        };
        let (whole_family, _) = replay(None, stored.clone(), &mut HashMap::new(), None);
        let whole = crate::history::read_whole(&whole_family, ThreadId(1));
        let read = crate::history::read_from_store(&store, family_id, &family, &[ThreadId(1)]).await.expect("lines up");
        assert!(!family.log_decoded(), "its log is still unread");
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].version(), whole.version());
        assert_eq!(read[0].entries(), whole.entries());
        assert_eq!(read[0].entries().len(), 60);
        assert!(read[0].entries().iter().any(|(_, entry)| entry.rewound), "what the rewind left behind is marked");
        let forked = crate::history::read_from_store(&store, family_id, &family, &[ThreadId(2)]).await.expect("lines up");
        let whole_fork = crate::history::read_whole(&whole_family, ThreadId(2));
        assert_eq!(forked[0].entries(), whole_fork.entries(), "a fork reads its source's history, then its own");
        assert_eq!(forked[0].entries().len(), 61);

        let (split_family, _) = replay(None, split[..split.len() - 500].to_vec(), &mut HashMap::new(), None);
        let kept = crate::history::read_whole(&split_family, ThreadId(1)).to_store_always();
        let mut grown = crate::history::WholeRead::from_store(ThreadId(1), &kept).expect("reads back");
        assert!(family.log_since(grown.version()).is_none(), "kept before the snapshot, so read on from the store");
        assert!(crate::history::read_on_from_store(&store, family_id, &family, &mut grown).await);
        assert_eq!(grown.version(), whole.version());
        assert_eq!(grown.entries(), whole.entries(), "read on as read whole");
        assert!(!family.log_decoded());
    }

    #[tokio::test]
    async fn a_snapshot_taken_before_marks_is_read_without_keeping_the_log() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path()).await.expect("opens");
        let family_id = FamilyId(8);
        let repo_dir = tempfile::tempdir().expect("temp dir");
        let repo = Repo::init(repo_dir.path()).expect("inits");
        let thread = silt_store::ThreadRecord {
            id: ThreadId(1),
            family: family_id,
            repo_root: repo_dir.path().to_owned(),
            repo: "example.com/repo".into(),
            created_ms: 1,
            owner: String::new(),
        };
        store.create_thread(&thread).await.expect("thread");
        let stored = typed(MORE_THAN_A_PAGE);
        store.append_deltas(family_id, &stored).await.expect("stores");
        let (mut family, _) = replay(None, stored.clone(), &mut HashMap::new(), None);
        save_snapshot(&store, family_id, &mut family).await.expect("saves");
        // As format 7 wrote it: the same, without the marks and comments after the rest.
        let mut marks = silt_log::Marks::default();
        for delta in &stored {
            marks.record(delta);
        }
        let saved = store.snapshot(family_id).await.expect("reads").expect("saved");
        let data = silt_log::snapshot_before_labels(&saved.data).expect("re-encodes");
        let comments = postcard::to_allocvec(&Vec::<Delta>::new()).expect("encodes").len();
        let unmarked = data.len() - postcard::to_allocvec(&marks).expect("encodes").len() - comments;
        let before = Snapshot { format: 7, covers: saved.covers, data: data[..unmarked].to_vec(), parts: Vec::new() };
        store.put_snapshot_with_states(family_id, &before, &[]).await.expect("stores");

        let load = || async {
            let Loaded::Projected { family, covered, outdated } =
                family_unread(&store, family_id, Some(&repo)).await.expect("loads")
            else {
                panic!("a family with a clone is projected");
            };
            (family, covered, outdated)
        };
        let thread = ThreadId(1);
        let (loaded, covered, outdated) = load().await;
        assert_eq!((covered, outdated), (stored.len(), true), "read from its snapshot, to take again");
        assert!(!loaded.marks_known(), "its marks are found when first asked for");
        assert_eq!(loaded.thread_marks(thread), family.thread_marks(thread), "found from the store a chunk at a time");
        assert!(!loaded.log_decoded(), "the log is left unread");
        assert_eq!(text(&loaded), Some(FileView::Text("x".repeat(MORE_THAN_A_PAGE))));

        // As a tick finds them, off the turn, and hands them over.
        let (mut loaded, ..) = load().await;
        let (marked, read) = loaded.marks_reader().expect("still to find");
        loaded.give_marks(marked, read());
        assert!(loaded.marks_known() && !loaded.log_decoded());
        assert_eq!(loaded.thread_marks(thread), family.thread_marks(thread));
    }

    #[tokio::test]
    async fn a_family_whose_snapshot_names_a_file_not_stored_is_replayed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path()).await.expect("opens");
        let family_id = FamilyId(7);
        let repo_dir = tempfile::tempdir().expect("temp dir");
        let repo = Repo::init(repo_dir.path()).expect("inits");
        let thread = silt_store::ThreadRecord {
            id: ThreadId(1),
            family: family_id,
            repo_root: repo_dir.path().to_owned(),
            repo: "example.com/repo".into(),
            created_ms: 1,
            owner: String::new(),
        };
        store.create_thread(&thread).await.expect("thread");
        let stored = typed(4);
        store.append_deltas(family_id, &stored).await.expect("stores");
        let (mut family, _) = replay(None, stored.clone(), &mut HashMap::new(), None);
        save_snapshot(&store, family_id, &mut family).await.expect("saves");
        let Loaded::Projected { covered, outdated, .. } = family_unread(&store, family_id, Some(&repo)).await.expect("loads")
        else {
            panic!("a family with a clone is projected");
        };
        assert_eq!((covered, outdated), (5, false), "read from its snapshot");

        let hash = snapshot_files(&store.snapshot(family_id).await.expect("reads").expect("saved").data, SNAPSHOT_FORMAT)
            .expect("reads its index")[0];
        assert_eq!(
            store
                .remove_file_states(&[hash], std::time::SystemTime::now() + std::time::Duration::from_secs(1))
                .await
                .expect("removes"),
            1
        );
        let Loaded::Projected { family, covered, .. } = family_unread(&store, family_id, Some(&repo)).await.expect("loads")
        else {
            panic!("a family with a clone is projected");
        };
        assert_eq!(covered, 0, "replayed");
        assert_eq!(text(&family), Some(FileView::Text("xxxx".into())));
    }
}
