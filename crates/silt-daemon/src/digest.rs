//! What the views across families read of a family the daemon doesn't
//! hold: its threads' summaries, merge requests, graph, commits and the
//! files its threads changed (ADR 0116). It is taken from the family by
//! the views' own code just before the family is let go of, so it says
//! what they would; a family changes only once held again.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use silt_crdt::InodeKind;
use silt_log::MergeRequest;
use silt_proto::view::{GraphRow, MrSummary};
use silt_store::{StoredDigest, ThreadRecord};
use silt_types::{CloudSessionId, FamilyId, GitOid, ThreadId};

use crate::core::{Core, CoreError, Event};
use crate::protocol::CommitView;
use crate::views::LoggedSummary;

/// The encoding of [`Digest`]; one in another is taken again. Bump it when
/// what a view reads of a family changes.
pub(crate) const DIGEST_FORMAT: i64 = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Digest {
    pub(crate) log_len: usize,
    pub(crate) threads: HashMap<ThreadId, ThreadDigest>,
    pub(crate) requests: Vec<(MergeRequest, MrSummary)>,
    pub(crate) graph: Vec<GraphRow>,
    /// Read from a digest that no longer says what the store holds, in
    /// another format or older, which the views answer from while it's
    /// taken again: the first start after an update took every family's,
    /// which on Windows left the app empty for many minutes (#1017).
    #[serde(skip)]
    pub(crate) provisional: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ThreadDigest {
    pub(crate) summary: LoggedSummary,
    pub(crate) cloud: Option<CloudSessionId>,
    pub(crate) commits: Vec<CommitView>,
    /// Each file its own deltas changed, by its path, and when last.
    pub(crate) touched: Vec<(String, i64)>,
    /// The last commit it recorded, which a checkout's HEAD is checked
    /// against.
    pub(crate) commit: Option<GitOid>,
    /// A fingerprint of the paths of the files it has, which a rescan
    /// compares with its checkout's entries to tell, without the family,
    /// that the thread has no file they don't (ADR 0194). None in a digest
    /// taken before there was one, or of a family not held.
    #[serde(default)]
    pub(crate) files: Option<String>,
    /// Its docs' and sheets' text, which search reads (ADR 0176); none in
    /// a digest taken before, whose threads a search reads from the store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) edited: Option<Vec<crate::search::Edited>>,
    /// Where its turns start and its agent compacted, which places search
    /// hits (ADR 0191); none in a digest taken before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) placing: Option<crate::search::Placing>,
}

/// The fingerprint of a set of paths, given in order.
pub(crate) fn files_print<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    let mut hasher = blake3::Hasher::new();
    for path in paths {
        hasher.update(path.as_bytes());
        hasher.update(&[0]);
    }
    hasher.finalize().to_hex().to_string()
}

impl Digest {
    fn decode(stored: &StoredDigest) -> Option<Self> {
        if stored.format != DIGEST_FORMAT {
            return None;
        }
        serde_json::from_slice(&stored.data).ok()
    }

    fn decode_provisional(stored: &StoredDigest) -> Option<Self> {
        let digest: Self = serde_json::from_slice(&stored.data).ok()?;
        Some(Self { provisional: true, ..digest })
    }

    /// When a thread of the family was last used, as far as the digest says.
    fn last_used(&self) -> Option<i64> {
        self.threads.values().filter_map(|thread| thread.summary.last_ms()).max()
    }
}

impl Core {
    /// The family's digest, while it says what the family holds: while the
    /// family isn't held, or is and its log hasn't grown since. A family
    /// held for a look then needn't read its log for the views.
    pub(crate) fn digested(&self, family: FamilyId) -> Option<&Digest> {
        let digest = self.digests.get(&family)?;
        if !self.families.is_loaded(&family) {
            return Some(digest);
        }
        if digest.provisional {
            return None;
        }
        let held = match self.families.loaded(&family) {
            Some(held) => held.log_len(),
            None => self.families.loaded_raw(&family).map_or(0, Vec::len),
        };
        (held == digest.log_len).then_some(digest)
    }

    /// The family's digest while the store holds just what it was taken
    /// from, which a family not held here can outgrow unseen: the other
    /// side's deltas for it aren't taken in until it's loaded.
    pub(crate) async fn digest_as_stored_now(&self, family: FamilyId) -> Option<&Digest> {
        let taken_at = *self.digest_positions.get(&family)?;
        let now = self.log.position(family).await.unwrap_or(-1);
        (now == taken_at).then(|| self.digested(family)).flatten()
    }

