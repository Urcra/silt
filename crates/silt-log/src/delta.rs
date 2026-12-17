use serde::{Deserialize, Serialize};
use silt_crdt::{Anchor, CharId, InodeId, InodeKind, Parent, TextOp, is_valid_name};
use silt_types::{ArtifactId, BlobHash, CloudSessionId, DeltaId, DeltaSpan, DeviceId, Frontier, GitOid, MemberPath, ThreadId};

/// One entry in a family's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    pub span: DeltaSpan,
    pub parents: Frontier,
    pub thread: ThreadId,
    pub author: Author,
    /// Wall-clock time in milliseconds since the Unix epoch, for display only.
    pub time_ms: i64,
    pub op: Op,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Author {
    User,
    Agent {
        agent: String,
        session: String,
        tool_use_id: Option<String>,
    },
    /// Content brought in from git or another existing state.
    Import,
    /// Made by the agent of another thread working in the same clone; one
    /// session, or several when it's unclear which (ADR 0089).
    Others {
        sessions: Vec<SessionRef>,
    },
    /// Made by one of several agents working in the same clone, this
    /// thread's own among them; it's unclear which (ADR 0089).
    Agents {
        sessions: Vec<SessionRef>,
    },
}

impl Author {
    /// Whether an agent made it, this thread's or another's.
    pub fn is_agents(&self) -> bool {
        matches!(self, Self::Agent { .. } | Self::Others { .. } | Self::Agents { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Create {
        kind: InodeKind,
        parent: Parent,
        name: String,
        content: Content,
        executable: bool,
    },
    Move {
        inode: InodeId,
        parent: Parent,
        name: String,
    },
    Delete {
        inode: InodeId,
    },
    Text {
        inode: InodeId,
        op: TextOp,
    },
    /// Replaces a file's whole content; last writer wins.
    SetContent {
        inode: InodeId,
        content: Content,
    },
    SetExecutable {
        inode: InodeId,
        executable: bool,
    },
    Conv(ConvOp),
    Git(GitOp),
    /// The device that may write to the thread from now on (ADR 0009).
    Lease {
        device: DeviceId,
        epoch: u64,
    },
    /// The first delta of a thread forked from `from`; its parents are the
    /// point it forked at, so it shares all history up to there.
    Fork {
        from: ThreadId,
    },
    /// Brings `from`'s work into this thread (ADR 0010). The parents are
    /// this thread's head and the merged point. A pull when `mr` is `None`,
    /// otherwise the approval of that merge request.
    Merge {
        from: ThreadId,
        mr: Option<DeltaId>,
    },
    Mr(MrOp),
    Comment(CommentOp),
    /// An artifact's page data (ADR 0072); last, as stored deltas name
    /// variants by position.
    Page(PageOp),
}

/// A write to an artifact's page data (ADR 0072): its documents, the files
/// people added (ADR 0074), and the text and grids of docs and sheets
/// (ADR 0077). JSON travels as text, which postcard can store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageOp {
    /// The document at `path` becomes `value`, JSON.
    Set {
        artifact: ArtifactId,
        path: String,
        value: String,
    },
    /// The top-level fields of `fields`, a JSON object, go into the
    /// document at `path`; a null field removes it.
    Patched {
        artifact: ArtifactId,
        path: String,
        fields: String,
    },
    Deleted {
        artifact: ArtifactId,
        path: String,
    },
    /// A file someone added to the page, kept as `_assets/<asset>`.
    Asset {
        artifact: ArtifactId,
        asset: String,
        blob: BlobHash,
        name: String,
        media_type: String,
        size: u64,
    },
    /// An edit of a doc's text.
    Text {
        artifact: ArtifactId,
        op: TextOp,
    },
    /// An edit of a sheet's rows or columns, one character per line.
    Lines {
        artifact: ArtifactId,
        sheet: u16,
        axis: Axis,
        op: TextOp,
    },
    /// A sheet's cell, as typed, at a row and a column by their ids.
    Cell {
        artifact: ArtifactId,
        sheet: u16,
        row: CharId,
        column: CharId,
        raw: String,
    },
}

/// A sheet's two kinds of lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    Rows,
    Columns,
}

impl PageOp {
    pub fn artifact(&self) -> ArtifactId {
        match self {
            Self::Set { artifact, .. }
            | Self::Patched { artifact, .. }
            | Self::Deleted { artifact, .. }
            | Self::Asset { artifact, .. }
            | Self::Text { artifact, .. }
            | Self::Lines { artifact, .. }
            | Self::Cell { artifact, .. } => *artifact,
        }
    }
}

/// A comment on a thread (ADR 0011), identified by its `Added` delta's id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommentOp {
    /// `by` is the commenting user's name; deltas don't carry users.
    Added {
        /// Boxed: inline, it made every delta 48 bytes larger (ADR 0188).
        target: Box<CommentTarget>,
        text: String,
        by: String,
    },
    Resolved {
        comment: DeltaId,
    },
    /// An answer under the comment `parent`; a reply to a reply names the
    /// first comment, so each comment has one flat conversation (ADR 0025).
    Replied {
        parent: DeltaId,
        text: String,
        by: String,
    },
    /// The comments went to the thread's agent as one prompt, so they aren't
    /// sent again; they stay open until resolved (ADR 0055).
    Sent {
        comments: Vec<DeltaId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommentTarget {
    /// A conversation delta.
    Message { delta: DeltaId },
    /// Lines of a file: `start` before their first character and `end`
    /// after their last, so the comment follows the code through edits.
    Code { inode: InodeId, start: Anchor, end: Anchor },
    /// Text of an artifact's doc, anchored as code is (ADR 0077); last, as
    /// stored deltas name variants by position.
    Page { artifact: ArtifactId, start: Anchor, end: Anchor },
    /// A sheet's cell, by its row's and column's ids, so it follows the cell
    /// as rows and columns go in or out; last, as above.
    Cell { artifact: ArtifactId, sheet: u16, row: silt_crdt::CharId, column: silt_crdt::CharId },
    /// An element of an HTML artifact's page, by the anchor the page gave
    /// it: a name of its own or a CSS path (ADR 0085); last, as above.
    Element { artifact: ArtifactId, anchor: String },
}

/// A merge request's life (ADR 0010). It is identified by the id of its
/// `Opened` delta, which is on the fork, so the delta's parents are the
/// fork's head being offered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MrOp {
    Opened {
        target: ThreadId,
        title: String,
        summary: String,
    },
    Approved {
        mr: DeltaId,
    },
    Declined {
        mr: DeltaId,
        reason: String,
    },
    /// Keeps the request open with what to change first (ADR 0025).
    ChangesRequested {
        mr: DeltaId,
        reason: String,
    },
    /// A walk-through of the request for its reviewers, by a person or an
    /// agent on someone's machine; the latest one shows (ADR 0025).
    Guided {
        mr: DeltaId,
        guide: String,
        by: String,
    },
}

impl Op {
    /// How many ids the operation consumes.
    pub fn units(&self) -> usize {
        match self {
            Self::Text { op, .. } | Self::Page(PageOp::Text { op, .. } | PageOp::Lines { op, .. }) => op.units(),
            _ => 1,
        }
    }

