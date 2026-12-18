//! What the server derives from deltas to answer search and in-flight
//! queries (ADR 0011). It has no git blobs, so it can't project file text;
//! paths come from tree operations alone, later stamps winning.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use silt_agents::Entry;
use silt_agents::history::HistoryReader;
use silt_crdt::{InodeId, InodeKind, Parent};
use silt_log::{CommentOp, ConvOp, Delta, GitOp, MrOp, Op, TurnMark};
use silt_types::{ActorId, BlobHash, DeltaId, FamilyId, Lamport, ThreadId};
use sqlx::{QueryBuilder, Sqlite, Transaction};

/// One inode's latest placement.
#[derive(Debug, Clone)]
struct Placement {
    parent: Parent,
    name: String,
    stamp: (Lamport, ActorId),
    dir: bool,
}

/// What a family's room holds of the index while it's loaded, worked out
/// from its deltas as it loads (ADR 0183).
#[derive(Debug, Default)]
pub(crate) struct FamilyIndex {
    placements: HashMap<InodeId, Placement>,
    transcripts: HistoryReader,
    /// ACP session id -> resolved agent id from `"t":"session"` records.
    acp_agents: HashMap<String, String>,
    /// Each fork's source.
    forks: HashMap<ThreadId, ThreadId>,
    /// Each thread's own history, as the hosted app pages through it.
    histories: HashMap<ThreadId, History>,
}

/// What is answered of a family without its room: kept in the database
/// beside the search index, and read at a start instead of the deltas
/// (ADR 0183). Changing what it holds bumps [`DIGEST_VERSION`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Digest {
    /// The room's `seq`.
    pub(crate) seq: u64,
    /// Every thread with deltas in the family.
    pub(crate) threads: BTreeMap<ThreadId, ThreadDigest>,
    /// The family's merge requests' deltas, as [`silt_log::merge_requests_in`] reads them.
    pub(crate) requests: Vec<Delta>,
    /// Who took part in each comment, its author first, by the comment's id.
    comments: BTreeMap<DeltaId, Vec<String>>,
    /// Each reply's comment.
    reply_roots: BTreeMap<DeltaId, DeltaId>,
    /// One of its threads showed a doc or a sheet, whose text a search reads.
    pub(crate) edited: bool,
    /// One of its threads showed an artifact.
    pub(crate) artifacts: bool,
}

/// What the hosted app's thread list shows of a thread, from its own deltas.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ThreadDigest {
    /// The latest title it was given.
    pub(crate) title: Option<String>,
    /// The first line of its first prompt, as a title shows it.
    pub(crate) first_line: Option<String>,
    pub(crate) forked_from: Option<ThreadId>,
    /// The agent of its latest transcript line, as recorded.
    pub(crate) agent: Option<String>,
    /// That line's session, and the account each session runs on (ADR 0230).
    #[serde(default)]
    pub(crate) session: Option<String>,
    #[serde(default)]
    pub(crate) accounts: BTreeMap<String, String>,
    /// Prompts and replies.
    pub(crate) messages: usize,
    pub(crate) edits: usize,
    /// Someone else wrote to it.
    pub(crate) shared: bool,
    /// Its latest activity.
    pub(crate) active_ms: Option<i64>,
    /// Its latest delta of any kind.
    pub(crate) moved_ms: Option<i64>,
    /// The agent whose cloud it runs in, and its id there.
    pub(crate) cloud: Option<(String, String)>,
    /// It pulled from another thread.
    pub(crate) pulled: bool,
    /// Its turns so far.
    pub(crate) turns: usize,
    /// Counts changes to its own history: entries added, or rewound.
    pub(crate) history_version: usize,
    /// Its deltas told in a number, as a device's
    /// [`silt_log::ThreadMarks::digest`] tells those it holds (ADR 0192).
    pub(crate) marks: u64,
    /// Generic key-value labels recorded in the thread's log (ADR 0221).
    #[serde(default)]
    pub(crate) labels: BTreeMap<String, String>,
}

/// The version of what [`Digest`] holds; a digest of another is worked out
/// again from its family's deltas.
pub(crate) const DIGEST_VERSION: i64 = 7;

/// What a title shows of a first prompt.
pub(crate) fn first_line(prompt: &str) -> String {
    prompt.lines().next().unwrap_or_default().chars().take(80).collect()
}

impl ThreadDigest {
    /// As [`crate::browse::title`] works it out from the thread's deltas.
    pub(crate) fn title(&self) -> Option<String> {
        self.title
            .clone()
            .or_else(|| self.first_line.clone())
            .or_else(|| self.forked_from.map(|from| format!("Fork of {}", from.short())))
    }
}

/// What the server derives from every family's digest, for what's asked
/// across families.
#[derive(Debug, Default)]
pub(crate) struct Index {
    families: HashMap<FamilyId, Digest>,
    /// Each merge request's fork, by the request's id.
    requests: HashMap<DeltaId, ThreadId>,
    /// Each merge request's target, by the request's id.
    targets: HashMap<DeltaId, ThreadId>,
    /// Each fork's source.
    forks: HashMap<ThreadId, ThreadId>,
    /// Counts changes to `forks`, which visibility is worked out from.
    pub(crate) forks_version: u64,
    /// Who took part in each comment, its author first, by the comment's id.
    comment_people: HashMap<DeltaId, Vec<String>>,
    /// Each reply's comment.
    reply_roots: HashMap<DeltaId, DeltaId>,
    /// Through which stored `seq` each family's deltas are indexed, written
    /// or on their way.
    through: HashMap<FamilyId, i64>,
    /// Families with deltas the index has nothing of yet.
    pending: HashSet<FamilyId>,
}

/// A thread's own history entries, its turns and what reverts rewound,
/// kept as its deltas come in rather than read from all of them for each
/// page the hosted app shows (ADR 0034).
#[derive(Debug, Clone, Default)]
pub(crate) struct History {
    /// Each entry with its delta, in order; its index and whether it was
    /// rewound are set as a page is read.
    pub(crate) entries: Vec<(DeltaId, silt_proto::view::HistoryEntry)>,
    /// When each of the thread's turns began.
    pub(crate) prompts: Vec<i64>,
    /// The thread's own conversation, in order, where reverts find the
    /// turn they go back to.
    conversation: Vec<DeltaId>,
    positions: HashMap<DeltaId, usize>,
    pub(crate) rewound: HashSet<DeltaId>,
    /// It pulled from another thread, so its history reaches past its own
    /// deltas.
    pub(crate) pulled: bool,
}

