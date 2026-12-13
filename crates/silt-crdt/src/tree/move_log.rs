//! A tree's move log, its older entries held as a snapshot stores them
//! (ADR 0188). A long family's log was most of its tree, though only an
//! operation arriving out of order walks back through it, and a view of an
//! earlier version reads it once, front to back.

use serde::de::{SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use std::collections::HashMap;

use silt_types::{ActorId, Lamport};

use super::{InodeId, LogEntry, LogEntryRef, Parent, Stamp};

#[derive(Clone, Default)]
pub(super) struct MoveLog {
    /// The entries up to the last seal, encoded with postcard back to back,
    /// in stamp order.
    sealed: Vec<u8>,
    sealed_len: usize,
    sealed_last: Option<Stamp>,
    /// Every [`INDEXED_EVERY`]th sealed entry's stamp and where it starts,
    /// so a reader of the newest entries needn't decode those before.
    index: Vec<(Stamp, usize)>,
    /// The entries after them, decoded.
    open: Vec<LogEntry>,
    /// What says which entries a version holds without reading them.
    bounds: Bounds,
}

/// Each actor's first and last stamp in the log, and the earliest entry
/// naming an inode or a directory stamped after it, as only a peer's
/// delta could: what a version leaves out of the log is told from these
/// and its version vector, without reading the entries (#700).
#[derive(Clone, Default)]
struct Bounds {
    actors: HashMap<ActorId, (Lamport, Lamport)>,
    ahead: Option<Stamp>,
}

impl Bounds {
    fn note(&mut self, entry: &LogEntry) {
        self.note_parts(entry.stamp, entry.inode, entry.target.parent);
    }

    fn note_parts(&mut self, stamp: Stamp, inode: InodeId, parent: Parent) {
        let Stamp(lamport, actor) = stamp;
        let (first, last) = self.actors.entry(actor).or_insert((lamport, lamport));
        *first = (*first).min(lamport);
        *last = (*last).max(lamport);
        let parent = match parent {
            Parent::Dir(parent) => Some(Stamp::from(parent.0)),
            Parent::Root | Parent::Trash => None,
        };
        if Stamp::from(inode.0) > stamp || parent.is_some_and(|parent| parent > stamp) {
            self.ahead = Some(self.ahead.map_or(stamp, |ahead| ahead.min(stamp)));
        }
    }
}

impl MoveLog {
    /// A log of `len` entries encoded back to back in `sealed`, checked to
    /// decode and to be in stamp order, without allocating their names.
    pub(super) fn from_sealed(sealed: &[u8], len: usize) -> Result<Self, postcard::Error> {
        let mut rest = sealed;
        let mut last = None;
        let mut index = Vec::with_capacity(len / INDEXED_EVERY + 1);
        let mut bounds = Bounds::default();
        for at in 0..len {
            let (entry, after) = postcard::take_from_bytes::<LogEntryRef<'_>>(rest)?;
            if last.is_some_and(|last| entry.stamp <= last) {
                return Err(postcard::Error::DeserializeBadEncoding);
            }
            bounds.note_parts(entry.stamp, entry.inode, entry.target.parent);
            if at % INDEXED_EVERY == 0 {
                index.push((entry.stamp, sealed.len() - rest.len()));
            }
            last = Some(entry.stamp);
            rest = after;
        }
        let used = sealed.len() - rest.len();
        Ok(Self { sealed: sealed[..used].to_vec(), sealed_len: len, sealed_last: last, index, open: Vec::new(), bounds })
    }

    pub(super) fn len(&self) -> usize {
        self.sealed_len + self.open.len()
    }

    fn last(&self) -> Option<Stamp> {
        self.open.last().map(|entry| entry.stamp).or(self.sealed_last)
    }

    /// Whether an entry has this stamp.
    pub(super) fn contains(&self, stamp: Stamp) -> bool {
        if self.last().is_none_or(|last| stamp > last) {
            return false;
        }
        if self.sealed_last.is_none_or(|sealed| stamp > sealed) {
            return self.open.binary_search_by(|entry| entry.stamp.cmp(&stamp)).is_ok();
        }
        self.sealed_from(stamp).next().is_some_and(|entry| entry.stamp == stamp)
    }

    /// Takes out the entries stamped after `stamp`, in order. Every
    /// operation recorded in order has none; only one arriving late decodes
    /// the sealed entries.
    pub(super) fn split_after(&mut self, stamp: Stamp) -> Vec<LogEntry> {
        if self.sealed_last.is_some_and(|sealed| sealed > stamp) {
            self.unseal();
        }
        let index = self.open.partition_point(|entry| entry.stamp <= stamp);
        self.open.split_off(index)
    }

    /// Adds an entry stamped after every other.
    pub(super) fn push(&mut self, entry: LogEntry) {
        debug_assert!(self.last().is_none_or(|last| entry.stamp > last), "the move log stays in stamp order");
        self.bounds.note(&entry);
        self.open.push(entry);
    }

    /// The earliest stamp of an entry that a version, holding each actor's
    /// deltas up to `version(actor)`, may leave out, or that names what it
    /// leaves out; `None` when it holds the whole log. Every entry before
    /// it is in the version, as are the inodes and directories it names.
    pub(super) fn first_left_out(&self, version: impl Fn(ActorId) -> Option<Lamport>) -> Option<Stamp> {
        let left_out = self.bounds.actors.iter().filter_map(|(actor, (first, last))| match version(*actor) {
            None => Some(Stamp(*first, *actor)),
            Some(held) if held < *last => Some(Stamp(held.next().max(*first), *actor)),
            Some(_) => None,
        });
        left_out.chain(self.bounds.ahead).min()
    }

    /// Every entry, in stamp order, each decoded only while `visit` sees it.
    pub(super) fn for_each(&self, mut visit: impl FnMut(&LogEntry)) {
        self.for_each_sealed(&mut visit);
        self.open.iter().for_each(visit);
    }

    /// The entries stamped at or after `lower`, in stamp order: the newest
    /// part of the log, decoding at most [`INDEXED_EVERY`] entries before it.
    pub(super) fn for_each_from(&self, lower: Stamp, mut visit: impl FnMut(&LogEntry)) {
        self.sealed_from(lower).for_each(|entry| visit(&entry));
        let start = self.open.partition_point(|entry| entry.stamp < lower);
        self.open[start..].iter().for_each(visit);
    }

    fn for_each_sealed(&self, mut visit: impl FnMut(&LogEntry)) {
        self.sealed_entries(0, 0).for_each(|entry| visit(&entry));
    }

    /// The sealed entries stamped at or after `lower`, from the indexed
    /// entry before them.
    fn sealed_from(&self, lower: Stamp) -> impl Iterator<Item = LogEntry> + '_ {
        let mark = self.index.partition_point(|(stamp, _)| *stamp <= lower).saturating_sub(1);
        let (at, offset) = self.index.get(mark).map_or((0, 0), |(_, offset)| (mark * INDEXED_EVERY, *offset));
        self.sealed_entries(at, offset).skip_while(move |entry| entry.stamp < lower)
    }

    /// The sealed entries from the `at`th, which starts at `offset`.
    fn sealed_entries(&self, at: usize, offset: usize) -> impl Iterator<Item = LogEntry> + '_ {
        let mut rest = &self.sealed[offset..];
        (at..self.sealed_len).map(move |_| {
            let (entry, after) = postcard::take_from_bytes::<LogEntry>(rest).expect("sealed entries were checked to decode");
            rest = after;
            entry
        })
    }

    /// Encodes the decoded entries after the sealed ones.
    pub(super) fn seal(&mut self) {
        if self.open.is_empty() {
            return;
        }
        let mut sealed = std::mem::take(&mut self.sealed);
        for (at, entry) in (self.sealed_len..).zip(&self.open) {
            if at % INDEXED_EVERY == 0 {
                self.index.push((entry.stamp, sealed.len()));
            }
            sealed = postcard::to_extend(entry, sealed).expect("a move log entry encodes");
        }
        sealed.shrink_to_fit();
        self.sealed = sealed;
        self.sealed_len += self.open.len();
        self.sealed_last = self.last();
        self.open = Vec::new();
    }

    fn unseal(&mut self) {
        let mut decoded = Vec::with_capacity(self.len());
        self.for_each_sealed(|entry| decoded.push(entry.clone()));
        decoded.append(&mut self.open);
        let bounds = std::mem::take(&mut self.bounds);
        *self = Self { open: decoded, bounds, ..Self::default() };
    }

    /// The log as a snapshot stores it: every entry back to back, after
    /// how many there are.
    pub(super) fn encode_into(&self, mut out: Vec<u8>) -> Result<Vec<u8>, postcard::Error> {
        out = postcard::to_extend(&self.len(), out)?;
        out.extend_from_slice(&self.sealed);
        for entry in &self.open {
            out = postcard::to_extend(entry, out)?;
        }
        Ok(out)
    }
}

/// How far apart the sealed entries the index points at are.
const INDEXED_EVERY: usize = 256;

impl std::fmt::Debug for MoveLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MoveLog").field("sealed", &self.sealed_len).field("open", &self.open.len()).finish()
    }
}

impl Serialize for MoveLog {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        let mut failed = None;
        self.for_each_sealed(|entry| {
            if failed.is_none()
                && let Err(error) = seq.serialize_element(entry)
            {
                failed = Some(error);
            }
        });
        if let Some(error) = failed {
            return Err(error);
        }
        for entry in &self.open {
            seq.serialize_element(entry)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for MoveLog {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> Visitor<'de> for Entries {
            type Value = MoveLog;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a move log")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<MoveLog, A::Error> {
                let mut log = MoveLog::default();
                while let Some(entry) = seq.next_element::<LogEntry>()? {
                    if log.last().is_some_and(|last| entry.stamp <= last) {
                        return Err(serde::de::Error::custom("the move log is out of stamp order"));
                    }
                    log.bounds.note(&entry);
                    log.open.push(entry);
                }
                Ok(log)
            }
        }
        deserializer.deserialize_seq(Entries)
    }
}