    /// Whether it counts towards a thread's last activity. Git's records and
    /// leases don't: a `git pull` in the thread's clone or a move between
    /// machines isn't work on the thread.
    pub fn is_activity(&self) -> bool {
        !matches!(self, Self::Git(_) | Self::Lease { .. })
    }

    /// Whether it makes, changes, moves or removes a file.
    /// The file or directory this changes, for a delta whose first id is
    /// `first`: one it creates is named by that id.
    pub fn touched_inode(&self, first: DeltaId) -> Option<InodeId> {
        match self {
            Self::Create { .. } => Some(InodeId(first)),
            Self::Move { inode, .. }
            | Self::Delete { inode }
            | Self::Text { inode, .. }
            | Self::SetContent { inode, .. }
            | Self::SetExecutable { inode, .. } => Some(*inode),
            Self::Conv(_)
            | Self::Git(_)
            | Self::Lease { .. }
            | Self::Fork { .. }
            | Self::Merge { .. }
            | Self::Mr(_)
            | Self::Comment(_)
            | Self::Page(_) => None,
        }
    }

    pub fn changes_files(&self) -> bool {
        matches!(
            self,
            Self::Create { .. } | Self::SetContent { .. } | Self::Text { .. } | Self::Move { .. } | Self::Delete { .. }
        )
    }
}

/// Why a delta is malformed regardless of what it applies to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShapeError {
    #[error("span of {span_len} ids does not match an operation of {units} units")]
    SpanLengthMismatch { span_len: u64, units: usize },
    #[error("the span is empty or leaves the lamport clock")]
    SpanOutOfRange,
    #[error("a text edit's range overflows")]
    TextRange,
    #[error("{0:?} is not a valid file name")]
    InvalidName(String),
    #[error("a thread can't fork from or merge itself")]
    SelfReference,
    #[error("an artifact's page data is malformed: {0}")]
    Page(&'static str),
    #[error("{0:?} is not a folder inside a repository")]
    Subfolder(String),
    #[error("a member's source is 1 to 2048 characters, none of them control characters")]
    Source,
}

impl Delta {
    /// Checks what can be checked without the family: the delta's own
    /// fields. Deltas come from other people (ADR 0016), so the server runs
    /// this before accepting one and every replica before applying one.
    /// The blob the delta refers to, which has to travel with it.
    pub fn blob(&self) -> Option<BlobHash> {
        match &self.op {
            Op::Create { content: Content::Blob(hash) | Content::TextBlob(hash), .. }
            | Op::SetContent { content: Content::Blob(hash) | Content::TextBlob(hash), .. }
            | Op::Conv(ConvOp::Attachment { blob: hash, .. })
            | Op::Conv(ConvOp::SessionTranslated { lines: hash, .. })
            | Op::Git(GitOp::Bundle { blob: hash, .. } | GitOp::MemberBundle { blob: hash, .. })
            | Op::Page(PageOp::Asset { blob: hash, .. }) => Some(*hash),
            _ => None,
        }
    }