impl History {
    /// Takes in one of the thread's conversation deltas, returning those of
    /// its deltas a revert rewound.
    fn take(&mut self, delta: &Delta, conv: &ConvOp) -> Vec<DeltaId> {
        let id = delta.span.first();
        self.positions.insert(id, self.conversation.len());
        self.conversation.push(id);
        match conv {
            ConvOp::Merged { from, title, summary, .. } => {
                let shown = crate::browse::merged_text(*from, title, summary);
                self.entries.push((id, crate::browse::history_entry(shown, delta.thread, delta.time_ms)));
            }
            ConvOp::Turn { mark: TurnMark::PromptSubmitted, .. } => self.prompts.push(delta.time_ms),
            // As `silt_log::rewound_in` finds them.
            ConvOp::Rewound { to } => {
                if let Some(from) = self.positions.get(to).copied() {
                    let at = self.conversation.len() - 1;
                    let rewound = &self.conversation[from + 1..at];
                    self.rewound.extend(rewound.iter().copied());
                    return rewound.to_vec();
                }
            }
            _ => {}
        }
        Vec::new()
    }
}

/// A row to write for a delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Row {
    Text {
        thread: ThreadId,
        kind: String,
        body: String,
        time_ms: i64,
    },
    Touch {
        thread: ThreadId,
        path: String,
        time_ms: i64,
    },
    Activity {
        thread: ThreadId,
        time_ms: i64,
        branch: Option<String>,
    },
    Merged {
        thread: ThreadId,
    },
    /// A delta that references a blob: whoever may read it may fetch the blob.
    Blob {
        blob: BlobHash,
        family: FamilyId,
        delta: DeltaId,
    },
    /// An entry of a thread's own history, at `index` (ADR 0183).
    Entry {
        thread: ThreadId,
        index: usize,
        delta: DeltaId,
        entry: Box<silt_proto::view::HistoryEntry>,
        /// The thread's history version it was added at.
        changed: usize,
    },
    /// Those of a thread's deltas a revert rewound.
    Rewound {
        thread: ThreadId,
        deltas: Vec<DeltaId>,
        changed: usize,
    },
    /// A turn, commit, fork, merge request or merge, as the graph shows it.
    Graph(Box<GraphEvent>),
    /// Per-message token usage derived from an agent transcript (ADR 0223).
    Usage(Box<UsageRow>),
}

/// One message's token usage as written to the server's `usage_rows` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsageRow {
    pub(crate) thread: ThreadId,
    pub(crate) message_key: String,
    pub(crate) family: FamilyId,
    pub(crate) side: String,
    pub(crate) time_ms: i64,
    pub(crate) agent: String,
    pub(crate) model: Option<String>,
    pub(crate) input_tokens: u64,
    pub(crate) cache_read_tokens: u64,
    pub(crate) cache_write_tokens: u64,
    pub(crate) cache_write_1h_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) reasoning_tokens: u64,
    pub(crate) cost_micros: Option<u64>,
    pub(crate) is_local: bool,
}

/// One event of the history graph (ADR 0029), as `silt_log::graph_of` finds
/// it and the hosted app shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GraphEvent {
    pub(crate) family: FamilyId,
    pub(crate) thread: ThreadId,
    pub(crate) delta: DeltaId,
    pub(crate) time_ms: i64,
    pub(crate) kind: &'static str,
    pub(crate) turn: Option<usize>,
    pub(crate) text: String,
    pub(crate) other: Option<String>,
    /// A request's id, whose status is read as the graph is.
    pub(crate) mr: Option<DeltaId>,
}

