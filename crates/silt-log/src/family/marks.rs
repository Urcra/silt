//! Where in its log a family's threads were imported, prompted, committed
//! and merged, kept as deltas are applied: a diff's base, a merge
//! request's sides and a checkout's commit read these rather than the log,
//! which a family loaded from its snapshot leaves unread (ADR 0117, #654).

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use silt_crdt::{InodeId, VersionVector};
use silt_types::{ActorId, DeltaId, Frontier, GitOid, Lamport, MemberPath, ThreadId};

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
    /// Its stop marks and its agents' deltas, in the log's order: where
    /// each turn ended, found without the log (#852).
    ends: Vec<EndMark>,
}

/// A delta of a thread that may end one of its turns: a stop mark, or an
/// agent's delta, which a turn's end takes in when it comes after the turn's
/// stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndMark {
    pub first: DeltaId,
    pub last: Lamport,
    pub stop: bool,
    /// Whether an agent made it.
    pub agent: bool,
}

impl EndMark {
    pub fn last(&self) -> DeltaId {
        DeltaId::new(self.first.actor, self.last)
    }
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

    /// Its stop marks and its agents' deltas, in the log's order.
    pub fn ends(&self) -> &[EndMark] {
        &self.ends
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
    /// The family's files start at it, or a member's do.
    pub genesis: bool,
    /// The member of a multi-repo project whose repository has it (ADR 0225).
    pub member: Option<MemberPath>,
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

/// The touches, each held in 32 bytes rather than a [`Touch`]'s 80: a
/// family has few actors, so each is named by its place in `actors`. A long
/// family has one for each delta that changed a file (ADR 0199). Encoded as
/// the [`Touch`]es they stand for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Touches {
    actors: Vec<ActorId>,
    held: Vec<HeldTouch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeldTouch {
    first: Lamport,
    last: Lamport,
    inode: Lamport,
    actor: u32,
    inode_actor: u32,
}

impl Touches {
    fn actor(&mut self, actor: ActorId) -> u32 {
        let at = match self.actors.iter().rposition(|known| *known == actor) {
            Some(at) => at,
            None => {
                self.actors.push(actor);
                self.actors.len() - 1
            }
        };
        u32::try_from(at).expect("fewer than 2^32 actors")
    }

    fn push(&mut self, touch: Touch) {
        let actor = self.actor(touch.first.actor);
        let inode_actor = self.actor(touch.inode.0.actor);
        self.held.push(HeldTouch {
            first: touch.first.lamport,
            last: touch.last,
            inode: touch.inode.0.lamport,
            actor,
            inode_actor,
        });
    }

    fn iter(&self) -> impl Iterator<Item = Touch> + '_ {
        self.held.iter().map(|held| Touch {
            first: DeltaId::new(self.actors[held.actor as usize], held.first),
            last: held.last,
            inode: InodeId(DeltaId::new(self.actors[held.inode_actor as usize], held.inode)),
        })
    }

    fn shrink_to_fit(&mut self) {
        self.held.shrink_to_fit();
        self.actors.shrink_to_fit();
    }
}

impl Serialize for Touches {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Touches {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visit;
        impl<'de> serde::de::Visitor<'de> for Visit {
            type Value = Touches;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a family's touches")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Touches, A::Error> {
                let mut touches = Touches::default();
                if let Some(len) = seq.size_hint() {
                    touches.held.reserve_exact(len.min(1 << 20));
                }
                while let Some(touch) = seq.next_element::<Touch>()? {
                    touches.push(touch);
                }
                Ok(touches)
            }
        }
        deserializer.deserialize_seq(Visit)
    }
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
    touches: Touches,
    /// The deltas of every thread's comments, in the log's order: a
    /// thread's page lists them as it opens, which read the whole log back
    /// from the store for them. A snapshot keeps them after the marks.
    #[serde(skip)]
    comments: Comments,
}

/// The comments' deltas, unset from a snapshot taken before they were
/// kept until they're found in the log, once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Comments(OnceLock<Vec<Delta>>);

impl Default for Comments {
    fn default() -> Self {
        Self(OnceLock::from(Vec::new()))
    }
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