    /// The family for a view across families, once it has no digest to read
    /// instead: as held, without counting as a use, else loaded.
    pub(crate) fn viewed(&self, family: FamilyId) -> Option<&silt_log::Family> {
        self.families.loaded(&family).or_else(|| self.families.get(&family))
    }

    /// The Claude Code cloud session the thread records (ADR 0040).
    pub(crate) fn cloud_session_of(&self, record: &ThreadRecord) -> Option<CloudSessionId> {
        if let Some(digest) = self.digested(record.family) {
            return digest.threads.get(&record.id)?.cloud.clone();
        }
        self.viewed(record.family)?.thread(record.id)?.cloud_session().cloned()
    }

    /// The digest of a family held here, as the views read it now.
    pub(crate) fn digest_of(&self, family: FamilyId) -> Digest {
        let records: Vec<&ThreadRecord> = self.threads.values().filter(|record| record.family == family).collect();
        let summaries = self.summaries_in(family, &records);
        let projected = self.families.loaded(&family);
        let threads = records
            .iter()
            .map(|record| {
                let digest = ThreadDigest {
                    summary: summaries.get(&record.id).cloned().unwrap_or_default(),
                    cloud: projected.and_then(|projected| projected.thread(record.id)?.cloud_session().cloned()),
                    commits: if projected.is_some() { self.commits(record.id) } else { Vec::new() },
                    touched: if projected.is_some() { self.files_changed_by(record.id) } else { Vec::new() },
                    commit: self.recorded_commit(family, record.id),
                    files: projected.map(|projected| {
                        let view = projected.thread_view(record.id);
                        let paths = view.paths();
                        let files = paths.iter().filter(|(_, inode)| view.tree().kind(**inode) != Some(InodeKind::Dir));
                        files_print(files.map(|(path, _)| path.as_str()))
                    }),
                    edited: self.edited_now(family, record.id),
                    placing: Some(self.folded(family, |folded| {
                        folded.threads.get(&record.id).map(|fold| fold.placing.clone()).unwrap_or_default()
                    })),
                };
                (record.id, digest)
            })
            .collect();
        Digest {
            log_len: self.local_log_len(family),
            threads,
            requests: if projected.is_some() { self.requests_in(family) } else { Vec::new() },
            graph: if projected.is_some() { self.graph_in(family) } else { Vec::new() },
            provisional: false,
        }
    }

    /// Takes the digest of a family held here and stores it, as of the
    /// store's position `position` in the family.
    pub(crate) async fn keep_digest(&mut self, family: FamilyId, position: i64) -> Result<(), CoreError> {
        let digest = self.digest_of(family);
        let data = serde_json::to_vec(&digest).map_err(|error| CoreError::Invalid(error.to_string()))?;
        self.store.put_digest(family, &StoredDigest { format: DIGEST_FORMAT, position, data }).await?;
        self.digests.insert(family, digest);
        self.digest_positions.insert(family, position);
        Ok(())
    }

    /// Holds the stored digests of `families` that say what the store holds
    /// now, and returns the others. The files' side holds these too: what
    /// it reads of a family it doesn't record into, such as the last commit
    /// a checkout's thread has, it then reads without loading the family,
    /// which for a long one takes minutes on Windows. Taking the stale ones
    /// again is the agent's side's.
    pub(crate) async fn read_current_digests(&mut self, families: &HashSet<FamilyId>) -> Result<Vec<FamilyId>, CoreError> {
        let stored = self.store.digests().await?;
        Ok(self.hold_current_digests(families, &stored).await)
    }

    async fn hold_current_digests(
        &mut self,
        families: &HashSet<FamilyId>,
        stored: &HashMap<FamilyId, StoredDigest>,
    ) -> Vec<FamilyId> {
        let mut stale = Vec::new();
        for family in families {
            let position = self.log.position(*family).await.unwrap_or(-1);
            match stored.get(family).filter(|digest| digest.position == position).and_then(Digest::decode) {
                Some(digest) => {
                    self.digests.insert(*family, digest);
                    self.digest_positions.insert(*family, position);
                }
                None => stale.push(*family),
            }
        }
        stale
    }