impl Digest {
    /// Takes in a delta of the family, as its room takes it, and returns
    /// the rows it adds to the index, when `emit`: a delta indexed before
    /// is taken in again only to work out what the room holds.
    pub(crate) fn observe(&mut self, held: &mut FamilyIndex, family: FamilyId, delta: &Delta, emit: bool) -> Vec<Row> {
        self.seq += 1;
        let thread = delta.thread;
        let time_ms = delta.time_ms;
        let mut rows = Vec::new();
        let own = self.threads.entry(thread).or_default();
        own.moved_ms = own.moved_ms.max(Some(time_ms));
        if delta.op.is_activity() {
            own.active_ms = own.active_ms.max(Some(time_ms));
        }
        if matches!(delta.author, silt_log::Author::Others { .. }) {
            own.shared = true;
        }
        own.marks = own.marks.wrapping_add(silt_log::thread_digest(delta.span.first()));
        if emit && let Some(blob) = delta.blob() {
            rows.push(Row::Blob { blob, family, delta: delta.span.first() });
        }
        let entries_before = held.histories.get(&thread).map_or(0, |history| history.entries.len());
        let rewound = match &delta.op {
            Op::Conv(conv) => held.histories.entry(thread).or_default().take(delta, conv),
            _ => Vec::new(),
        };
        if let Op::Merge { mr: None, .. } = delta.op {
            held.histories.entry(thread).or_default().pulled = true;
            own.pulled = true;
        }
        let active_ms = if delta.op.is_activity() { time_ms } else { 0 };
        let mut activity = Row::Activity { thread, time_ms: active_ms, branch: None };
        let stamp = (delta.span.first().lamport, delta.span.actor);
        let placements = &mut held.placements;
        let touched = match &delta.op {
            Op::Create { kind, parent, name, .. } => {
                let inode = InodeId(delta.span.first());
                placements.insert(inode, Placement { parent: *parent, name: name.clone(), stamp, dir: *kind == InodeKind::Dir });
                Some(inode)
            }
            Op::Move { inode, parent, name } => {
                if let Some(placement) = placements.get_mut(inode).filter(|placement| placement.stamp < stamp) {
                    placement.parent = *parent;
                    placement.name.clone_from(name);
                    placement.stamp = stamp;
                }
                Some(*inode)
            }
            Op::Delete { inode } | Op::Text { inode, .. } | Op::SetContent { inode, .. } | Op::SetExecutable { inode, .. } => {
                if let Op::Text { .. } = delta.op {
                    own.edits += 1;
                }
                Some(*inode)
            }
            Op::Conv(ConvOp::Native { session, file, line }) => {
                if session.agent == silt_agents::acp::AGENT
                    && let Some((agent_id, _)) = silt_agents::acp::session_of(line)
                    && !agent_id.is_empty()
                {
                    held.acp_agents.insert(session.id.clone(), agent_id);
                }
                let side = match file {
                    silt_log::SessionFile::Main => None,
                    silt_log::SessionFile::Subagent(name) => Some(name.as_str()),
                };
                let effective_agent = if session.agent == silt_agents::acp::AGENT {
                    held.acp_agents.get(&session.id).cloned().unwrap_or_else(|| session.agent.clone())
                } else {
                    session.agent.clone()
                };
                own.agent = Some(session.agent.clone());
                if own.session.as_deref() != Some(session.id.as_str()) {
                    own.session = Some(session.id.clone());
                }
                let usage_time_ms = silt_agents::time::line_time(line).unwrap_or(time_ms);
                let shown = held.transcripts.line_with(&session.agent, &session.id, side, line, |entry| {
                    // A subagent's prompts and replies aren't the thread's own.
                    if side.is_none() {
                        match entry {
                            Entry::User { .. } => {
                                own.messages += 1;
                                if own.first_line.is_none() {
                                    own.first_line = Some(first_line(&entry.searchable_text().unwrap_or_default()));
                                }
                            }
                            Entry::Assistant { .. } => own.messages += 1,
                            _ => {}
                        }
                    }
                    if emit && let Some(body) = entry.indexed_text().filter(|body| !body.trim().is_empty()) {
                        rows.push(Row::Text { thread, kind: entry.kind().to_owned(), body, time_ms });
                    }
                });
                let history = held.histories.entry(thread).or_default();
                for shown in shown {
                    if emit && let Some(usage) = shown.usage.as_ref() {
                        let side_str = shown.side.as_deref().unwrap_or("");
                        let msg_part =
                            if usage.message.is_empty() { delta.span.first().to_string() } else { usage.message.clone() };
                        rows.push(Row::Usage(Box::new(UsageRow {
                            thread,
                            message_key: format!("{}:{}:{}", session.id, side_str, msg_part),
                            family,
                            side: side_str.to_owned(),
                            time_ms: usage_time_ms,
                            agent: effective_agent.clone(),
                            model: usage.model.clone(),
                            input_tokens: usage.input,
                            cache_read_tokens: usage.cache_read,
                            cache_write_tokens: usage.cache_write,
                            cache_write_1h_tokens: usage.cache_write_1h,
                            output_tokens: usage.output,
                            reasoning_tokens: usage.reasoning,
                            cost_micros: usage.cost_micros,
                            is_local: usage.local,
                        })));
                    }
                    let entry = crate::browse::history_entry(shown, thread, time_ms);
                    if let Some(artifact) = entry.artifact.as_ref().filter(|artifact| !artifact.inline) {
                        self.artifacts = true;
                        self.edited |= matches!(artifact.kind.as_str(), "doc" | "sheet");
                    }
                    history.entries.push((delta.span.first(), entry));
                }
                None
            }
            Op::Conv(ConvOp::Title(title)) => {
                own.title = Some(title.clone());
                None
            }
            Op::Conv(ConvOp::SessionAccount { session, account }) => {
                own.accounts.insert(session.id.clone(), account.clone());
                None
            }
            Op::Conv(ConvOp::Label { key, value }) => {
                if silt_log::is_valid_label_key(key) && value.as_deref().is_none_or(silt_log::is_valid_label_value) {
                    match value {
                        Some(value) => {
                            if own.labels.contains_key(key) || own.labels.len() < silt_log::MAX_LABELS {
                                own.labels.insert(key.clone(), value.clone());
                            }
                        }
                        None => {
                            own.labels.remove(key);
                        }
                    }
                }
                None
            }
            Op::Conv(conv @ (ConvOp::CloudSession { .. } | ConvOp::CloudThread { .. })) => {
                if own.cloud.is_none() {
                    own.cloud = silt_proto::view::cloud_of(conv);
                }
                None
            }
            Op::Conv(ConvOp::Merged { title, summary, .. }) => {
                if emit {
                    rows.push(Row::Text { thread, kind: "merge".into(), body: format!("{title}\n{summary}"), time_ms });
                }
                None
            }
            Op::Mr(op) => {
                match op {
                    MrOp::Opened { title, summary, .. } if emit => {
                        rows.push(Row::Text { thread, kind: "merge".into(), body: format!("{title}\n{summary}"), time_ms });
                    }
                    MrOp::Approved { mr } if emit => {
                        if let Some(fork) =
                            self.requests.iter().find(|opened| opened.span.first() == *mr).map(|opened| opened.thread)
                        {
                            rows.push(Row::Merged { thread: fork });
                        }
                    }
                    _ => {}
                }
                self.requests.push(delta.clone());
                None
            }
            Op::Fork { from } => {
                own.forked_from.get_or_insert(*from);
                held.forks.insert(thread, *from);
                None
            }
            Op::Comment(CommentOp::Added { by, .. }) => {
                self.comments.entry(delta.span.first()).or_default().insert(0, by.clone());
                None
            }
            Op::Comment(CommentOp::Replied { parent, by, .. }) => {
                let root = self.reply_roots.get(parent).copied().unwrap_or(*parent);
                self.reply_roots.insert(delta.span.first(), root);
                let people = self.comments.entry(root).or_default();
                if !people.contains(by) {
                    people.push(by.clone());
                }
                None
            }
            Op::Git(GitOp::Genesis { branch, .. } | GitOp::Committed { branch, .. }) => {
                activity = Row::Activity { thread, time_ms: active_ms, branch: branch.clone() };
                None
            }
            _ => None,
        };
        let graph = |kind, turn, text, other, mr| {
            Row::Graph(Box::new(GraphEvent { family, thread, delta: delta.span.first(), time_ms, kind, turn, text, other, mr }))
        };
        let event = match &delta.op {
            Op::Conv(ConvOp::Turn { mark: TurnMark::PromptSubmitted, .. }) => {
                let own = self.threads.entry(thread).or_default();
                own.turns += 1;
                // The latest prompt said at or before the mark, as `/turns` finds it.
                let prompt = held.histories.get(&thread).and_then(|history| {
                    history.entries.iter().rev().find(|(_, entry)| {
                        silt_proto::view::opens_turn(&entry.kind) && entry.side.is_none() && entry.time_ms <= time_ms
                    })
                });
                let text = prompt.map(|(_, entry)| entry.text.lines().next().unwrap_or_default().chars().take(120).collect());
                Some(graph("turn", Some(own.turns), text.unwrap_or_default(), None, None))
            }
            Op::Git(GitOp::Committed { commit, .. }) => {
                let turns = self.threads.get(&thread).map_or(0, |own| own.turns);
                Some(graph("commit", (turns > 0).then_some(turns), commit.to_string(), None, None))
            }
            Op::Fork { from } => Some(graph("fork", None, format!("forked from {}", from.short()), Some(from.to_string()), None)),
            Op::Mr(MrOp::Opened { target, title, .. }) => {
                Some(graph("request", None, title.clone(), Some(target.to_string()), Some(delta.span.first())))
            }
            Op::Conv(ConvOp::Merged { from, title, .. }) => {
                Some(graph("merge", None, title.clone(), Some(from.to_string()), None))
            }
            _ => None,
        };
        let entries_after = held.histories.get(&thread).map_or(0, |history| history.entries.len());
        let mut changed = 0;
        if entries_after > entries_before || !rewound.is_empty() {
            let own = self.threads.entry(thread).or_default();
            own.history_version += 1;
            changed = own.history_version;
        }
        if !emit {
            return rows;
        }
        rows.extend(event);
        if !rewound.is_empty() {
            rows.push(Row::Rewound { thread, deltas: rewound, changed });
        }
        if let Some(history) = held.histories.get(&thread) {
            for (index, (id, entry)) in history.entries.iter().enumerate().skip(entries_before) {
                rows.push(Row::Entry { thread, index, delta: *id, entry: Box::new(entry.clone()), changed });
            }
        }
        rows.insert(0, activity);
        let file = touched.filter(|inode| held.placements.get(inode).is_some_and(|placement| !placement.dir));
        if let Some(path) = file.and_then(|inode| held.path(inode)) {
            rows.push(Row::Touch { thread, path, time_ms });
        }
        rows
    }

