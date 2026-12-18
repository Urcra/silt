//! A family's projection kept between loads, so loading it replays only
//! what was stored since (ADR 0018). The log's deltas aren't in it, as they
//! are stored already; only their ids are, to find them among the stored.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use silt_crdt::{CausalGraph, FileTree, InodeId, Stamp};
use silt_types::{BlobHash, CloudSessionId, DeltaId, DeviceId, Frontier, ThreadId};

use super::{Family, FileState, Files, LazyMarks, Log, Marks, NewFile, ReadCovered, ReadFile, ReadMarks, ThreadState, Turns};
use crate::delta::{Delta, SessionRef};

/// The encoding of [`Family::snapshot`]: the tree, an index of the files'
/// states, stored apart, and the rest (ADR 0116), with content held by
/// reference to a blob or not recorded (ADR 0146), and the threads' marks
/// after the rest (#654), and the comments' deltas after them (#802), with
/// where each turn ended among the marks (#852), the member of a
/// multi-repo project each commit mark is of (ADR 0225), and threads'
/// labels (ADR 0221).
pub const SNAPSHOT_FORMAT: i64 = 12;

/// [`SNAPSHOT_FORMAT`] before threads' labels. Builds with labels but not
/// this format wrote it with them too, so it's read either way (#1017).
const BEFORE_LABELS: i64 = 11;

/// [`BEFORE_LABELS`] before commit marks named their member, whose marks
/// are found again from the log as [`BEFORE_TURN_ENDS`]'s are. Read either
/// way too: builds with labels wrote it with them before members came.
const BEFORE_MEMBERS: i64 = 10;

/// [`SNAPSHOT_FORMAT`] before the turns' ends, whose marks are found again
/// from the log as [`BEFORE_MARKS`]'s are.
const BEFORE_TURN_ENDS: i64 = 9;

/// [`SNAPSHOT_FORMAT`] before the comments' deltas, whose marks are found
/// again as [`BEFORE_TURN_ENDS`]'s are.
const BEFORE_COMMENTS: i64 = 8;

/// [`SNAPSHOT_FORMAT`] before the marks, which are found again from the log
/// when one in it is read.
const BEFORE_MARKS: i64 = 7;

/// About how many bytes a family's projection takes for each delta of its
/// log: its causal graph, threads, turns and files.
const PROJECTED_PER_DELTA: u64 = 512;

/// [`SNAPSHOT_FORMAT`] before its content kinds, which came last so these
/// still decode.
const BEFORE_BLOB_TEXT: i64 = 6;

/// The encoding before files were stored apart: the tree, the files, the
/// rest. Read, and taken again in [`SNAPSHOT_FORMAT`].
const FILES_WITHIN: i64 = 5;

/// Whether a snapshot in `format` can be read; one that can't is replayed.
pub fn is_readable_format(format: i64) -> bool {
    matches!(
        format,
        SNAPSHOT_FORMAT
            | BEFORE_LABELS
            | BEFORE_MEMBERS
            | BEFORE_TURN_ENDS
            | BEFORE_COMMENTS
            | BEFORE_MARKS
            | BEFORE_BLOB_TEXT
            | FILES_WITHIN
    )
}

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    /// A snapshot taken before the marks were kept: they're found from
    /// the log it covers, and handed to
    /// [`Family::from_snapshot_unread_marked`].
    #[error("the snapshot was taken before marks were kept")]
    Unmarked,
    #[error("the snapshot could not be decoded")]
    Decode(#[from] postcard::Error),
    #[error("the stored deltas are not the ones the snapshot was taken of")]
    Mismatch,
    #[error("snapshots in format {0} can't be read")]
    Format(i64),
}

/// A snapshot as [`Family::snapshot`] takes it: its encoding, and the
/// files' states it names that aren't stored yet, to store before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenSnapshot {
    pub data: Vec<u8>,
    pub files: Vec<NewFile>,
}

/// The hashes of the files' states a snapshot names, so a reader can check
/// they're all there before reading it.
pub fn snapshot_files(snapshot: &[u8], format: i64) -> Result<Vec<BlobHash>, SnapshotError> {
    match format {
        SNAPSHOT_FORMAT | BEFORE_LABELS | BEFORE_MEMBERS | BEFORE_TURN_ENDS | BEFORE_COMMENTS | BEFORE_MARKS
        | BEFORE_BLOB_TEXT => {
            let (_, after) = framed(snapshot)?;
            let (index, _) = framed(after)?;
            let index: Vec<(InodeId, BlobHash)> = postcard::from_bytes(index)?;
            Ok(index.into_iter().map(|(_, hash)| hash).collect())
        }
        FILES_WITHIN => Ok(Vec::new()),
        other => Err(SnapshotError::Format(other)),
    }
}

/// Where a snapshot's encoding is cut into its three parts, each after
/// its length but the last: the tree, the files' index and the rest, which
/// a store may keep apart, so the rest is read alone (#815). None for one
/// that doesn't read.
pub fn snapshot_cuts(snapshot: &[u8]) -> Vec<usize> {
    let Ok((_, after)) = framed(snapshot) else {
        return Vec::new();
    };
    let Ok((_, rest)) = framed(after) else {
        return Vec::new();
    };
    let (tree, rest) = (snapshot.len() - after.len(), snapshot.len() - rest.len());
    if rest == snapshot.len() { Vec::new() } else { vec![tree, rest] }
}

/// What a snapshot holds besides the file tree and the files, which are
/// encoded apart so they decode at once on threads of their own (ADR 0034).
#[derive(Serialize)]
struct Written<'a> {
    graph: &'a CausalGraph,
    threads: &'a BTreeMap<ThreadId, ThreadState>,
    turns: &'a HashMap<SessionRef, Turns>,
    session_cwds: &'a HashMap<SessionRef, String>,
    log: &'a [Logged],
    marks: &'a Marks,
    comments: &'a [Delta],
}

/// [`Written`] but its marks and comments, read back: postcard keeps fields
/// in order, so they follow these in [`SNAPSHOT_FORMAT`].
#[derive(Deserialize)]
struct Rest {
    graph: CausalGraph,
    threads: BTreeMap<ThreadId, ThreadState>,
    turns: HashMap<SessionRef, Turns>,
    session_cwds: HashMap<SessionRef, String>,
    log: Vec<Logged>,
}