    /// Holds what it decoded at its length: decoding grew it to up to
    /// twice that (ADR 0199).
    pub(super) fn shrink_to_fit(&mut self) {
        self.touches.shrink_to_fit();
        self.commits.shrink_to_fit();
        if let Some(comments) = self.comments.0.get_mut() {
            comments.shrink_to_fit();
        }
        for thread in self.threads.values_mut() {
            thread.prompts.shrink_to_fit();
            thread.ends.shrink_to_fit();
        }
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
        let stop = matches!(delta.op, Op::Conv(ConvOp::Turn { mark: TurnMark::Stopped, .. }));
        let agent = matches!(delta.author, Author::Agent { .. } | Author::Agents { .. });
        if stop || agent {
            let end = EndMark { first: delta.span.first(), last: delta.span.last().lamport, stop, agent };
            self.threads.entry(delta.thread).or_default().ends.push(end);
        }
        if let Some(inode) = delta.op.touched_inode(delta.span.first()) {
            self.touches.push(Touch { first: delta.span.first(), last: delta.span.last().lamport, inode });
        }
        match &delta.op {
            Op::Conv(ConvOp::Turn { mark: TurnMark::PromptSubmitted, .. }) => {
                self.threads.entry(delta.thread).or_default().prompts.push(delta.span.first());
            }
            Op::Git(
                op @ (GitOp::Genesis { commit, .. }
                | GitOp::Committed { commit, .. }
                | GitOp::MemberGenesis { commit, .. }
                | GitOp::MemberCommitted { commit, .. }),
            ) => self.commits.push(CommitMark {
                delta: delta.span.first(),
                last: delta.span.last(),
                thread: delta.thread,
                commit: *commit,
                genesis: matches!(op, GitOp::Genesis { .. } | GitOp::MemberGenesis { .. }),
                member: op.member().cloned(),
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
            Op::Comment(_) => {
                if let Some(comments) = self.comments.0.get_mut() {
                    comments.push(delta.clone());
                }
            }
            _ => {}
        }
    }

    /// The deltas of the family's comments, found in `log`, the whole log
    /// as read, the first time when these marks were read from a snapshot
    /// taken before they were kept.
    pub(super) fn comments<'a>(&self, log: impl FnOnce() -> std::borrow::Cow<'a, [Delta]>) -> &[Delta] {
        self.comments.0.get_or_init(|| log().iter().filter(|delta| matches!(delta.op, Op::Comment(_))).cloned().collect())
    }

    /// Sets the comments' deltas, as a snapshot keeps them apart from the
    /// rest of the marks; none to find them in the log when first asked for.
    pub(super) fn set_comments(&mut self, comments: Option<Vec<Delta>>) {
        self.comments = Comments(comments.map_or_else(OnceLock::new, OnceLock::from));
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

/// Finds the marks of the deltas a snapshot covers, from where they're
/// stored, for a snapshot taken before marks were kept. It may be called
/// more than once.
pub type ReadMarks = Arc<dyn Fn() -> Marks + Send + Sync>;

/// A family's marks, or how to find those of the deltas its snapshot
/// covers when it was taken before marks were kept: found the first time
/// something asks, as reading every stored delta takes a while (#710).
#[derive(Clone)]
pub(super) struct LazyMarks {
    known: OnceLock<Marks>,
    /// The deltas the reader covers, and the reader.
    unread: Option<(usize, ReadMarks)>,
}

impl Default for LazyMarks {
    fn default() -> Self {
        Self::known(Marks::default())
    }
}

impl std::fmt::Debug for LazyMarks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("LazyMarks").field("known", &self.known.get().is_some()).finish()
    }
}

impl LazyMarks {
    pub(super) fn known(marks: Marks) -> Self {
        Self { known: OnceLock::from(marks), unread: None }
    }

    /// Marks found by `read` for the first `covered` deltas, and those
    /// after them taken from the log when they're first asked for.
    pub(super) fn unread(covered: usize, read: ReadMarks) -> Self {
        Self { known: OnceLock::new(), unread: Some((covered, read)) }
    }

    pub(super) fn is_known(&self) -> bool {
        self.known.get().is_some()
    }

    /// The reader and what it covers, while the marks aren't known.
    pub(super) fn reader(&self) -> Option<(usize, ReadMarks)> {
        self.unread.clone().filter(|_| !self.is_known())
    }

    /// The marks, found with `after`, the deltas after those covered, the
    /// first time.
    pub(super) fn get<'a>(&self, after: impl FnOnce(usize) -> &'a [Delta]) -> &Marks {
        self.known.get_or_init(|| {
            let (covered, read) = self.unread.as_ref().expect("marks are known or can be read");
            Self::with_after(read(), after(*covered))
        })
    }

    /// Takes the marks found for the covered deltas elsewhere, unless
    /// they're known by now.
    pub(super) fn give<'a>(&mut self, covered: usize, marks: Marks, after: impl FnOnce(usize) -> &'a [Delta]) {
        if self.is_known() || self.unread.as_ref().is_none_or(|(expected, _)| *expected != covered) {
            return;
        }
        let _ = self.known.set(Self::with_after(marks, after(covered)));
    }

    fn with_after(mut marks: Marks, after: &[Delta]) -> Marks {
        for delta in after {
            marks.record(delta);
        }
        marks
    }

    pub(super) fn record(&mut self, delta: &Delta) {
        if let Some(marks) = self.known.get_mut() {
            marks.record(delta);
        }
    }
}

#[cfg(test)]
mod touches_tests {
    use super::*;

    #[test]
    fn touches_are_held_small_and_encode_as_the_touches_they_stand_for() {
        assert_eq!(std::mem::size_of::<HeldTouch>(), 32);
        let id = |actor, lamport| DeltaId::new(ActorId(actor), Lamport(lamport));
        let listed = vec![
            Touch { first: id(1, 3), last: Lamport(3), inode: InodeId(id(1, 0)) },
            Touch { first: id(7, 9), last: Lamport(12), inode: InodeId(id(1, 0)) },
            Touch { first: id(1, 20), last: Lamport(20), inode: InodeId(id(7, 9)) },
        ];
        let mut touches = Touches::default();
        for touch in &listed {
            touches.push(*touch);
        }
        assert_eq!(touches.actors.len(), 2);
        assert_eq!(touches.iter().collect::<Vec<_>>(), listed);
        let encoded = postcard::to_allocvec(&touches).expect("encodes");
        assert_eq!(encoded, postcard::to_allocvec(&listed).expect("encodes"));
        let decoded: Touches = postcard::from_bytes(&encoded).expect("decodes");
        assert_eq!(decoded, touches);
    }
}