    /// The family's merge requests, as its deltas tell them.
    pub(crate) fn merge_requests(&self) -> Vec<silt_log::MergeRequest> {
        silt_log::merge_requests_in(&self.requests)
    }

    /// Whether `viewer` may read every delta of the family, so the digest
    /// answers for them as the room would.
    pub(crate) fn whole_for(&self, family: FamilyId, viewer: &crate::visibility::Viewer) -> bool {
        viewer.reads_whole(family.0, self.threads.keys().copied())
    }
}

impl FamilyIndex {
    pub(crate) fn history(&self, thread: ThreadId) -> Option<&History> {
        self.histories.get(&thread)
    }

    /// The capabilities the latest version of artifact `id` declares, in
    /// `thread` or what it was forked from (ADR 0072).
    pub(crate) fn artifact_capabilities(&self, thread: ThreadId, id: &str) -> Option<silt_proto::artifact::Capabilities> {
        let mut at = thread;
        for _ in 0..64 {
            let latest = self.histories.get(&at).and_then(|history| {
                history
                    .entries
                    .iter()
                    .filter_map(|(_, entry)| entry.artifact.as_ref())
                    .filter(|artifact| artifact.id == id)
                    .max_by_key(|artifact| artifact.version)
            });
            if let Some(latest) = latest {
                return latest.capabilities.clone();
            }
            at = *self.forks.get(&at)?;
        }
        None
    }

    fn path(&self, inode: InodeId) -> Option<String> {
        let mut names = Vec::new();
        let mut at = inode;
        // A move cycle can't happen in the real tree, but the server only
        // keeps the latest placement of each inode, so bound the walk.
        for _ in 0..256 {
            let placement = self.placements.get(&at)?;
            names.push(placement.name.as_str());
            match placement.parent {
                Parent::Root => {
                    names.reverse();
                    return Some(names.join("/"));
                }
                Parent::Trash => return None,
                Parent::Dir(parent) => at = parent,
            }
        }
        None
    }
}

impl Index {
    /// Takes a family's digest as it now stands, after a push or a load.
    pub(crate) fn absorb(&mut self, family: FamilyId, digest: Digest) {
        for (thread, own) in &digest.threads {
            if let Some(from) = own.forked_from
                && self.forks.insert(*thread, from) != Some(from)
            {
                self.forks_version += 1;
            }
        }
        for opened in &digest.requests {
            if let Op::Mr(MrOp::Opened { target, .. }) = &opened.op {
                self.requests.insert(opened.span.first(), opened.thread);
                self.targets.insert(opened.span.first(), *target);
            }
        }
        self.comment_people.extend(digest.comments.iter().map(|(id, people)| (*id, people.clone())));
        self.reply_roots.extend(digest.reply_roots.iter().map(|(reply, root)| (*reply, *root)));
        self.pending.remove(&family);
        self.families.insert(family, digest);
    }

    /// Notes families with deltas the index has nothing of yet.
    pub(crate) fn pend(&mut self, families: impl IntoIterator<Item = FamilyId>) {
        self.pending.extend(families);
    }

    pub(crate) fn is_pending(&self, family: FamilyId) -> bool {
        self.pending.contains(&family)
    }

    pub(crate) fn pending(&self) -> Vec<FamilyId> {
        let mut pending: Vec<FamilyId> = self.pending.iter().copied().collect();
        pending.sort();
        pending
    }

    /// Whether the server has deltas of `family`, indexed or not yet.
    pub(crate) fn knows(&self, family: FamilyId) -> bool {
        self.families.contains_key(&family) || self.pending.contains(&family)
    }

    /// Forgets the families a purge dropped, and works out again what is
    /// derived across families from those left.
    pub(crate) fn rebuild(&mut self, dropped: &[FamilyId]) {
        let mut families = std::mem::take(&mut self.families);
        let mut through = std::mem::take(&mut self.through);
        let mut pending = std::mem::take(&mut self.pending);
        for family in dropped {
            families.remove(family);
            through.remove(family);
            pending.remove(family);
        }
        let version = self.forks_version + 1;
        *self = Self::default();
        for (family, digest) in families {
            self.absorb(family, digest);
        }
        self.through = through;
        self.pending = pending;
        self.forks_version = version;
    }

    pub(crate) fn through(&self, family: FamilyId) -> i64 {
        self.through.get(&family).copied().unwrap_or(0)
    }

    pub(crate) fn set_through(&mut self, family: FamilyId, through: i64) {
        self.through.insert(family, through);
    }

    pub(crate) fn digest(&self, family: FamilyId) -> Option<&Digest> {
        self.families.get(&family)
    }

    /// The projected labels of `thread` from its family's digest, if any (ADR 0221).
    pub(crate) fn thread_labels(&self, thread: ThreadId) -> BTreeMap<String, String> {
        self.families
            .values()
            .find_map(|digest| digest.threads.get(&thread).map(|entry| entry.labels.clone()))
            .unwrap_or_default()
    }

    /// The projected title of `thread` from its family's digest, if any.
    pub(crate) fn thread_title(&self, thread: ThreadId) -> Option<String> {
        self.families.values().find_map(|digest| digest.threads.get(&thread).and_then(ThreadDigest::title))
    }

    pub(crate) fn digest_mut(&mut self, family: FamilyId) -> &mut Digest {
        self.families.entry(family).or_default()
    }