/// [`Rest`] as formats before [`SNAPSHOT_FORMAT`] wrote it, its threads
/// without labels: postcard names no fields, so a field a struct gains
/// can't be read as defaulted from what was written without it.
#[derive(Deserialize)]
struct RestBeforeLabels {
    graph: CausalGraph,
    threads: BTreeMap<ThreadId, ThreadBeforeLabels>,
    turns: HashMap<SessionRef, Turns>,
    session_cwds: HashMap<SessionRef, String>,
    log: Vec<Logged>,
}

#[derive(Serialize, Deserialize)]
struct ThreadBeforeLabels {
    head: Frontier,
    conversation: Vec<usize>,
    title: Option<String>,
    title_stamp: Option<Stamp>,
    lease: Option<(DeviceId, u64)>,
    forked_from: Option<ThreadId>,
    fork_point: Option<Frontier>,
    cloud: Option<CloudSessionId>,
    merges: Vec<usize>,
    page: Vec<usize>,
}

impl From<ThreadBeforeLabels> for ThreadState {
    fn from(thread: ThreadBeforeLabels) -> Self {
        Self {
            head: thread.head,
            conversation: thread.conversation,
            title: thread.title,
            title_stamp: thread.title_stamp,
            labels: BTreeMap::new(),
            lease: thread.lease,
            forked_from: thread.forked_from,
            fork_point: thread.fork_point,
            cloud: thread.cloud,
            merges: thread.merges,
            page: thread.page,
        }
    }
}

impl From<RestBeforeLabels> for Rest {
    fn from(rest: RestBeforeLabels) -> Self {
        Self {
            graph: rest.graph,
            threads: rest.threads.into_iter().map(|(id, thread)| (id, thread.into())).collect(),
            turns: rest.turns,
            session_cwds: rest.session_cwds,
            log: rest.log,
        }
    }
}

/// `snapshot`, in [`SNAPSHOT_FORMAT`], as builds before labels wrote it:
/// its threads without them, and what follows them as it was. Only for the
/// tests of reading older formats, here and in the crates that store them.
#[doc(hidden)]
pub fn snapshot_before_labels(snapshot: &[u8]) -> Result<Vec<u8>, SnapshotError> {
    #[derive(Serialize)]
    struct Written {
        graph: CausalGraph,
        threads: BTreeMap<ThreadId, ThreadBeforeLabels>,
        turns: HashMap<SessionRef, Turns>,
        session_cwds: HashMap<SessionRef, String>,
        log: Vec<Logged>,
    }
    let (tree, after) = framed(snapshot)?;
    let (index, rest) = framed(after)?;
    let (rest, marked) = postcard::take_from_bytes::<Rest>(rest)?;
    let threads = rest
        .threads
        .into_iter()
        .map(|(id, thread)| {
            let old = ThreadBeforeLabels {
                head: thread.head,
                conversation: thread.conversation,
                title: thread.title,
                title_stamp: thread.title_stamp,
                lease: thread.lease,
                forked_from: thread.forked_from,
                fork_point: thread.fork_point,
                cloud: thread.cloud,
                merges: thread.merges,
                page: thread.page,
            };
            (id, old)
        })
        .collect();
    let written = Written { graph: rest.graph, threads, turns: rest.turns, session_cwds: rest.session_cwds, log: rest.log };
    let mut encoded = Vec::new();
    for part in [tree, index] {
        encoded.extend_from_slice(&(part.len() as u64).to_le_bytes());
        encoded.extend_from_slice(part);
    }
    let mut encoded = postcard::to_extend(&written, encoded)?;
    encoded.extend_from_slice(marked);
    Ok(encoded)
}

/// A snapshot, decoded.
struct Read {
    tree: FileTree,
    files: Files,
    rest: Rest,
    /// None in a format before them.
    marks: Option<Marks>,
}

impl Read {
    /// `snapshot`'s three parts, each after its length: the tree, the
    /// files (or in [`SNAPSHOT_FORMAT`] their index) and the rest.
    fn decode(snapshot: &[u8], format: i64, read: Option<ReadFile>) -> Result<Self, SnapshotError> {
        let (tree, after) = framed(snapshot)?;
        let (files, rest) = framed(after)?;
        let files = match (format, read) {
            (
                SNAPSHOT_FORMAT | BEFORE_LABELS | BEFORE_MEMBERS | BEFORE_TURN_ENDS | BEFORE_COMMENTS | BEFORE_MARKS
                | BEFORE_BLOB_TEXT,
                Some(read),
            ) => Part::Index(files, read),
            (
                SNAPSHOT_FORMAT | BEFORE_LABELS | BEFORE_MEMBERS | BEFORE_TURN_ENDS | BEFORE_COMMENTS | BEFORE_MARKS
                | BEFORE_BLOB_TEXT,
                None,
            ) => {
                return Err(SnapshotError::Format(format));
            }
            (FILES_WITHIN, read) => Part::Within(files, read),
            (other, _) => return Err(SnapshotError::Format(other)),
        };
        let (tree, files, rest) = decode_apart(tree, files, rest, format);
        let (rest, marks) = rest?;
        Ok(Self { tree: tree?, files: files?, rest, marks })
    }

    fn encode(tree: &FileTree, index: &[(InodeId, BlobHash)], rest: &Written<'_>) -> Result<Vec<u8>, postcard::Error> {
        let mut encoded = Vec::new();
        for part in [tree.encode()?, postcard::to_allocvec(index)?] {
            encoded.extend_from_slice(&(part.len() as u64).to_le_bytes());
            encoded.extend_from_slice(&part);
        }
        postcard::to_extend(rest, encoded)
    }
}

/// A snapshot's files: their index, or in [`FILES_WITHIN`] the files.
enum Part<'a> {
    Index(&'a [u8], ReadFile),
    Within(&'a [u8], Option<ReadFile>),
}

impl Part<'_> {
    fn decode(self) -> Decoded<Files> {
        Ok(match self {
            Self::Index(index, read) => Files::stored(postcard::from_bytes(index)?, read),
            Self::Within(files, read) => Files::decoded(postcard::from_bytes::<HashMap<InodeId, FileState>>(files)?, read),
        })
    }
}

type Decoded<T> = Result<T, postcard::Error>;

/// The part at the start of `bytes`, after its length, and what follows it.
fn framed(bytes: &[u8]) -> Result<(&[u8], &[u8]), postcard::Error> {
    let (length, rest) = bytes.split_first_chunk::<8>().ok_or(postcard::Error::DeserializeUnexpectedEnd)?;
    let length = usize::try_from(u64::from_le_bytes(*length)).map_err(|_| postcard::Error::DeserializeBadEncoding)?;
    if rest.len() < length {
        return Err(postcard::Error::DeserializeUnexpectedEnd);
    }
    Ok(rest.split_at(length))
}