    pub fn check_shape(&self) -> Result<(), ShapeError> {
        let units = self.op.units();
        if self.span.len != units as u64 {
            return Err(ShapeError::SpanLengthMismatch { span_len: self.span.len, units });
        }
        if !self.span.is_in_range() {
            return Err(ShapeError::SpanOutOfRange);
        }
        match &self.op {
            Op::Text { op: TextOp::Delete { pos, len }, .. } if pos.checked_add(*len).is_none() => Err(ShapeError::TextRange),
            Op::Create { name, .. } | Op::Move { name, parent: Parent::Root | Parent::Dir(_), .. } if !is_valid_name(name) => {
                Err(ShapeError::InvalidName(name.clone()))
            }
            Op::Fork { from } | Op::Merge { from, .. } if *from == self.thread => Err(ShapeError::SelfReference),
            Op::Page(op) => page_shape(op),
            Op::Git(GitOp::MemberGenesis { subfolder: Some(subfolder), .. }) if !is_subfolder(subfolder) => {
                Err(ShapeError::Subfolder(subfolder.clone()))
            }
            Op::Git(GitOp::MemberGenesis { source, .. })
                if source.is_empty() || source.len() > 2048 || source.chars().any(char::is_control) =>
            {
                Err(ShapeError::Source)
            }
            _ => Ok(()),
        }
    }
}

/// Where a file's content comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
    Empty,
    /// A git blob that is edited as text once someone changes it.
    GitText(GitOid),
    /// Content kept whole rather than as text: binary or very large files.
    Blob(BlobHash),
    /// Text whose base is the blob `hash`, edited as `GitText` is (ADR 0146).
    TextBlob(BlobHash),
    /// A file over the record limit: its size when found, nothing else.
    Unrecorded {
        size: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionRef {
    pub agent: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionFile {
    Main,
    Subagent(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConvOp {
    /// An agent session began in `cwd`, inside the checkout at
    /// `checkout_root`; lets another machine relocate the session.
    SessionStarted {
        session: SessionRef,
        cwd: String,
        checkout_root: String,
    },
    /// One verbatim line of the agent's own session file.
    Native {
        session: SessionRef,
        file: SessionFile,
        line: String,
    },
    /// A file the agent stored next to its session, such as a large tool result.
    Attachment {
        session: SessionRef,
        name: String,
        blob: BlobHash,
    },
    Turn {
        session: SessionRef,
        mark: TurnMark,
    },
    /// The session runs as a Claude Code cloud session (ADR 0040).
    CloudSession {
        session: SessionRef,
        id: CloudSessionId,
    },
    Title(String),
    /// Where the agent kept the session's side files (subagent transcripts,
    /// tool results) on the recording machine. Transcripts name them by
    /// absolute path, so a restore rewrites `dir` to the new location.
    SessionDir {
        session: SessionRef,
        dir: String,
    },
    /// A merge request from `from` was merged into this thread. The fork's
    /// own conversation stays in the fork; this is the link and summary.
    Merged {
        from: ThreadId,
        mr: DeltaId,
        title: String,
        summary: String,
    },
    /// `session` continues `from` under a new id, as when a fork restores
    /// its source's session; restoring `session` again needs both.
    SessionContinued {
        session: SessionRef,
        from: SessionRef,
    },
    /// `session` was started from the thread's conversation translated into
    /// its agent's format; `lines` (a blob) is what came before its own
    /// lines when restoring it.
    SessionTranslated {
        session: SessionRef,
        lines: BlobHash,
    },
    /// The thread was reverted to the turn ending with `to` (ADR 0029): its
    /// conversation after `to` and before this mark is rewound, kept in the
    /// history but no longer the conversation.
    Rewound {
        to: DeltaId,
    },
    /// `session` runs in its agent's own cloud, under the session's own id,
    /// as a Codex Cloud thread does (ADR 0218).
    CloudThread {
        session: SessionRef,
    },
    /// Sets (`Some`) or removes (`None`) a key-value label on this thread
    /// (ADR 0221).
    Label {
        key: String,
        value: Option<String>,
    },
    /// `session` runs on its agent's account `account`, by name, never its
    /// home (ADR 0230); a session with none runs on its agent's `default`.
    /// Last, as stored deltas name variants by position.
    SessionAccount {
        session: SessionRef,
        account: String,
    },
}

/// Maximum number of active labels a thread may hold (ADR 0221).
pub const MAX_LABELS: usize = 16;

/// Whether `key` is a valid label key: 1..=32 ASCII bytes, starting with
/// `[a-z0-9]` and continuing with `[a-z0-9._-]`.
pub fn is_valid_label_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether `value` is a valid label value: 1..=64 UTF-8 bytes with no
/// whitespace, commas, or control characters.
pub fn is_valid_label_value(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    !value.chars().any(|ch| ch.is_whitespace() || ch.is_control() || ch == ',')
}

/// Parses a `key=value` label argument.
pub fn parse_label(text: &str) -> Result<(String, String), String> {
    let (key, value) = text.split_once('=').ok_or_else(|| format!("{text:?} is not <key>=<value>"))?;
    if !is_valid_label_key(key) {
        return Err(format!("invalid label key {key:?}; use 1-32 chars of [a-z0-9._-] starting with [a-z0-9]"));
    }
    if !is_valid_label_value(value) {
        return Err(format!("invalid label value {value:?}; use 1-64 non-whitespace chars without commas"));
    }
    Ok((key.to_owned(), value.to_owned()))
}

/// Parses a label filter: `key=value` (exact match) or `key` (key present).
pub fn parse_label_filter(text: &str) -> Result<(String, Option<String>), String> {
    if let Some((key, value)) = text.split_once('=') {
        let (key, value) = parse_label(&format!("{key}={value}"))?;
        return Ok((key, Some(value)));
    }
    if !is_valid_label_key(text) {
        return Err(format!("invalid label filter {text:?}; use <key> or <key>=<value>"));
    }
    Ok((text.to_owned(), None))
}

/// Whether `labels` satisfies every filter (`key=value` exact match or `key` presence).
pub fn labels_match(labels: &std::collections::BTreeMap<String, String>, filters: &[(String, Option<String>)]) -> bool {
    filters.iter().all(|(key, wanted)| match wanted {
        Some(value) => labels.get(key).is_some_and(|actual| actual == value),
        None => labels.contains_key(key),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnMark {
    PromptSubmitted,
    ToolStarted { tool_use_id: String, tool: String },
    ToolFinished { tool_use_id: String },
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitOp {
    /// The family's files start as this commit's tree.
    Genesis {
        commit: GitOid,
        branch: Option<String>,
    },
    Committed {
        commit: GitOid,
        branch: Option<String>,
    },
    /// A git bundle in the blob store holding `commits` and their history
    /// that the origin remote doesn't have.
    Bundle {
        commits: Vec<GitOid>,
        blob: BlobHash,
    },
    /// The session's tool call ran git, which rewrote files: a checkout,
    /// pull, merge, rebase, reset or stash. The edits credited to that call
    /// are git's, which a diff may leave out (ADR 0069).
    Rewrote {
        session: SessionRef,
        tool_use_id: String,
    },
    /// Edits recorded as the person's that git made: git moved the
    /// checkout's refs between two looks, as a `git pull` run by hand
    /// between turns does (ADR 0069).
    Made {
        spans: Vec<DeltaSpan>,
    },
    /// A member of a multi-repo project starts in the thread (ADR 0225):
    /// its folder holds this commit's tree, or the tree of `subfolder` in it.
    MemberGenesis {
        member: MemberPath,
        /// What the member is, so the thread finds its clone whatever the
        /// project's members are later: a repository project's key, or a
        /// folder's normalized path.
        source: String,
        commit: GitOid,
        branch: Option<String>,
        subfolder: Option<String>,
    },
    /// [`GitOp::Committed`] in a member's own repository.
    MemberCommitted {
        member: MemberPath,
        commit: GitOid,
        branch: Option<String>,
    },
    /// [`GitOp::Bundle`] of a member's own repository.
    MemberBundle {
        member: MemberPath,
        commits: Vec<GitOid>,
        blob: BlobHash,
    },
}

impl GitOp {
    /// The member of a multi-repo project the op is about, if it's about one.
    pub fn member(&self) -> Option<&MemberPath> {
        match self {
            Self::MemberGenesis { member, .. } | Self::MemberCommitted { member, .. } | Self::MemberBundle { member, .. } => {
                Some(member)
            }
            _ => None,
        }
    }
}

/// Whether `subfolder` names a folder inside a repository as git does:
/// relative, `/`-separated, with no empty, `.` or `..` part (ADR 0016).
pub fn is_subfolder(subfolder: &str) -> bool {
    !subfolder.is_empty()
        && subfolder.len() <= 1024
        && subfolder.split('/').all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains(['\\', '\0']))
}

/// What an artifact's page op must be, whoever wrote it (ADR 0016).
fn page_shape(op: &PageOp) -> Result<(), ShapeError> {
    use crate::page::{CELL_BYTES, is_document, is_document_path, is_fields};
    match op {
        PageOp::Set { path, value, .. } if !is_document_path(path) || !is_document(value) => {
            Err(ShapeError::Page("a document is a path and a JSON value of at most 64 KiB"))
        }
        PageOp::Patched { path, fields, .. } if !is_document_path(path) || !is_fields(fields) => {
            Err(ShapeError::Page("a patch is a path and a JSON object of at most 64 KiB"))
        }
        PageOp::Deleted { path, .. } if !is_document_path(path) => Err(ShapeError::Page("not a document's path")),
        PageOp::Asset { asset, name, media_type, size, .. }
            if !(1..=64).contains(&asset.len())
                || !asset.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || name.len() > 255
                || media_type.len() > 127
                || *size > 20 << 20 =>
        {
            Err(ShapeError::Page("an asset's id, name, type or size is out of bounds"))
        }
        PageOp::Text { op: TextOp::Delete { pos, len }, .. } | PageOp::Lines { op: TextOp::Delete { pos, len }, .. }
            if pos.checked_add(*len).is_none() =>
        {
            Err(ShapeError::TextRange)
        }
        PageOp::Lines { sheet, .. } | PageOp::Cell { sheet, .. } if *sheet >= 16 => Err(ShapeError::Page("a sheet is 0 to 15")),
        PageOp::Cell { raw, .. } if raw.len() > CELL_BYTES => Err(ShapeError::Page("a cell holds at most 8 KiB")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use silt_crdt::Bias;
    use silt_types::{ActorId, Lamport};

    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_delta_stays_small_held() {
        // Every read of a log whole holds this much a delta before its
        // strings (ADR 0188).
        assert!(std::mem::size_of::<Delta>() <= 320, "{}", std::mem::size_of::<Delta>());
    }

    #[test]
    fn a_boxed_comment_target_encodes_as_it_did_inline() {
        #[derive(Serialize)]
        enum Inline {
            Added { target: CommentTarget, text: String, by: String },
        }
        let id = DeltaId::new(ActorId(7), Lamport(3));
        let anchor = Anchor { char_id: None, bias: Bias::Left };
        let target = CommentTarget::Code { inode: InodeId(id), start: anchor, end: anchor };
        let boxed = CommentOp::Added { target: Box::new(target.clone()), text: "t".into(), by: "b".into() };
        let inline = Inline::Added { target, text: "t".into(), by: "b".into() };
        assert_eq!(postcard::to_allocvec(&boxed).unwrap(), postcard::to_allocvec(&inline).unwrap());
    }

    #[test]
    fn a_member_genesis_names_a_folder_inside_its_repository() {
        use silt_types::MemberPath;
        let genesis = |subfolder: Option<&str>| {
            let op = Op::Git(GitOp::MemberGenesis {
                member: MemberPath::new("sdk").expect("valid"),
                source: "github.com/acme/libs".into(),
                commit: GitOid([1; 20]),
                branch: None,
                subfolder: subfolder.map(Into::into),
            });
            crate::Family::new().delta(silt_types::ActorId(1), ThreadId(1), Author::User, 0, Frontier::root(), op)
        };
        for good in [None, Some("packages/js-sdk"), Some("lib")] {
            assert!(genesis(good).check_shape().is_ok(), "{good:?}");
        }
        for bad in ["", "/etc", "a//b", "../up", "a/./b", "a/", "a\\b"] {
            assert!(matches!(genesis(Some(bad)).check_shape(), Err(ShapeError::Subfolder(_))), "{bad:?}");
        }
        for bad in ["", "a\nb"] {
            let mut delta = genesis(None);
            if let Op::Git(GitOp::MemberGenesis { source, .. }) = &mut delta.op {
                *source = bad.into();
            }
            assert!(matches!(delta.check_shape(), Err(ShapeError::Source)), "{bad:?}");
        }
    }
}
