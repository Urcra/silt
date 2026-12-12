//! Where in its log a family's threads were imported, prompted, committed
//! and merged, kept as deltas are applied: a diff's base, a merge
//! request's sides and a checkout's commit read these rather than the log,
//! which a family loaded from its snapshot leaves unread (ADR 0117, #654).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use silt_types::{DeltaId, Frontier, GitOid, ThreadId};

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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Marks {
    threads: BTreeMap<ThreadId, ThreadMarks>,
    commits: Vec<CommitMark>,
    mrs: BTreeMap<DeltaId, MrMarks>,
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

    pub(super) fn record(&mut self, delta: &Delta) {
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
}