type DecodedRest = Decoded<(Rest, Option<Marks>)>;

/// The rest, and the marks after it in a `format` that has them, with the
/// comments' deltas after those in one that has them too.
fn decode_rest(rest: &[u8], format: i64) -> DecodedRest {
    match format {
        SNAPSHOT_FORMAT => decode_marked::<Rest>(rest, false),
        // Read whole, to the end, either way: one read the wrong way rarely is.
        BEFORE_LABELS => decode_marked::<RestBeforeLabels>(rest, true).or_else(|_| decode_marked::<Rest>(rest, true)),
        // Marks without the turns' ends or commits' members, found again with them.
        BEFORE_MEMBERS => decode_unmarked::<RestBeforeLabels>(rest).or_else(|_| decode_unmarked::<Rest>(rest)),
        BEFORE_TURN_ENDS | BEFORE_COMMENTS => decode_unmarked::<RestBeforeLabels>(rest),
        _ => Ok((postcard::from_bytes::<RestBeforeLabels>(rest)?.into(), None)),
    }
}

/// The rest, then its marks and the comments' deltas, which `whole` asks
/// to end the encoding.
fn decode_marked<R: serde::de::DeserializeOwned + Into<Rest>>(rest: &[u8], whole: bool) -> DecodedRest {
    let (rest, after) = postcard::take_from_bytes::<R>(rest)?;
    let (mut marks, after) = postcard::take_from_bytes::<Marks>(after)?;
    let (comments, left) = postcard::take_from_bytes(after)?;
    if whole && !left.is_empty() {
        return Err(postcard::Error::DeserializeBadEncoding);
    }
    marks.set_comments(Some(comments));
    marks.shrink_to_fit();
    Ok((rest.into(), Some(marks)))
}

fn decode_unmarked<R: serde::de::DeserializeOwned + Into<Rest>>(rest: &[u8]) -> DecodedRest {
    Ok((postcard::take_from_bytes::<R>(rest)?.0.into(), None))
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_apart(tree: &[u8], files: Part<'_>, rest: &[u8], format: i64) -> (Decoded<FileTree>, Decoded<Files>, DecodedRest) {
    std::thread::scope(|scope| {
        let tree = scope.spawn(|| FileTree::decode(tree));
        let files = scope.spawn(|| files.decode());
        let rest = decode_rest(rest, format);
        (tree.join().expect("decoding doesn't panic"), files.join().expect("decoding doesn't panic"), rest)
    })
}

/// A browser's replica has no threads to decode on.
#[cfg(target_arch = "wasm32")]
fn decode_apart(tree: &[u8], files: Part<'_>, rest: &[u8], format: i64) -> (Decoded<FileTree>, Decoded<Files>, DecodedRest) {
    (FileTree::decode(tree), files.decode(), decode_rest(rest, format))
}

/// A delta of the log, told apart from a different one stored under the
/// same id by a fingerprint of its encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Logged {
    id: DeltaId,
    fingerprint: u64,
}

impl Logged {
    fn of(delta: &Delta) -> Result<Self, postcard::Error> {
        Ok(Self { id: delta.span.first(), fingerprint: fingerprint(&postcard::to_allocvec(delta)?) })
    }
}

/// FNV-1a over eight bytes at a time: stable across builds, unlike the
/// standard library's hashers, and fast enough for a long session's log.
fn fingerprint(bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x0100_0000_01b3;
    let (words, rest) = bytes.as_chunks::<8>();
    let hash = words.iter().fold(0xcbf2_9ce4_8422_2325, |hash, word| (hash ^ u64::from_le_bytes(*word)).wrapping_mul(PRIME));
    let hash = rest.iter().fold(hash, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(PRIME));
    (hash ^ bytes.len() as u64).wrapping_mul(PRIME)
}

impl Family {
    /// Takes a snapshot. Its new files are to be stored before it, and
    /// then told to [`Self::snapshot_stored`].
    pub fn snapshot(&mut self) -> Result<TakenSnapshot, postcard::Error> {
        self.note_logged()?;
        let marks = self.marks.get(|covered| self.log.since(covered).unwrap_or(&[]));
        let comments = marks.comments(|| self.log.peek());
        let rest = Written {
            graph: &self.graph,
            threads: &self.threads,
            turns: &self.turns,
            session_cwds: &self.session_cwds,
            log: &self.logged,
            marks,
            comments,
        };
        let files = self.files.unstored()?;
        self.tree.seal();
        let data = Read::encode(&self.tree, &self.files.index(&files), &rest)?;
        Ok(TakenSnapshot { data, files })
    }

    /// Notes what the next snapshot holds of each delta applied since the
    /// last, as taking it does, so the log can be let go of before then
    /// without the snapshot reading it back.
    pub fn note_logged(&mut self) -> Result<(), postcard::Error> {
        let (log, logged) = (&self.log, &mut self.logged);
        let start = logged.len();
        let new = match log.since(start) {
            Some(new) => new,
            None => &log.all()[start..],
        };
        let mut encoded = Vec::new();
        for delta in new {
            encoded.clear();
            encoded = postcard::to_extend(delta, encoded)?;
            logged.push(Logged { id: delta.span.first(), fingerprint: fingerprint(&encoded) });
        }
        Ok(())
    }

    /// Notes that `snapshot`'s new files were stored, read back with `read`,
    /// so they can be let go of when unused. Nothing may change the family
    /// between taking the snapshot and this.
    pub fn snapshot_stored(&mut self, snapshot: &TakenSnapshot, read: ReadFile) {
        self.files.mark_stored(&snapshot.files, read);
    }

    /// Lets go of the files unused since the last call that are as stored,
    /// to read them again when used; returns how many.
    /// Also encodes the tree's newest moves, as a snapshot holds them
    /// (ADR 0188).
    pub fn release_files(&mut self) -> usize {
        self.tree.seal();
        self.files.release()
    }

