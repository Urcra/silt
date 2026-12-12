//! Where in its log a family's threads were imported, prompted, committed
//! and merged, kept as deltas are applied: a diff's base, a merge
//! request's sides and a checkout's commit read these rather than the log,
//! which a family loaded from its snapshot leaves unread (ADR 0117, #654).

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use silt_crdt::{InodeId, VersionVector};
use silt_types::{DeltaId, Frontier, GitOid, Lamport, ThreadId};

use crate::delta::{Author, ConvOp, Delta, GitOp, MrOp, Op, TurnMark};

/// What [`Marks`] keeps of one thread.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadMarks {
    /// The last id of the thread's last import that changed files.
    imported: Option<DeltaId>,
    /// The last id of its first scan: its imports before anything else
    /// changed a file of it.
    first_scan: Option<DeltaId>,
    /// Whether something other than an import changed its files, which
    /// ends its first scan.
    scanned: bool,
    /// Its prompts' marks, in the log's order.
    prompts: Vec<DeltaId>,
    /// [`thread_digest`] of its deltas.
    digest: u64,
}

impl ThreadMarks {
    /// The last id of the thread's last import that changed files.
    pub fn imported(&self) -> Option<DeltaId> {
        self.imported
    }

    /// The last id of the thread's first scan.
    pub fn first_scan_end(&self) -> Option<DeltaId> {
        self.first_scan
    }

    /// The first ids of its prompts' marks, in the log's order.
    pub fn prompts(&self) -> &[DeltaId] {
        &self.prompts
    }

    /// The thread's deltas told in a number, whatever order they came in.
    pub fn digest(&self) -> u64 {
        self.digest
    }
}

/// What the delta `id` adds to its thread's [`ThreadMarks::digest`]: a
/// server holding the same deltas of a thread finds the same sum, so it can
/// tell what a device computed of the thread is of the thread as it holds
/// it (#667).
pub fn thread_digest(id: DeltaId) -> u64 {
    const PRIME: u64 = 0x0100_0000_01b3;
    let bytes = id.actor.0.to_le_bytes().into_iter().chain(id.lamport.0.to_le_bytes());
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(PRIME))
}

/// A commit a thread was at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitMark {
    /// The first id of the delta that told of it.
    pub delta: DeltaId,
    /// Its last id.
    pub last: DeltaId,
    pub thread: ThreadId,
    pub commit: GitOid,
    /// The family's files start at it.
    pub genesis: bool,
}

/// How a merge request was merged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrMarks {
    /// The parents of the target's merge of it.
    pub merge_parents: Option<Frontier>,
    /// The target's delta approving it.
    pub approved: Option<DeltaId>,
}

/// A delta that changed a file: its first and last ids, which share an
/// actor, and the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Touch {
    first: DeltaId,
    last: Lamport,
    inode: InodeId,
}

/// A family's marks, found from its deltas as they're applied, or a
/// chunk at a time from a store's for a snapshot taken before they were
/// kept ([`super::Family::from_snapshot_unread_marked`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marks {
    threads: BTreeMap<ThreadId, ThreadMarks>,
    commits: Vec<CommitMark>,
    mrs: BTreeMap<DeltaId, MrMarks>,
    /// Which file each delta that changed one changed, in the log's order.
    touches: Vec<Touch>,
}

impl Marks {
    /// The marks of `deltas`, applied in order.
    pub(super) fn of<'a>(deltas: impl IntoIterator<Item = &'a Delta>) -> Self {
        let mut marks = Self::default();
        for delta in deltas {
            marks.record(delta);
        }
        marks
    }

    /// Takes in the next delta of the log.
    pub fn record(&mut self, delta: &Delta) {
        let thread = self.threads.entry(delta.thread).or_default();
        thread.digest = thread.digest.wrapping_add(thread_digest(delta.span.first()));
        if delta.op.changes_files() {
            let thread = self.threads.entry(delta.thread).or_default();
            if delta.author == Author::Import {
                thread.imported = Some(delta.span.last());
                if !thread.scanned {
                    thread.first_scan = Some(delta.span.last());
                }
            } else {
                thread.scanned = true;
            }
        }
        if let Some(inode) = delta.op.touched_inode(delta.span.first()) {
            self.touches.push(Touch { first: delta.span.first(), last: delta.span.last().lamport, inode });
        }
        match &delta.op {
            Op::Conv(ConvOp::Turn { mark: TurnMark::PromptSubmitted, .. }) => {
                self.threads.entry(delta.thread).or_default().prompts.push(delta.span.first());
            }
            Op::Git(GitOp::Genesis { commit, .. } | GitOp::Committed { commit, .. }) => self.commits.push(CommitMark {
                delta: delta.span.first(),
                last: delta.span.last(),
                thread: delta.thread,
                commit: *commit,
                genesis: matches!(delta.op, Op::Git(GitOp::Genesis { .. })),
            }),
            Op::Merge { mr: Some(mr), .. } => {
                let marks = self.mrs.entry(*mr).or_default();
                if marks.merge_parents.is_none() {
                    marks.merge_parents = Some(delta.parents.clone());
                }
            }
            Op::Mr(MrOp::Approved { mr }) => {
                let marks = self.mrs.entry(*mr).or_default();
                if marks.approved.is_none() {
                    marks.approved = Some(delta.span.first());
                }
            }
            _ => {}
        }
    }

    pub(super) fn thread(&self, thread: ThreadId) -> Option<&ThreadMarks> {
        self.threads.get(&thread)
    }

    pub(super) fn commits(&self) -> &[CommitMark] {
        &self.commits
    }

    pub(super) fn mr(&self, mr: DeltaId) -> Option<&MrMarks> {
        self.mrs.get(&mr)
    }

    /// The files a delta in one version and not the other changed.
    pub(super) fn touched_between(&self, before: &VersionVector, after: &VersionVector) -> HashSet<InodeId> {
        let differs = |id: DeltaId| before.contains(id) != after.contains(id);
        self.touches
            .iter()
            .filter(|touch| differs(touch.first) || differs(DeltaId::new(touch.first.actor, touch.last)))
            .map(|touch| touch.inode)
            .collect()
    }
}
