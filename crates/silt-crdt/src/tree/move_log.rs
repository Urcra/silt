//! A tree's move log, its older entries held as a snapshot stores them
//! (ADR 0188). A long family's log was most of its tree, though only an
//! operation arriving out of order walks back through it, and a view of an
//! earlier version reads it once, front to back.

use serde::de::{SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{LogEntry, Stamp};

#[derive(Clone, Default)]
pub(super) struct MoveLog {
    /// The entries up to the last seal, encoded with postcard back to back,
    /// in stamp order.
    sealed: Vec<u8>,
    sealed_len: usize,
    sealed_last: Option<Stamp>,
    /// The entries after them, decoded.
    open: Vec<LogEntry>,
}

impl MoveLog {
    /// A log of `len` entries encoded back to back in `sealed`, checked to
    /// decode and to be in stamp order.
    pub(super) fn from_sealed(sealed: &[u8], len: usize) -> Result<Self, postcard::Error> {
        let mut rest = sealed;
        let mut last = None;
        for _ in 0..len {
            let (entry, after) = postcard::take_from_bytes::<LogEntry>(rest)?;
            if last.is_some_and(|last| entry.stamp <= last) {
                return Err(postcard::Error::DeserializeBadEncoding);
            }
            last = Some(entry.stamp);
            rest = after;
        }
        let used = sealed.len() - rest.len();
        Ok(Self { sealed: sealed[..used].to_vec(), sealed_len: len, sealed_last: last, open: Vec::new() })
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
        let mut found = false;
        self.for_each_sealed(|entry| found |= entry.stamp == stamp);
        found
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
        self.open.push(entry);
    }

    /// Every entry, in stamp order, each decoded only while `visit` sees it.
    pub(super) fn for_each(&self, mut visit: impl FnMut(&LogEntry)) {
        self.for_each_sealed(&mut visit);
        self.open.iter().for_each(visit);
    }

    fn for_each_sealed(&self, mut visit: impl FnMut(&LogEntry)) {
        let mut rest = self.sealed.as_slice();
        for _ in 0..self.sealed_len {
            let (entry, after) = postcard::take_from_bytes::<LogEntry>(rest).expect("sealed entries were checked to decode");
            visit(&entry);
            rest = after;
        }
    }

    /// Encodes the decoded entries after the sealed ones.
    pub(super) fn seal(&mut self) {
        if self.open.is_empty() {
            return;
        }
        let mut sealed = std::mem::take(&mut self.sealed);
        for entry in &self.open {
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
        *self = Self { open: decoded, ..Self::default() };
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
                    log.open.push(entry);
                }
                Ok(log)
            }
        }
        deserializer.deserialize_seq(Entries)
    }
}