    /// The hashes of the files' states this family reads from the store.
    pub fn stored_files(&self) -> impl Iterator<Item = silt_types::BlobHash> + '_ {
        self.files.stored_hashes()
    }

    /// Whether the log is read whole, rather than left to read when read.
    pub fn log_decoded(&self) -> bool {
        self.log.is_read()
    }

    /// Whether the log is read whole and nothing read it since the last
    /// time this asked, so it can be let go of.
    pub fn log_idle(&mut self) -> bool {
        self.log.idle()
    }

    /// About how many bytes the family takes held: its projection, as
    /// [`PROJECTED_PER_DELTA`] for each delta, and the deltas its log holds
    /// decoded (#638). An estimate, cheap enough to ask each tick.
    pub fn held_bytes(&self) -> u64 {
        self.log.len() as u64 * PROJECTED_PER_DELTA + self.log.held_bytes()
    }

    /// Lets go of the log, to read with `read` when next read. `read` must
    /// give back every delta the log holds now, in order.
    pub fn release_log(&mut self, read: ReadCovered) {
        self.log.release(read);
    }

    /// How many files are decoded.
    pub fn decoded_files(&self) -> usize {
        self.files.decoded_len()
    }

    /// Whether a file's stored state couldn't be read, so that the family
    /// is to be replayed rather than read from its snapshot.
    pub fn files_unreadable(&self) -> bool {
        self.files.unreadable()
    }

    /// The family `snapshot` was taken of, given every delta stored for it.
    /// Takes the deltas it holds out of `stored`, leaving those after them,
    /// still to be applied; on an error, `stored` is left as it was.
    /// Its files are read with `read` when used.
    pub fn from_snapshot(
        snapshot: &[u8],
        format: i64,
        stored: &mut Vec<Delta>,
        read: Option<ReadFile>,
    ) -> Result<Self, SnapshotError> {
        let mut read = Read::decode(snapshot, format, read)?;
        // Only deltas stored under one id need their contents told apart;
        // the store never holds two.
        let mut ids = HashSet::with_capacity(stored.len());
        let unique = stored.iter().all(|delta| ids.insert(delta.span.first()));
        let is = |delta: &Delta, logged: &Logged| {
            delta.span.first() == logged.id && (unique || Logged::of(delta).is_ok_and(|found| found == *logged))
        };
        let mut next = 0;
        let mut held = Vec::with_capacity(read.rest.log.len());
        for logged in &read.rest.log {
            // Stored deltas in between were refused or already known when the
            // snapshot was taken, as a replay would find them again.
            let found = stored[next..].iter().position(|delta| is(delta, logged)).ok_or(SnapshotError::Mismatch)?;
            held.push(next + found);
            next += found + 1;
        }
        let rest = stored.split_off(next);
        let mut held = held.into_iter().peekable();
        let log: Vec<Delta> = std::mem::replace(stored, rest)
            .into_iter()
            .enumerate()
            .filter_map(|(index, delta)| held.next_if_eq(&index).map(|_| delta))
            .collect();
        let marks = read.marks.take().unwrap_or_else(|| Marks::of(&log));
        marks.comments(|| std::borrow::Cow::Borrowed(&log));
        Ok(Self::restored(read, LazyMarks::known(marks), Log::from(log)))
    }

    /// The family `snapshot` was taken of, when the first `stored` deltas
    /// stored for it are those it covers, every one of them, ending with
    /// `last`. They're read with `read` only when something reads the log,
    /// and those stored after them are still to be applied.
    pub fn from_snapshot_unread(
        snapshot: &[u8],
        format: i64,
        stored: usize,
        last: DeltaId,
        read: ReadCovered,
        files: Option<ReadFile>,
    ) -> Result<Self, SnapshotError> {
        let mut snapshot = Read::decode(snapshot, format, files)?;
        let log = &snapshot.rest.log;
        if log.len() != stored || log.last().map(|logged| logged.id) != Some(last) {
            return Err(SnapshotError::Mismatch);
        }
        let covered = log.len();
        // Marks found again from the log here would keep it.
        let Some(marks) = snapshot.marks.take() else {
            return Err(SnapshotError::Unmarked);
        };
        Ok(Self::restored(snapshot, LazyMarks::known(marks), Log::unread(covered, read)))
    }

    /// [`Self::from_snapshot_unread`] for a snapshot taken before marks
    /// were kept: `marks` finds those of the deltas it covers when they're
    /// first asked for, or hands them over ([`Self::marks_reader`]), so the
    /// log stays unread (#710).
    pub fn from_snapshot_unread_marked(
        snapshot: &[u8],
        format: i64,
        stored: usize,
        last: DeltaId,
        read: ReadCovered,
        files: Option<ReadFile>,
        marks: ReadMarks,
    ) -> Result<Self, SnapshotError> {
        let mut snapshot = Read::decode(snapshot, format, files)?;
        let log = &snapshot.rest.log;
        if log.len() != stored || log.last().map(|logged| logged.id) != Some(last) {
            return Err(SnapshotError::Mismatch);
        }
        let covered = log.len();
        let marks = match snapshot.marks.take() {
            Some(known) => LazyMarks::known(known),
            None => LazyMarks::unread(covered, marks),
        };
        Ok(Self::restored(snapshot, marks, Log::unread(covered, read)))
    }

    /// What reading the histories of the family a snapshot was taken of
    /// needs, its threads and causal graph, decoded from `rest`, the last of
    /// its parts ([`snapshot_cuts`]), without its tree, files or marks: a
    /// page opening a long thread draws its history from it while the rest
    /// of the family decodes (#815). Its first `stored` deltas, the last of
    /// them `last`, are the ones `read` reads. Only for reading histories:
    /// it has no files, and applies nothing.
    pub fn history_reader(
        rest: &[u8],
        format: i64,
        stored: usize,
        last: DeltaId,
        read: ReadCovered,
    ) -> Result<(Self, usize), SnapshotError> {
        if format != SNAPSHOT_FORMAT {
            return Err(SnapshotError::Format(format));
        }
        let (decoded, after) = postcard::take_from_bytes::<Rest>(rest)?;
        if decoded.log.len() != stored || decoded.log.last().map(|logged| logged.id) != Some(last) {
            return Err(SnapshotError::Mismatch);
        }
        let read_to = rest.len() - after.len();
        let decoded = Read { tree: FileTree::default(), files: Files::default(), rest: decoded, marks: None };
        Ok((Self::restored(decoded, LazyMarks::default(), Log::unread(stored, read)), read_to))
    }

    /// The deltas of every comment in the family a snapshot was taken of,
    /// from what follows its rest's threads and graph in its last part,
    /// where [`Self::history_reader`] stopped reading: none in a format
    /// that doesn't keep them (#843).
    pub fn snapshot_comments(marked: &[u8], format: i64) -> Result<Option<Vec<Delta>>, SnapshotError> {
        if format != SNAPSHOT_FORMAT {
            return Ok(None);
        }
        let (_, after) = postcard::take_from_bytes::<Marks>(marked)?;
        Ok(Some(postcard::from_bytes(after)?))
    }

    fn restored(read: Read, marks: LazyMarks, log: Log) -> Self {
        let Read { tree, files, mut rest, .. } = read;
        // Decoded a part at a time, which grew it to up to twice its length.
        rest.log.shrink_to_fit();
        Self {
            graph: rest.graph,
            tree,
            files,
            threads: rest.threads,
            turns: rest.turns,
            session_cwds: rest.session_cwds,
            log,
            logged: rest.log,
            marks,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use silt_crdt::{Parent, TextOp};
    use silt_types::ActorId;

    use super::*;
    use crate::delta::{Author, Content, ConvOp, Op, SessionFile};
    use crate::family::MemoryFiles;
    use crate::{FileView, HistoryItem};

    const THREAD: ThreadId = ThreadId(1);

    fn write(family: &mut Family, op: Op) -> Delta {
        let delta = family.delta(ActorId(1), THREAD, Author::User, 0, family.thread_head(THREAD), op);
        family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
        delta
    }

    fn say(family: &mut Family, text: &str) -> Delta {
        let session = SessionRef { agent: "claude-code".into(), id: "s".into() };
        write(family, Op::Conv(ConvOp::Native { session, file: SessionFile::Main, line: text.into() }))
    }

    /// A file named `name` holding `text`, typed in after it was created.
    fn file(family: &mut Family, name: &str, text: &str) -> (InodeId, Vec<Delta>) {
        let create = Op::Create {
            kind: silt_crdt::InodeKind::File,
            parent: Parent::Root,
            name: name.into(),
            content: Content::Empty,
            executable: false,
        };
        let created = write(family, create);
        let inode = InodeId(created.span.first());
        let typed = write(family, Op::Text { inode, op: TextOp::Insert { pos: 0, content: text.into() } });
        (inode, vec![created, typed])
    }

    /// Takes a snapshot, keeping its files in `files`.
    fn take(family: &mut Family, files: &MemoryFiles) -> Vec<u8> {
        let taken = family.snapshot().expect("encodes");
        files.store(&taken);
        family.snapshot_stored(&taken, files.reader());
        taken.data
    }

    fn logged(snapshot: &[u8]) -> Vec<Logged> {
        Read::decode(snapshot, SNAPSHOT_FORMAT, Some(MemoryFiles::default().reader())).expect("decodes").rest.log
    }

    fn text(family: &Family, inode: InodeId) -> Option<FileView> {
        family.file(inode)
    }

    #[test]
    fn marks_are_read_with_the_snapshot_and_found_again_from_the_log_in_the_format_before() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let create = Op::Create {
            kind: silt_crdt::InodeKind::File,
            parent: Parent::Root,
            name: "a".into(),
            content: Content::Empty,
            executable: false,
        };
        let imported = family.delta(ActorId(1), THREAD, Author::Import, 0, family.thread_head(THREAD), create);
        family.apply(imported.clone(), &mut HashMap::new()).expect("applies");
        let session = SessionRef { agent: "claude-code".into(), id: "s".into() };
        let prompt = write(&mut family, Op::Conv(ConvOp::Turn { session, mark: crate::delta::TurnMark::PromptSubmitted }));
        let stored = family.log().to_vec();
        let snapshot = take(&mut family, &files);
        let marks = family.thread_marks(THREAD).cloned().expect("marked");
        assert_eq!(marks.imported(), Some(imported.span.last()));
        assert_eq!(marks.first_scan_end(), Some(imported.span.last()));
        assert_eq!(marks.prompts(), [prompt.span.first()]);

        let last = stored[1].span.first();
        let covered = stored.clone();
        let unread = Family::from_snapshot_unread(
            &snapshot,
            SNAPSHOT_FORMAT,
            2,
            last,
            Box::new(move || covered.clone()),
            Some(files.reader()),
        )
        .expect("the snapshot covers them");
        assert_eq!(unread.thread_marks(THREAD), Some(&marks));
        assert!(!unread.log_decoded(), "the marks are read without the log");

        let comments = postcard::to_allocvec(&Vec::<Delta>::new()).expect("encodes").len();
        let without = postcard::to_allocvec(family.marks()).expect("encodes").len() + comments;
        let older = before_labels(&snapshot);
        let before = &older[..older.len() - without];
        let covered = stored.clone();
        let refused =
            Family::from_snapshot_unread(before, BEFORE_MARKS, 2, last, Box::new(move || covered.clone()), Some(files.reader()));
        assert!(matches!(refused, Err(SnapshotError::Unmarked)), "marks found here would keep the log");
        let covered = stored.clone();
        let marked = Family::from_snapshot_unread_marked(
            before,
            BEFORE_MARKS,
            2,
            last,
            Box::new(move || covered.clone()),
            Some(files.reader()),
            {
                let stored = stored.clone();
                std::sync::Arc::new(move || Marks::of(&stored))
            },
        )
        .expect("the snapshot covers them");
        assert!(!marked.marks_known(), "found when first asked for");
        assert_eq!(marked.thread_marks(THREAD), Some(&marks));
        assert!(!marked.log_decoded(), "the marks found from the store leave the log unread");
        let mut rest = stored;
        let replayed = Family::from_snapshot(before, BEFORE_MARKS, &mut rest, Some(files.reader())).expect("matches");
        assert_eq!(replayed.thread_marks(THREAD), Some(&marks));
    }

    #[test]
    fn comments_are_read_with_the_snapshot_and_found_in_the_log_in_the_format_before() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let said = say(&mut family, "one");
        let target = Box::new(crate::CommentTarget::Message { delta: said.span.first() });
        let added = write(&mut family, Op::Comment(crate::CommentOp::Added { target, text: "why?".into(), by: "ann".into() }));
        let replied =
            Op::Comment(crate::CommentOp::Replied { parent: added.span.first(), text: "because".into(), by: "bo".into() });
        write(&mut family, replied);
        say(&mut family, "two");
        let stored = family.log().to_vec();
        let snapshot = take(&mut family, &files);
        let comments = family.comments(THREAD);
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].replies.len(), 1);

        let last = stored[3].span.first();
        let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let unread = |snapshot: &[u8], format| {
            let (covered, counted) = (stored.clone(), std::sync::Arc::clone(&reads));
            let read: ReadCovered = Box::new(move || {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                covered.clone()
            });
            Family::from_snapshot_unread(snapshot, format, 4, last, read, Some(files.reader())).expect("the snapshot covers them")
        };
        let read_count = || reads.load(std::sync::atomic::Ordering::SeqCst);
        let read = unread(&snapshot, SNAPSHOT_FORMAT);
        assert_eq!(read.comments(THREAD), comments);
        assert_eq!(read_count(), 0, "the comments are read without the log");
        let rest = &snapshot[*snapshot_cuts(&snapshot).last().expect("cut")..];
        let (_, read_to) = Family::history_reader(rest, SNAPSHOT_FORMAT, 4, last, Box::new(Vec::new)).expect("reads");
        let early = Family::snapshot_comments(&rest[read_to..], SNAPSHOT_FORMAT).expect("decodes").expect("kept");
        assert_eq!(crate::comments_in(&early, THREAD), comments, "and from the rest alone");

        let kept: Vec<Delta> = stored.iter().filter(|delta| matches!(delta.op, Op::Comment(_))).cloned().collect();
        let without = postcard::to_allocvec(&kept).expect("encodes").len();
        let older = before_labels(&snapshot);
        let before = &older[..older.len() - without];
        let older_rest = &before[*snapshot_cuts(before).last().expect("cut")..];
        assert_eq!(Family::snapshot_comments(older_rest, BEFORE_COMMENTS).expect("decodes"), None, "not kept then");
        // Its marks lack the turns' ends too: they're found again from the
        // store, the comments with them (#852).
        let covered = stored.clone();
        let refused = Family::from_snapshot_unread(
            before,
            BEFORE_COMMENTS,
            4,
            last,
            Box::new(move || covered.clone()),
            Some(files.reader()),
        );
        assert!(matches!(refused, Err(SnapshotError::Unmarked)));
        let (covered, marked) = (stored.clone(), stored.clone());
        let mut older = Family::from_snapshot_unread_marked(
            before,
            BEFORE_COMMENTS,
            4,
            last,
            Box::new(move || covered.clone()),
            Some(files.reader()),
            std::sync::Arc::new(move || Marks::of(&marked)),
        )
        .expect("the snapshot covers them");
        assert_eq!(older.comments(THREAD), comments);
        assert!(!older.log_decoded(), "the log isn't read for them");
        let again = take(&mut older, &files);
        let read = unread(&again, SNAPSHOT_FORMAT);
        assert_eq!(read.comments(THREAD), comments, "taken again with them");
        assert_eq!(read_count(), 0);
    }

    #[test]
    fn fingerprints_kept_between_snapshots_are_the_ones_taken_fresh() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let mut stored: Vec<Delta> = ["one", "two"].iter().map(|text| say(&mut family, text)).collect();
        let first = take(&mut family, &files);
        stored.push(say(&mut family, "three"));
        let fresh: Vec<Logged> = family.log().iter().map(|delta| Logged::of(delta).expect("encodes")).collect();
        assert_eq!(logged(&take(&mut family, &files)), fresh);

        let mut rest = stored;
        let mut restored = Family::from_snapshot(&first, SNAPSHOT_FORMAT, &mut rest, Some(files.reader())).expect("matches");
        for delta in rest {
            restored.apply(delta, &mut HashMap::new()).expect("applies");
        }
        assert_eq!(logged(&take(&mut restored, &files)), fresh, "fingerprints read with a snapshot are kept");
    }

    #[test]
    fn a_family_read_from_its_snapshot_unread_is_the_one_replayed_once_its_log_is_read() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let mut stored: Vec<Delta> = ["one", "two"].iter().map(|text| say(&mut family, text)).collect();
        let snapshot = take(&mut family, &files);
        let session = SessionRef { agent: "claude-code".into(), id: "s".into() };
        let started =
            Op::Conv(ConvOp::SessionStarted { session: session.clone(), cwd: "/repo/sub".into(), checkout_root: "/repo".into() });
        let after = write(&mut family, started);
        let covered = stored.clone();
        stored.push(after.clone());

        let last = covered[1].span.first();
        let unread = |stored, last, covered: Vec<Delta>| {
            Family::from_snapshot_unread(
                &snapshot,
                SNAPSHOT_FORMAT,
                stored,
                last,
                Box::new(move || covered.clone()),
                Some(files.reader()),
            )
        };
        let mut family_unread = unread(2, last, covered.clone()).expect("the snapshot covers them");
        family_unread.apply(after, &mut HashMap::new()).expect("applies");
        assert_eq!(family_unread.log_len(), 3);
        assert_eq!(family_unread.session_cwd(&session), Some("/repo/sub"), "where the session started is in the projection");
        assert_eq!(family_unread.log(), stored);
        assert_eq!(family_unread.log(), family.log());

        let other = say(&mut Family::new(), "elsewhere").span.first();
        assert!(unread(2, other, Vec::new()).is_err(), "another last delta");
        assert!(unread(3, last, Vec::new()).is_err(), "more stored than covered");
    }

    #[test]
    fn a_history_is_read_from_a_log_left_unread_without_keeping_it() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let stored: Vec<Delta> = ["one", "two"].iter().map(|text| say(&mut family, text)).collect();
        let snapshot = take(&mut family, &files);
        let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&reads);
        let covered = stored.clone();
        let read: ReadCovered = Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            covered.clone()
        });
        let last = stored[1].span.first();
        let mut unread = Family::from_snapshot_unread(&snapshot, SNAPSHOT_FORMAT, 2, last, read, Some(files.reader()))
            .expect("the snapshot covers them");
        let held = unread.held_bytes();
        let ids = |items: &[HistoryItem<'_>]| items.iter().map(|item| item.delta.span.first()).collect::<Vec<_>>();
        let expected = ids(&family.history(THREAD));
        assert_eq!(unread.read_history(THREAD, ids), expected);
        assert_eq!(unread.read_history(THREAD, ids), expected);
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 2, "read again each time");
        assert!(!unread.log_decoded(), "and not kept");
        assert_eq!(unread.held_bytes(), held);
        say(&mut unread, "three");
        assert_eq!(unread.log_len(), 3);
        assert_eq!(unread.log().len(), 3);
        assert!(unread.held_bytes() > held + 2 * std::mem::size_of::<Delta>() as u64, "the log read whole weighs more");
    }

    #[test]
    fn files_are_read_when_used_and_let_go_of_when_unused_and_as_stored() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let (a, mut stored) = file(&mut family, "a", "alpha\n");
        let (b, more) = file(&mut family, "b", "beta\n");
        stored.extend(more);
        let snapshot = take(&mut family, &files);
        assert_eq!(files.len(), 2);

        let mut rest = stored.clone();
        let mut restored = Family::from_snapshot(&snapshot, SNAPSHOT_FORMAT, &mut rest, Some(files.reader())).expect("matches");
        assert!(rest.is_empty());
        assert_eq!(restored.decoded_files(), 0, "nothing is decoded until read");
        assert_eq!(text(&restored, a), Some(FileView::Text("alpha\n".into())));
        assert_eq!(restored.decoded_files(), 0, "a read decodes it for the read alone");

        let typed = restored.delta(
            ActorId(2),
            THREAD,
            Author::User,
            0,
            restored.thread_head(THREAD),
            Op::Text { inode: b, op: TextOp::Insert { pos: 0, content: "and ".into() } },
        );
        restored.apply(typed, &mut HashMap::new()).expect("applies");
        assert_eq!(restored.decoded_files(), 1, "an edit keeps b's state");
        assert_eq!(restored.release_files(), 0);
        assert_eq!(restored.release_files(), 0, "b changed and isn't stored yet");
        assert_eq!(restored.decoded_files(), 1);
        assert_eq!(text(&restored, a), Some(FileView::Text("alpha\n".into())), "a is read again");
        assert_eq!(text(&restored, b), Some(FileView::Text("and beta\n".into())));

        take(&mut restored, &files);
        assert_eq!(files.len(), 3, "only b's new state is stored");
        restored.release_files();
        restored.release_files();
        assert_eq!(restored.decoded_files(), 0, "once stored, b is let go of too");
        assert_eq!(text(&restored, b), Some(FileView::Text("and beta\n".into())));
        assert!(!restored.files_unreadable());
    }

    #[test]
    fn files_taken_apart_are_read_together_and_kept_by_nobody() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let (a, mut stored) = file(&mut family, "a", "alpha\n");
        let (b, more) = file(&mut family, "b", "beta\n");
        stored.extend(more);
        let snapshot = take(&mut family, &files);
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let asked = std::sync::Arc::clone(&calls);
        let inner = files.reader();
        let read: ReadFile = std::sync::Arc::new(move |hashes| {
            asked.lock().expect("not poisoned").push(hashes.len());
            inner(hashes)
        });
        let mut restored = Family::from_snapshot(&snapshot, SNAPSHOT_FORMAT, &mut stored, Some(read)).expect("matches");
        let typed = restored.delta(
            ActorId(2),
            THREAD,
            Author::User,
            0,
            restored.thread_head(THREAD),
            Op::Text { inode: b, op: TextOp::Insert { pos: 0, content: "and ".into() } },
        );
        restored.apply(typed, &mut HashMap::new()).expect("applies");
        calls.lock().expect("not poisoned").clear();

        let missing = InodeId(silt_types::DeltaId::new(ActorId(9), silt_types::Lamport(9_999)));
        let viewed = restored.files_apart(&[b, missing, a]).read_with(|state| state.and_then(|state| state.view_where(|_| true)));
        assert_eq!(
            viewed,
            [Some(FileView::Text("and beta\n".into())), None, Some(FileView::Text("alpha\n".into()))],
            "in the order taken: b as changed since it was stored, then a as stored"
        );
        assert_eq!(*calls.lock().expect("not poisoned"), [1], "only a was read");
        assert_eq!(restored.decoded_files(), 1, "a isn't kept; b is, as changed");
        assert!(!restored.files_unreadable());
    }

    #[test]
    fn a_snapshot_of_a_family_whose_log_was_let_go_of_reads_only_what_came_since() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let stored: Vec<Delta> = ["one", "two"].iter().map(|text| say(&mut family, text)).collect();
        take(&mut family, &files);
        let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&reads);
        family.release_log(Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            stored.clone()
        }));
        say(&mut family, "three");
        let snapshot = take(&mut family, &files);
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0, "the log let go of isn't read back");
        assert_eq!(logged(&snapshot).len(), 3);
    }

    #[test]
    fn a_snapshot_with_files_within_is_read_and_taken_again_with_them_apart() {
        let mut family = Family::new();
        let (a, mut stored) = file(&mut family, "a", "alpha\n");
        stored.push(say(&mut family, "said"));
        // The rest as written before the marks followed it: postcard encodes
        // a tuple as it does a struct of the same fields.
        let logged: Vec<Logged> = family.log().iter().map(|delta| Logged::of(delta).expect("encodes")).collect();
        let rest = (&family.graph, &family.threads, &family.turns, &family.session_cwds, &logged);
        let mut old = Vec::new();
        for part in [
            postcard::to_allocvec(&family.tree).expect("encodes"),
            postcard::to_allocvec(&family.files.states()).expect("encodes"),
        ] {
            old.extend_from_slice(&(part.len() as u64).to_le_bytes());
            old.extend_from_slice(&part);
        }
        let old = postcard::to_extend(&rest, old).expect("encodes");

        assert!(is_readable_format(FILES_WITHIN));
        let mut deltas = stored.clone();
        let mut restored = Family::from_snapshot(&old, FILES_WITHIN, &mut deltas, None).expect("reads the older format");
        assert_eq!(text(&restored, a), Some(FileView::Text("alpha\n".into())));
        let files = MemoryFiles::default();
        let snapshot = take(&mut restored, &files);
        assert_eq!(snapshot_files(&snapshot, SNAPSHOT_FORMAT).expect("reads its index").len(), 1);
        let mut deltas = stored;
        let again = Family::from_snapshot(&snapshot, SNAPSHOT_FORMAT, &mut deltas, Some(files.reader())).expect("matches");
        assert_eq!(text(&again, a), Some(FileView::Text("alpha\n".into())));
    }

    #[test]
    fn text_bases_and_unrecorded_files_come_back_from_a_snapshot() {
        let base = silt_types::BlobHash([7; 32]);
        let mut bases = HashMap::from([(crate::Base::Blob(base), "one\ntwo\n".to_owned())]);
        let mut family = Family::new();
        let mut stored = Vec::new();
        let mut create = |family: &mut Family, name: &str, content: Content| {
            let op = Op::Create {
                kind: silt_crdt::InodeKind::File,
                parent: Parent::Root,
                name: name.into(),
                content,
                executable: false,
            };
            let created = write(family, op);
            stored.push(created.clone());
            InodeId(created.span.first())
        };
        let unedited = create(&mut family, "a", Content::TextBlob(base));
        let edited = create(&mut family, "b", Content::TextBlob(base));
        let large = create(&mut family, "c", Content::Unrecorded { size: 1 << 40 });
        let edit = family.delta(
            ActorId(1),
            THREAD,
            Author::User,
            0,
            family.thread_head(THREAD),
            Op::Text { inode: edited, op: TextOp::Insert { pos: 0, content: "zero\n".into() } },
        );
        family.apply(edit.clone(), &mut bases).expect("applies");
        stored.push(edit);

        let files = MemoryFiles::default();
        let snapshot = take(&mut family, &files);
        let mut rest = stored;
        let restored = Family::from_snapshot(&snapshot, SNAPSHOT_FORMAT, &mut rest, Some(files.reader())).expect("matches");
        assert_eq!(restored.file(unedited), Some(FileView::TextBlob(base)));
        assert_eq!(restored.file(edited), Some(FileView::Text("zero\none\ntwo\n".into())));
        assert_eq!(restored.file(large), Some(FileView::Unrecorded { size: 1 << 40 }));
        let vv = restored.graph().version_vector(restored.graph().frontier());
        let lines = restored.lines_at("b", &vv, &mut HashMap::new()).expect("text");
        assert!(lines.iter().all(|(_, id)| id.is_some()), "a blob base's lines are the log's, not git's: {lines:?}");
    }

    #[test]
    fn a_snapshot_from_before_blob_text_still_reads() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let (a, mut stored) = file(&mut family, "a", "alpha\n");
        let snapshot = take(&mut family, &files);
        assert!(is_readable_format(BEFORE_BLOB_TEXT));
        assert_eq!(snapshot_files(&snapshot, BEFORE_BLOB_TEXT).expect("reads its index").len(), 1);
        let restored =
            Family::from_snapshot(&snapshot, BEFORE_BLOB_TEXT, &mut stored, Some(files.reader())).expect("reads format 6");
        assert_eq!(text(&restored, a), Some(FileView::Text("alpha\n".into())));
    }

    #[test]
    fn a_file_whose_state_is_missing_says_the_family_is_to_be_replayed() {
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let (a, mut stored) = file(&mut family, "a", "alpha\n");
        let snapshot = take(&mut family, &files);
        let restored = Family::from_snapshot(&snapshot, SNAPSHOT_FORMAT, &mut stored, Some(MemoryFiles::default().reader()))
            .expect("matches");
        assert_eq!(restored.file(a), None);
        assert!(restored.files_unreadable());
        assert!(Family::from_snapshot(&snapshot, SNAPSHOT_FORMAT, &mut Vec::new(), None).is_err(), "no reader for its files");
    }

    #[test]
    fn commit_marks_keep_their_member_through_a_snapshot() {
        use crate::delta::GitOp;
        let api = silt_types::MemberPath::new("api").expect("valid");
        let files = MemoryFiles::default();
        let mut family = Family::new();
        let mut stored = vec![
            write(&mut family, Op::Git(GitOp::Genesis { commit: silt_types::GitOid([1; 20]), branch: None })),
            write(
                &mut family,
                Op::Git(GitOp::MemberGenesis {
                    member: api.clone(),
                    source: "github.com/acme/api".into(),
                    commit: silt_types::GitOid([2; 20]),
                    branch: Some("main".into()),
                    subfolder: None,
                }),
            ),
            write(
                &mut family,
                Op::Git(GitOp::MemberCommitted {
                    member: api.clone(),
                    commit: silt_types::GitOid([3; 20]),
                    branch: Some("silt/x".into()),
                }),
            ),
        ];
        let marks: Vec<_> =
            family.commit_marks().iter().map(|mark| (mark.commit.0[0], mark.genesis, mark.member.clone())).collect();
        assert_eq!(marks, [(1, true, None), (2, true, Some(api.clone())), (3, false, Some(api.clone()))]);

        let snapshot = take(&mut family, &files);
        let restored = Family::from_snapshot(&snapshot, SNAPSHOT_FORMAT, &mut stored, Some(files.reader())).expect("matches");
        assert_eq!(restored.commit_marks(), family.commit_marks(), "the member is kept");
        assert!(is_readable_format(BEFORE_MEMBERS), "an older snapshot still reads, its marks found again from the log");
    }

    fn before_labels(snapshot: &[u8]) -> Vec<u8> {
        snapshot_before_labels(snapshot).expect("re-encodes")
    }

    #[test]
    fn a_snapshot_from_before_labels_reads_in_the_formats_written_both_with_and_without_them() {
        let files = MemoryFiles::default();
        let mut plain = Family::new();
        let plain_stored = vec![say(&mut plain, "hello"), say(&mut plain, "again")];
        let unlabelled = before_labels(&take(&mut plain, &files));
        let mut labelled = Family::new();
        let labelled_stored = vec![
            say(&mut labelled, "hello"),
            write(&mut labelled, Op::Conv(ConvOp::Label { key: "team".into(), value: Some("core".into()) })),
        ];
        let with_labels = take(&mut labelled, &files);
        let cases = [
            (&unlabelled, BEFORE_LABELS, &plain, &plain_stored),
            (&unlabelled, BEFORE_MEMBERS, &plain, &plain_stored),
            (&with_labels, BEFORE_LABELS, &labelled, &labelled_stored),
            (&with_labels, BEFORE_MEMBERS, &labelled, &labelled_stored),
        ];
        for (snapshot, format, family, stored) in cases {
            let restored = Family::from_snapshot(snapshot, format, &mut stored.clone(), Some(files.reader())).expect("reads");
            let (thread, kept) = (restored.thread(THREAD).expect("thread"), family.thread(THREAD).expect("thread"));
            assert_eq!(thread.head(), kept.head(), "format {format}");
            assert_eq!(thread.labels(), kept.labels(), "format {format}");
            assert_eq!(restored.history(THREAD).len(), family.history(THREAD).len(), "format {format}");
        }
        assert!(Family::from_snapshot(&unlabelled, SNAPSHOT_FORMAT, &mut plain_stored.clone(), Some(files.reader())).is_err());
    }
}