    /// Reads the stored digests of `families`, and queues taking again those
    /// that don't say what the store holds now: in another format, or older
    /// than what was stored since, as by a hook while the daemon was down.
    /// They're taken a family at a time between other events, the families
    /// used last first. Until then the views answer from such a digest as it
    /// was, and only a family with none at all holds requests up.
    pub(crate) async fn read_digests(&mut self, families: &HashSet<FamilyId>) -> Result<(), CoreError> {
        let stored = self.store.digests().await?;
        let stale = self.hold_current_digests(families, &stored).await;
        for family in &stale {
            if let Some(digest) = stored.get(family).and_then(Digest::decode_provisional) {
                self.digests.insert(*family, digest);
            }
        }
        self.stale_digests = self.used_last_at_the_end(stale);
        self.place_older_digests();
        if !self.stale_digests.is_empty() {
            let without = self.stale_digests.iter().filter(|family| !self.digests.contains_key(family)).count();
            tracing::info!(
                stale = self.stale_digests.len(),
                without,
                "taking stale digests; requests wait only for families without one"
            );
            let _ = self.events.send(Event::Digests);
        }
        Ok(())
    }

    /// `families` in the order they're to be popped from the end: those with
    /// no digest at all first, as every request waits for them, then those
    /// used last, by what their digests say or else when their threads were
    /// made, so the threads someone works in are current soonest.
    fn used_last_at_the_end(&self, families: Vec<FamilyId>) -> Vec<FamilyId> {
        let made = self.threads.values().map(|record| (record.family, record.created_ms));
        let used = self.digests.iter().filter_map(|(family, digest)| Some((*family, digest.last_used()?)));
        by_last_use(families, made.chain(used), |family| !self.digests.contains_key(family))
    }

    /// Whether a stale digest has none to answer from meanwhile, which the
    /// views wait for rather than load every such family and hold them all.
    pub(crate) fn digests_missing(&self) -> bool {
        self.stale_digests.iter().any(|family| !self.digests.contains_key(family))
    }

    /// Takes the next stale digest, its family loaded for it and let go of
    /// again unless in use, and queues the one after.
    pub(crate) async fn take_stale_digest(&mut self) {
        let Some(family) = self.stale_digests.pop() else {
            return;
        };
        if self.stale_digests.is_empty() {
            self.digests_taken();
        } else {
            let _ = self.events.send(Event::Digests);
            if !self.digests_missing() {
                self.release_digest_waiters();
            }
        }
        if self.digested(family).is_some_and(|digest| !digest.provisional) {
            return;
        }
        let held = self.families.is_loaded(&family);
        if self.families.get(&family).is_none() && self.families.raw(&family).is_none() {
            return;
        }
        let position = self.store.positions().await.ok().and_then(|positions| positions.get(&family).copied()).unwrap_or(-1);
        if held || self.pinned(family) {
            if let Err(error) = self.keep_digest(family, position).await {
                tracing::warn!(%error, %family, "could not keep the family's digest");
            }
        } else {
            self.unload(family, position).await;
        }
    }
}

/// `families` by the last of the times `uses` gives each, earliest first,
/// and those `missing` a digest after all the others.
fn by_last_use(
    mut families: Vec<FamilyId>,
    uses: impl IntoIterator<Item = (FamilyId, i64)>,
    missing: impl Fn(&FamilyId) -> bool,
) -> Vec<FamilyId> {
    let mut last: HashMap<FamilyId, i64> = HashMap::new();
    for (family, at) in uses {
        let last = last.entry(family).or_insert(at);
        *last = (*last).max(at);
    }
    families.sort_by_key(|family| (missing(family), last.get(family).copied().unwrap_or(i64::MIN), *family));
    families
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_digests_are_taken_the_families_used_last_first() {
        let (old, busy, unknown, new) = (FamilyId(1), FamilyId(2), FamilyId(3), FamilyId(4));
        let uses = [(old, 10), (busy, 5), (busy, 90), (new, 50)];
        let mut ordered = by_last_use(vec![new, unknown, busy, old], uses, |_| false);
        assert_eq!(ordered.pop(), Some(busy), "its last use is the latest, though its first isn't");
        assert_eq!(ordered, [unknown, old, new], "one with no time goes last");
    }

    #[test]
    fn a_family_with_no_digest_at_all_is_taken_before_any_other() {
        let (old, busy, without) = (FamilyId(1), FamilyId(2), FamilyId(3));
        let uses = [(old, 10), (busy, 90), (without, 1)];
        let mut ordered = by_last_use(vec![busy, without, old], uses, |family| *family == without);
        assert_eq!(ordered.pop(), Some(without), "every request waits for it, so it goes first");
        assert_eq!(ordered.pop(), Some(busy));
    }
}
