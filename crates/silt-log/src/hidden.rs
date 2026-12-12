//! What a diff leaves out: git's edits (ADR 0069), other agents' (ADR 0089),
//! or both.

use std::collections::BTreeMap;

use silt_types::{ActorId, DeltaId, Lamport};

use crate::delta::{Author, Delta};
use crate::git_made::{GitMade, is_file_edit};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hide {
    pub git: bool,
    pub others: bool,
}

impl Hide {
    pub fn any(self) -> bool {
        self.git || self.others
    }
}

/// The edits of a log a diff leaves out, as spans of ids.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hidden {
    /// Each span's last lamport, by its actor and first lamport.
    spans: BTreeMap<(ActorId, Lamport), Lamport>,
}

impl Hidden {
    /// `None` when nothing is to be hidden.
    pub fn of(log: &[Delta], hide: Hide) -> Option<Self> {
        if !hide.any() {
            return None;
        }
        let mut spans = if hide.git { GitMade::of(log).spans } else { BTreeMap::new() };
        if hide.others {
            spans.extend(
                log.iter()
                    .filter(|delta| matches!(delta.author, Author::Others { .. }) && is_file_edit(&delta.op))
                    .map(|delta| ((delta.span.actor, delta.span.start), delta.span.last().lamport)),
            );
        }
        Some(Self { spans })
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    pub fn contains(&self, id: DeltaId) -> bool {
        self.spans
            .range(..=(id.actor, id.lamport))
            .next_back()
            .is_some_and(|((actor, _), last)| *actor == id.actor && id.lamport <= *last)
    }
}

impl crate::Family {
    /// What a diff of this family leaves out, reading its log only when
    /// something is to be hidden: reading it decodes and keeps every delta
    /// a snapshot left unread (ADR 0188).
    pub fn hidden(&self, hide: Hide) -> Option<Hidden> {
        if !hide.any() {
            return None;
        }
        Hidden::of(self.log(), hide)
    }
}

#[cfg(test)]
mod tests {
    use silt_crdt::{InodeId, TextOp};
    use silt_types::{DeltaSpan, Frontier, ThreadId};

    use super::*;
    use crate::delta::{ConvOp, GitOp, Op, SessionRef};

    const ACTOR: ActorId = ActorId(1);

    fn delta(start: u64, author: Author, op: Op) -> Delta {
        let span = DeltaSpan::new(ACTOR, Lamport(start), op.units() as u64);
        Delta { span, parents: Frontier::root(), thread: ThreadId(1), author, time_ms: 0, op }
    }

    fn typed(text: &str) -> Op {
        Op::Text { inode: InodeId(DeltaId::new(ACTOR, Lamport(0))), op: TextOp::Insert { pos: 0, content: text.into() } }
    }

    #[test]
    fn other_agents_edits_and_gits_are_hidden_as_asked() {
        let session = |id: &str| SessionRef { agent: "claude".into(), id: id.into() };
        let tool = |tool: &str| Author::Agent { agent: "claude".into(), session: "mine".into(), tool_use_id: Some(tool.into()) };
        let log = [
            delta(10, tool("edit"), typed("mine")),
            delta(20, Author::Others { sessions: vec![session("theirs")] }, typed("theirs")),
            delta(30, Author::Agents { sessions: vec![session("mine"), session("theirs")] }, typed("either")),
            delta(40, tool("pull"), typed("pulled")),
            delta(50, Author::Others { sessions: vec![session("theirs")] }, Op::Conv(ConvOp::Title("t".into()))),
            delta(60, Author::User, Op::Git(GitOp::Rewrote { session: session("mine"), tool_use_id: "pull".into() })),
        ];
        let id = |lamport| DeltaId::new(ACTOR, Lamport(lamport));
        assert_eq!(Hidden::of(&log, Hide::default()), None);
        let others = Hidden::of(&log, Hide { git: false, others: true }).expect("hides");
        assert!(others.contains(id(20)) && others.contains(id(25)));
        assert!(!others.contains(id(10)) && !others.contains(id(30)) && !others.contains(id(40)) && !others.contains(id(50)));
        let git = Hidden::of(&log, Hide { git: true, others: false }).expect("hides");
        assert!(git.contains(id(40)) && !git.contains(id(20)));
        let both = Hidden::of(&log, Hide { git: true, others: true }).expect("hides");
        assert!(both.contains(id(40)) && both.contains(id(20)) && !both.contains(id(10)) && !both.contains(id(30)));
    }

    #[test]
    fn a_family_reads_its_log_to_hide_only_when_something_is_hidden() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut family = crate::Family::new();
        let said = family.delta(ACTOR, ThreadId(1), Author::User, 0, Frontier::root(), Op::Conv(ConvOp::Title("t".into())));
        let last = said.span.first();
        family.apply(said.clone(), &mut std::collections::HashMap::new()).expect("applies");
        let files = crate::MemoryFiles::default();
        let snapshot = family.snapshot().expect("encodes");
        files.store(&snapshot);
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reads);
        let read: crate::ReadCovered = Box::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            vec![said.clone()]
        });
        let unread =
            crate::Family::from_snapshot_unread(&snapshot.data, crate::SNAPSHOT_FORMAT, 1, last, read, Some(files.reader()))
                .expect("the snapshot covers it");
        assert_eq!(unread.hidden(Hide::default()), None);
        assert_eq!(reads.load(Ordering::SeqCst), 0, "nothing hidden, nothing read");
        assert_eq!(unread.hidden(Hide { git: true, others: false }), Some(Hidden::default()));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }
}