    pub(crate) fn families(&self) -> impl Iterator<Item = (FamilyId, &Digest)> {
        self.families.iter().map(|(family, digest)| (*family, digest))
    }

    /// Who took part in the comment a reply to `parent` joins, by name.
    pub(crate) fn comment_people(&self, parent: DeltaId) -> Vec<String> {
        let root = self.reply_roots.get(&parent).copied().unwrap_or(parent);
        self.comment_people.get(&root).cloned().unwrap_or_default()
    }

    /// Whether `thread`'s history reaches past its own deltas: it's a fork,
    /// or it pulled.
    pub(crate) fn has_lineage(&self, family: FamilyId, thread: ThreadId) -> bool {
        self.forks.contains_key(&thread)
            || self.families.get(&family).and_then(|digest| digest.threads.get(&thread)).is_some_and(|own| own.pulled)
    }

    /// The fork a merge request came from.
    pub(crate) fn request_fork(&self, mr: DeltaId) -> Option<ThreadId> {
        self.requests.get(&mr).copied()
    }

    /// The thread a merge request offers its fork's work to.
    pub(crate) fn request_target(&self, mr: DeltaId) -> Option<ThreadId> {
        self.targets.get(&mr).copied()
    }

    /// The merge request a page names by its short id, with its target.
    pub(crate) fn request_named(&self, short: &str) -> Option<(DeltaId, ThreadId)> {
        self.targets.iter().find(|(mr, _)| crate::browse::short(**mr) == short).map(|(mr, target)| (*mr, *target))
    }

    /// The thread's deltas told in a number, as a device's
    /// [`silt_log::ThreadMarks::digest`] tells those it holds.
    pub(crate) fn thread_digest(&self, thread: ThreadId) -> u64 {
        self.families.values().find_map(|digest| digest.threads.get(&thread)).map_or(0, |own| own.marks)
    }

    pub(crate) fn forks(&self) -> &HashMap<ThreadId, ThreadId> {
        &self.forks
    }
}

/// Rows written in one statement, well under SQLite's bound on variables.
const ROWS_PER_INSERT: usize = 500;

/// What writing a batch of rows in order leaves: its texts, the latest time
/// of each path touched, and one activity row for each thread.
#[derive(Debug, Default, PartialEq, Eq)]
struct Folded<'a> {
    texts: Vec<(ThreadId, &'a str, &'a str, i64)>,
    touches: BTreeMap<(ThreadId, &'a str), i64>,
    activity: BTreeMap<ThreadId, Activity<'a>>,
    blobs: Vec<(BlobHash, FamilyId, DeltaId)>,
    entries: Vec<(ThreadId, usize, DeltaId, &'a silt_proto::view::HistoryEntry, usize)>,
    rewound: Vec<(ThreadId, DeltaId, usize)>,
    graph: Vec<&'a GraphEvent>,
    usage: BTreeMap<(ThreadId, &'a str), UsageRow>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Activity<'a> {
    last_ms: i64,
    branch: Option<&'a str>,
    merged: bool,
}

fn fold(rows: &[Row]) -> Folded<'_> {
    let mut folded = Folded::default();
    for row in rows {
        match row {
            Row::Text { thread, kind, body, time_ms } => folded.texts.push((*thread, kind, body, *time_ms)),
            Row::Touch { thread, path, time_ms } => {
                let last = folded.touches.entry((*thread, path)).or_insert(*time_ms);
                *last = (*last).max(*time_ms);
            }
            Row::Activity { thread, time_ms, branch } => {
                let activity = folded.activity.entry(*thread).or_default();
                activity.last_ms = activity.last_ms.max(*time_ms);
                activity.branch = branch.as_deref().or(activity.branch);
            }
            Row::Merged { thread } => folded.activity.entry(*thread).or_default().merged = true,
            Row::Blob { blob, family, delta } => folded.blobs.push((*blob, *family, *delta)),
            Row::Entry { thread, index, delta, entry, changed } => {
                folded.entries.push((*thread, *index, *delta, entry, *changed));
            }
            Row::Rewound { thread, deltas, changed } => {
                folded.rewound.extend(deltas.iter().map(|delta| (*thread, *delta, *changed)));
            }
            Row::Graph(event) => folded.graph.push(event),
            Row::Usage(usage) => {
                let key = (usage.thread, usage.message_key.as_str());
                match folded.usage.get_mut(&key) {
                    Some(existing) => {
                        if !usage.side.is_empty() {
                            existing.side.clone_from(&usage.side);
                        }
                        existing.time_ms = existing.time_ms.max(usage.time_ms);
                        if !usage.agent.is_empty() {
                            existing.agent.clone_from(&usage.agent);
                        }
                        if usage.model.is_some() {
                            existing.model.clone_from(&usage.model);
                        }
                        existing.input_tokens = existing.input_tokens.max(usage.input_tokens);
                        existing.cache_read_tokens = existing.cache_read_tokens.max(usage.cache_read_tokens);
                        existing.cache_write_tokens = existing.cache_write_tokens.max(usage.cache_write_tokens);
                        existing.cache_write_1h_tokens = existing.cache_write_1h_tokens.max(usage.cache_write_1h_tokens);
                        existing.output_tokens = existing.output_tokens.max(usage.output_tokens);
                        existing.reasoning_tokens = existing.reasoning_tokens.max(usage.reasoning_tokens);
                        if usage.cost_micros.is_some() {
                            existing.cost_micros = usage.cost_micros;
                        }
                        existing.is_local |= usage.is_local;
                    }
                    None => {
                        folded.usage.insert(key, (**usage).clone());
                    }
                }
            }
        }
    }
    folded
}

pub(crate) async fn write(tx: &mut Transaction<'_, Sqlite>, rows: &[Row]) -> Result<(), sqlx::Error> {
    let folded = fold(rows);
    for texts in folded.texts.chunks(ROWS_PER_INSERT) {
        let mut insert = QueryBuilder::<Sqlite>::new("INSERT INTO search (body, thread_id, kind, time_ms) ");
        insert.push_values(texts, |mut row, (thread, kind, body, time_ms)| {
            row.push_bind(*body).push_bind(crate::id_bytes(thread.0)).push_bind(*kind).push_bind(*time_ms);
        });
        insert.build().execute(&mut **tx).await?;
    }
    let touches: Vec<_> = folded.touches.into_iter().collect();
    for touches in touches.chunks(ROWS_PER_INSERT) {
        let mut insert = QueryBuilder::<Sqlite>::new("INSERT INTO touches (thread_id, path, last_ms) ");
        insert.push_values(touches, |mut row, ((thread, path), last_ms)| {
            row.push_bind(crate::id_bytes(thread.0)).push_bind(*path).push_bind(*last_ms);
        });
        insert.push(" ON CONFLICT (thread_id, path) DO UPDATE SET last_ms = MAX(last_ms, excluded.last_ms)");
        insert.build().execute(&mut **tx).await?;
    }
    let activity: Vec<_> = folded.activity.into_iter().collect();
    for activity in activity.chunks(ROWS_PER_INSERT) {
        let mut insert = QueryBuilder::<Sqlite>::new("INSERT INTO thread_activity (thread_id, branch, last_ms, merged) ");
        insert.push_values(activity, |mut row, (thread, activity)| {
            row.push_bind(crate::id_bytes(thread.0))
                .push_bind(activity.branch)
                .push_bind(activity.last_ms)
                .push_bind(activity.merged);
        });
        insert.push(
            " ON CONFLICT (thread_id) DO UPDATE SET
                 last_ms = MAX(last_ms, excluded.last_ms),
                 branch = COALESCE(excluded.branch, thread_activity.branch),
                 merged = MAX(merged, excluded.merged)",
        );
        insert.build().execute(&mut **tx).await?;
    }
    for blobs in folded.blobs.chunks(ROWS_PER_INSERT) {
        let mut insert = QueryBuilder::<Sqlite>::new("INSERT OR IGNORE INTO blob_refs (blob, family_id, delta) ");
        insert.push_values(blobs, |mut row, (blob, family, delta)| {
            row.push_bind(blob.0.to_vec()).push_bind(crate::id_bytes(family.0)).push_bind(delta.to_string());
        });
        insert.build().execute(&mut **tx).await?;
    }
    for entries in folded.entries.chunks(ROWS_PER_INSERT / 2) {
        let mut insert = QueryBuilder::<Sqlite>::new(
            "INSERT OR REPLACE INTO history_entries (thread_id, idx, delta, opens, task, rewound, entry, changed) ",
        );
        insert.push_values(entries, |mut row, (thread, index, delta, entry, changed)| {
            row.push_bind(crate::id_bytes(thread.0))
                .push_bind(i64::try_from(*index).unwrap_or(i64::MAX))
                .push_bind(delta.to_string())
                .push_bind(silt_proto::view::opens_turn(&entry.kind) && entry.side.is_none())
                .push_bind(entry.task.is_some())
                .push_bind(false)
                // As a page shows it: an entry asked for whole is read from the
                // room, and long outputs and images would double what's stored.
                .push_bind(serde_json::to_vec(&silt_proto::view::cut_for_page(entry)).unwrap_or_default())
                .push_bind(i64::try_from(*changed).unwrap_or(i64::MAX));
        });
        insert.build().execute(&mut **tx).await?;
    }
    for graph in folded.graph.chunks(ROWS_PER_INSERT / 2) {
        let mut insert = QueryBuilder::<Sqlite>::new(
            "INSERT OR REPLACE INTO graph_events (family_id, delta, thread_id, time_ms, kind, turn, text, other, mr) ",
        );
        insert.push_values(graph, |mut row, event| {
            row.push_bind(crate::id_bytes(event.family.0))
                .push_bind(event.delta.to_string())
                .push_bind(crate::id_bytes(event.thread.0))
                .push_bind(event.time_ms)
                .push_bind(event.kind)
                .push_bind(event.turn.map(|turn| i64::try_from(turn).unwrap_or(i64::MAX)))
                .push_bind(&event.text)
                .push_bind(&event.other)
                .push_bind(event.mr.map(|mr| mr.to_string()));
        });
        insert.build().execute(&mut **tx).await?;
    }
    let usage: Vec<UsageRow> = folded.usage.into_values().collect();
    for chunk in usage.chunks(ROWS_PER_INSERT / 4) {
        let mut insert = QueryBuilder::<Sqlite>::new(
            "INSERT INTO usage_rows (
                 thread_id, message_key, family_id, side, time_ms, agent, model,
                 input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
                 output_tokens, reasoning_tokens, cost_micros, is_local
             ) ",
        );
        insert.push_values(chunk, |mut row, usage| {
            row.push_bind(crate::id_bytes(usage.thread.0))
                .push_bind(&usage.message_key)
                .push_bind(crate::id_bytes(usage.family.0))
                .push_bind(&usage.side)
                .push_bind(usage.time_ms)
                .push_bind(&usage.agent)
                .push_bind(usage.model.as_deref())
                .push_bind(i64::try_from(usage.input_tokens).unwrap_or(i64::MAX))
                .push_bind(i64::try_from(usage.cache_read_tokens).unwrap_or(i64::MAX))
                .push_bind(i64::try_from(usage.cache_write_tokens).unwrap_or(i64::MAX))
                .push_bind(i64::try_from(usage.cache_write_1h_tokens).unwrap_or(i64::MAX))
                .push_bind(i64::try_from(usage.output_tokens).unwrap_or(i64::MAX))
                .push_bind(i64::try_from(usage.reasoning_tokens).unwrap_or(i64::MAX))
                .push_bind(usage.cost_micros.map(|v| i64::try_from(v).unwrap_or(i64::MAX)))
                .push_bind(usage.is_local);
        });
        insert.push(
            " ON CONFLICT (thread_id, message_key) DO UPDATE SET
                 side = CASE WHEN excluded.side != '' THEN excluded.side ELSE usage_rows.side END,
                 time_ms = MAX(usage_rows.time_ms, excluded.time_ms),
                 agent = CASE WHEN excluded.agent != '' THEN excluded.agent ELSE usage_rows.agent END,
                 model = COALESCE(excluded.model, usage_rows.model),
                 input_tokens = MAX(usage_rows.input_tokens, excluded.input_tokens),
                 cache_read_tokens = MAX(usage_rows.cache_read_tokens, excluded.cache_read_tokens),
                 cache_write_tokens = MAX(usage_rows.cache_write_tokens, excluded.cache_write_tokens),
                 cache_write_1h_tokens = MAX(usage_rows.cache_write_1h_tokens, excluded.cache_write_1h_tokens),
                 output_tokens = MAX(usage_rows.output_tokens, excluded.output_tokens),
                 reasoning_tokens = MAX(usage_rows.reasoning_tokens, excluded.reasoning_tokens),
                 cost_micros = COALESCE(excluded.cost_micros, usage_rows.cost_micros),
                 is_local = MAX(usage_rows.is_local, excluded.is_local)",
        );
        insert.build().execute(&mut **tx).await?;
    }
    for (thread, delta, changed) in &folded.rewound {
        let (thread, delta, changed) =
            (crate::id_bytes(thread.0), delta.to_string(), i64::try_from(*changed).unwrap_or(i64::MAX));
        sqlx::query!(
            "UPDATE history_entries SET rewound = 1, changed = ? WHERE thread_id = ? AND delta = ?",
            changed,
            thread,
            delta
        )
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// What a push, a load or a purge writes of a family's index together: its
/// rows, its digest, and through which stored `seq` its deltas are indexed.
#[derive(Debug)]
pub(crate) struct Indexed {
    pub(crate) family: FamilyId,
    pub(crate) rows: Vec<Row>,
    pub(crate) digest: Vec<u8>,
    pub(crate) through: i64,
}

impl Indexed {
    pub(crate) fn new(family: FamilyId, rows: Vec<Row>, digest: &Digest, through: i64) -> Self {
        let digest = postcard::to_allocvec(digest).unwrap_or_default();
        Self { family, rows, digest, through }
    }
}

pub(crate) async fn keep(tx: &mut Transaction<'_, Sqlite>, indexed: &Indexed) -> Result<(), sqlx::Error> {
    write(tx, &indexed.rows).await?;
    let family_id = crate::id_bytes(indexed.family.0);
    sqlx::query!(
        "INSERT INTO family_digests (family_id, version, indexed_seq, digest) VALUES (?, ?, ?, ?)
         ON CONFLICT (family_id) DO UPDATE SET
             version = excluded.version, indexed_seq = MAX(indexed_seq, excluded.indexed_seq), digest = excluded.digest",
        family_id,
        DIGEST_VERSION,
        indexed.through,
        indexed.digest,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Writes several families' index together, in the order given: their
/// rows, and each family's latest digest.
pub(crate) async fn keep_all(tx: &mut Transaction<'_, Sqlite>, batch: &mut [Indexed]) -> Result<(), sqlx::Error> {
    let rows: Vec<Row> = batch.iter_mut().flat_map(|indexed| std::mem::take(&mut indexed.rows)).collect();
    write(tx, &rows).await?;
    let mut latest: HashMap<FamilyId, &Indexed> = HashMap::new();
    for indexed in batch.iter() {
        latest.insert(indexed.family, indexed);
    }
    for indexed in latest.into_values() {
        keep(tx, indexed).await?;
    }
    Ok(())
}

/// Removes what the index holds of a family and its threads, before it's
/// worked out again from the start or the family is gone.
pub(crate) async fn forget(
    tx: &mut Transaction<'_, Sqlite>,
    family: FamilyId,
    threads: impl IntoIterator<Item = ThreadId>,
) -> Result<(), sqlx::Error> {
    for thread in threads {
        let thread = crate::id_bytes(thread.0);
        sqlx::query!("DELETE FROM search WHERE thread_id = ?", thread).execute(&mut **tx).await?;
        sqlx::query!("DELETE FROM touches WHERE thread_id = ?", thread).execute(&mut **tx).await?;
        sqlx::query!("DELETE FROM thread_activity WHERE thread_id = ?", thread).execute(&mut **tx).await?;
        sqlx::query!("DELETE FROM history_entries WHERE thread_id = ?", thread).execute(&mut **tx).await?;
        sqlx::query!("DELETE FROM usage_rows WHERE thread_id = ?", thread).execute(&mut **tx).await?;
    }
    let family = crate::id_bytes(family.0);
    sqlx::query!("DELETE FROM blob_refs WHERE family_id = ?", family).execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM graph_events WHERE family_id = ?", family).execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM usage_rows WHERE family_id = ?", family).execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM family_digests WHERE family_id = ?", family).execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM room_snapshots WHERE family_id = ?", family).execute(&mut **tx).await?;
    Ok(())
}

/// Empties the derived tables before every family is indexed again.
pub(crate) async fn clear(tx: &mut Transaction<'_, Sqlite>) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM search").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM touches").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM thread_activity").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM blob_refs").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM family_digests").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM room_snapshots").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM history_entries").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM graph_events").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM usage_rows").execute(&mut **tx).await?;
    Ok(())
}

/// A family's digest as kept, if this version wrote it, with through
/// which stored `seq` its deltas are indexed.
pub(crate) struct Kept {
    pub(crate) family: FamilyId,
    pub(crate) digest: Option<Digest>,
    pub(crate) through: i64,
}

pub(crate) async fn kept(db: &sqlx::SqlitePool) -> Result<Vec<Kept>, sqlx::Error> {
    let rows = sqlx::query!("SELECT family_id, version, indexed_seq, digest FROM family_digests").fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(|row| Kept {
            family: FamilyId(crate::id_from(&row.family_id)),
            digest: (row.version == DIGEST_VERSION).then(|| postcard::from_bytes(&row.digest).ok()).flatten(),
            through: row.indexed_seq,
        })
        .collect())
}

/// The deltas that reference `blob`.
pub(crate) async fn blob_references(db: &sqlx::SqlitePool, blob: BlobHash) -> Result<Vec<(FamilyId, DeltaId)>, sqlx::Error> {
    let hash = blob.0.to_vec();
    let rows = sqlx::query!("SELECT family_id, delta FROM blob_refs WHERE blob = ?", hash).fetch_all(db).await?;
    Ok(rows.into_iter().filter_map(|row| Some((FamilyId(crate::id_from(&row.family_id)), row.delta.parse().ok()?))).collect())
}

/// Every blob a delta references.
pub(crate) async fn referenced_blobs(db: &sqlx::SqlitePool) -> Result<HashSet<BlobHash>, sqlx::Error> {
    let rows = sqlx::query_scalar!("SELECT DISTINCT blob FROM blob_refs").fetch_all(db).await?;
    Ok(rows.into_iter().filter_map(|blob| Some(BlobHash(blob.try_into().ok()?))).collect())
}

#[cfg(test)]
mod tests {
    use silt_log::{Author, Content, Family};

    use super::*;

    #[test]
    fn a_batch_folds_into_what_writing_its_rows_in_order_leaves() {
        let (one, two) = (ThreadId(1), ThreadId(2));
        let rows = [
            Row::Activity { thread: one, time_ms: 5, branch: Some("main".into()) },
            Row::Text { thread: one, kind: "user".into(), body: "hello".into(), time_ms: 5 },
            Row::Touch { thread: one, path: "src/lib.rs".into(), time_ms: 7 },
            Row::Activity { thread: one, time_ms: 9, branch: None },
            Row::Touch { thread: one, path: "src/lib.rs".into(), time_ms: 6 },
            Row::Activity { thread: one, time_ms: 3, branch: Some("topic".into()) },
            Row::Merged { thread: two },
        ];
        let folded = fold(&rows);
        assert_eq!(folded.texts, vec![(one, "user", "hello", 5)]);
        assert_eq!(folded.touches, BTreeMap::from([((one, "src/lib.rs"), 7)]));
        assert_eq!(
            folded.activity,
            BTreeMap::from([
                (one, Activity { last_ms: 9, branch: Some("topic"), merged: false }),
                (two, Activity { last_ms: 0, branch: None, merged: true }),
            ])
        );
    }

    #[test]
    fn a_threads_conversation_is_counted_as_its_lines_come_in() {
        let family = Family::new();
        let (mut digest, mut index) = (Digest::default(), FamilyIndex::default());
        let session = silt_log::SessionRef { agent: "claude".into(), id: "s".into() };
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"fix the parser\nthen test it"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t","name":"Read","input":{}}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":"thanks"}}"#,
        ];
        for line in lines {
            let op = Op::Conv(ConvOp::Native { session: session.clone(), file: silt_log::SessionFile::Main, line: line.into() });
            let delta = family.delta(ActorId(1), ThreadId(1), Author::User, 5, family.thread_head(ThreadId(1)), op);
            digest.observe(&mut index, FamilyId(1), &delta, true);
        }
        let own = &digest.threads[&ThreadId(1)];
        assert_eq!(own.messages, 3, "two prompts and a reply; the tool call isn't a message");
        assert_eq!(own.first_line.as_deref(), Some("fix the parser"));
        assert_eq!(own.title().as_deref(), Some("fix the parser"));
        assert!(!digest.threads.contains_key(&ThreadId(2)));
    }

    #[test]
    fn a_commit_or_a_lease_names_the_branch_but_isnt_activity() {
        let family = Family::new();
        let (mut digest, mut index) = (Digest::default(), FamilyIndex::default());
        let mut rows = Vec::new();
        let ops = [
            (5, Op::Comment(CommentOp::Sent { comments: Vec::new() })),
            (9, Op::Git(GitOp::Committed { commit: silt_types::GitOid([1; 20]), branch: Some("main".into()) })),
            (9, Op::Lease { device: silt_types::DeviceId(1), epoch: 1 }),
        ];
        for (time_ms, op) in ops {
            let delta = family.delta(ActorId(1), ThreadId(1), Author::User, time_ms, family.thread_head(ThreadId(1)), op);
            rows.extend(digest.observe(&mut index, FamilyId(1), &delta, true));
        }
        assert_eq!(
            fold(&rows).activity,
            BTreeMap::from([(ThreadId(1), Activity { last_ms: 5, branch: Some("main"), merged: false })])
        );
    }

    #[test]
    fn paths_follow_creates_and_moves() {
        let mut family = Family::new();
        let (mut digest, mut index) = (Digest::default(), FamilyIndex::default());
        let mut add = |family: &mut Family, op: Op| {
            let delta = family.delta(ActorId(1), ThreadId(1), Author::User, 5, family.thread_head(ThreadId(1)), op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            (delta.span.first(), digest.observe(&mut index, FamilyId(1), &delta, true))
        };
        let (src, _) = add(
            &mut family,
            Op::Create {
                kind: InodeKind::Dir,
                parent: Parent::Root,
                name: "src".into(),
                content: Content::Empty,
                executable: false,
            },
        );
        let (file, rows) = add(
            &mut family,
            Op::Create {
                kind: InodeKind::File,
                parent: Parent::Dir(InodeId(src)),
                name: "lexer.rs".into(),
                content: Content::Empty,
                executable: false,
            },
        );
        assert!(rows.contains(&Row::Touch { thread: ThreadId(1), path: "src/lexer.rs".into(), time_ms: 5 }));
        let (_, rows) = add(&mut family, Op::Move { inode: InodeId(file), parent: Parent::Root, name: "lexer.rs".into() });
        assert!(rows.contains(&Row::Touch { thread: ThreadId(1), path: "lexer.rs".into(), time_ms: 5 }));
    }

    #[test]
    fn usage_rows_emit_and_fold_streaming_updates_and_acp_agent() {
        let family = Family::new();
        let (mut digest, mut index) = (Digest::default(), FamilyIndex::default());
        let claude = silt_log::SessionRef { agent: "claude-code".into(), id: "s1".into() };
        let acp = silt_log::SessionRef { agent: "acp".into(), id: "a1".into() };
        let ops = [
            Op::Conv(ConvOp::Native {
                session: claude.clone(),
                file: silt_log::SessionFile::Main,
                line: r#"{"type":"assistant","message":{"id":"m1","model":"claude-opus-4-6","role":"assistant","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":50,"cache_read_input_tokens":100,"output_tokens":10}}}"#.into(),
            }),
            Op::Conv(ConvOp::Native {
                session: claude,
                file: silt_log::SessionFile::Main,
                line: r#"{"type":"assistant","message":{"id":"m1","model":"claude-opus-4-6","role":"assistant","content":[{"type":"text","text":"hi there"}],"usage":{"input_tokens":50,"cache_read_input_tokens":100,"output_tokens":45}}}"#.into(),
            }),
            Op::Conv(ConvOp::Native {
                session: acp.clone(),
                file: silt_log::SessionFile::Main,
                line: silt_agents::acp::session("codex-acp", "Codex", "nat"),
            }),
            Op::Conv(ConvOp::Native {
                session: acp,
                file: silt_log::SessionFile::Main,
                line: silt_agents::acp::usage_detailed("u1", 200, 30, 80, 0, 10, Some("gpt-5.2-codex"), false),
            }),
        ];
        let mut rows = Vec::new();
        for op in ops {
            let delta = family.delta(ActorId(1), ThreadId(1), Author::User, 100, family.thread_head(ThreadId(1)), op);
            rows.extend(digest.observe(&mut index, FamilyId(1), &delta, true));
        }
        let folded = fold(&rows);
        assert_eq!(folded.usage.len(), 2);
        let claude_row = &folded.usage[&(ThreadId(1), "s1::m1")];
        assert_eq!(claude_row.output_tokens, 45);
        assert_eq!(claude_row.cache_read_tokens, 100);
        assert_eq!(claude_row.model.as_deref(), Some("claude-opus-4-6"));
        let acp_row = &folded.usage[&(ThreadId(1), "a1::u1")];
        assert_eq!(acp_row.agent, "codex-acp");
        assert_eq!(acp_row.model.as_deref(), Some("gpt-5.2-codex"));
        assert_eq!(acp_row.reasoning_tokens, 10);
    }
}
