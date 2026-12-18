use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use silt_agents::{Entry, Transcripts};
use silt_crdt::{InodeId, InodeKind, VersionVector};
use silt_log::{
    Author, Base, BaseText, ConvOp, Delta, Family, FileView, Hidden, Hide, HistoryItem, HistorySource, Op, ThreadMarks, TurnMark,
};
use silt_store::ThreadRecord;
use silt_types::{BlobHash, DeltaId, FamilyId, Frontier, GitOid, ThreadId};
use similar::TextDiff;

use crate::core::{Core, CoreError, RepoBases, based_chars, touched_inode};
use silt_proto::view::{DiffStat, FileAt, SharedEdits, UnrecordedFile};

use crate::protocol::{FileEdit, FilePage, ShowLine, ThreadSummary};
use crate::transcripts::native_entries;

/// A family's log as folded for the views across families: each thread's
/// summary so far and the merge requests' deltas. A thread's summary read
/// every line of its conversation again each time its log grew; now only
/// the lines added are read (ADR 0117).
#[derive(Default)]
pub(crate) struct FamilyFold {
    version: usize,
    pub(crate) threads: HashMap<ThreadId, ThreadFold>,
    pub(crate) requests: Vec<Delta>,
}

impl FamilyFold {
    /// Folds the next delta of the family's log.
    pub(crate) fn push(&mut self, delta: &Delta) {
        if let Op::Mr(_) = delta.op {
            self.requests.push(delta.clone());
        }
        self.threads.entry(delta.thread).or_default().push(delta);
        self.version += 1;
    }
}

/// What a thread's summary reads from its own deltas, folded in order.
#[derive(Default, Clone)]
pub(crate) struct ThreadFold {
    transcripts: std::sync::Arc<std::sync::Mutex<Transcripts>>,
    named: Option<String>,
    first_prompt: Option<String>,
    messages: usize,
    /// The agent of the last line its sessions recorded.
    agent: Option<String>,
    /// That line's session, and the account each session runs on.
    session: Option<String>,
    accounts: HashMap<String, String>,
    /// The name an ACP session's latest `session` record gives its agent.
    acp_name: Option<String>,
    edits: usize,
    shared: bool,
    forked_from: Option<ThreadId>,
    lease: Option<silt_types::DeviceId>,
    last_ms: Option<i64>,
    /// The agent whose cloud it runs in, and its id there.
    cloud: Option<(String, String)>,
    labels: BTreeMap<String, String>,
    /// When the thread last recorded anything.
    pub(crate) moved_ms: Option<i64>,
    /// Where its turns start and its agent compacted, to place search hits.
    pub(crate) placing: crate::search::Placing,
}

impl ThreadFold {
    fn push(&mut self, delta: &Delta) {
        self.moved_ms = self.moved_ms.max(Some(delta.time_ms));
        if delta.op.is_activity() {
            self.last_ms = self.last_ms.max(Some(delta.time_ms));
        }
        self.shared |= matches!(delta.author, Author::Others { .. });
        match &delta.op {
            Op::Text { .. } => self.edits += 1,
            Op::Fork { from } => {
                self.forked_from.get_or_insert(*from);
            }
            Op::Lease { device, .. } => self.lease = Some(*device),
            Op::Conv(conv) => self.push_conversation(delta, conv),
            _ => {}
        }
    }

    fn push_conversation(&mut self, delta: &Delta, conv: &ConvOp) {
        if !matches!(conv, ConvOp::Native { .. }) {
            self.placing.push(delta, &[]);
        }
        match conv {
            ConvOp::Title(title) => self.named = Some(title.clone()),
            ConvOp::Label { key, value } => match value {
                Some(value) => {
                    if self.labels.contains_key(key) || self.labels.len() < silt_log::MAX_LABELS {
                        self.labels.insert(key.clone(), value.clone());
                    }
                }
                None => {
                    self.labels.remove(key);
                }
            },
            ConvOp::CloudSession { .. } | ConvOp::CloudThread { .. } => {
                if self.cloud.is_none() {
                    self.cloud = silt_proto::view::cloud_of(conv);
                }
            }
            ConvOp::SessionAccount { session, account } => {
                self.accounts.insert(session.id.clone(), account.clone());
            }
            ConvOp::Native { session, line, .. } => {
                self.agent = Some(session.agent.clone());
                if self.session.as_deref() != Some(session.id.as_str()) {
                    self.session = Some(session.id.clone());
                }
                if session.agent == silt_agents::acp::AGENT
                    && let Some(name) = silt_agents::acp::name_of(line)
                {
                    self.acp_name = Some(name);
                }
                if let Some(title) = ai_title(line) {
                    self.named = Some(title);
                }
                let entries = {
                    let mut transcripts = self.transcripts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    native_entries(&mut transcripts, delta)
                };
                self.placing.push(delta, &entries);
                for entry in entries {
                    match entry {
                        Entry::User { text } => {
                            self.messages += 1;
                            if self.first_prompt.is_none() {
                                self.first_prompt =
                                    text.lines().find(|line| !line.trim().is_empty()).map(|line| clip_title(line.trim()));
                            }
                        }
                        Entry::Assistant { .. } => self.messages += 1,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// What a thread's summary reads from its log, kept until the family's log
/// grows: parsing every line of every conversation is the listing's cost.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct LoggedSummary {
    title: Option<String>,
    agent: Option<String>,
    messages: usize,
    edits: usize,
    shared: bool,
    forked_from: Option<String>,
    lease: Option<silt_types::DeviceId>,
    last_ms: Option<i64>,
    cloud: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
}

impl LoggedSummary {
    pub(crate) fn last_ms(&self) -> Option<i64> {
        self.last_ms
    }

    pub(crate) fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }
}

impl Core {
    /// Every thread here but those in the trash.
    pub(crate) fn thread_summaries(&self) -> Vec<ThreadSummary> {
        self.summaries(|thread| !self.deleted.contains(&thread))
    }

    pub(crate) fn summaries(&self, include: impl Fn(ThreadId) -> bool) -> Vec<ThreadSummary> {
        // A person's memory is a thread only to sync it (ADR 0137).
        let records: Vec<&ThreadRecord> =
            self.thread_records().values().filter(|record| include(record.id) && !silt_types::is_memory(&record.repo)).collect();
        let logged = self.logged_summaries(&records);
        let checked_out: HashSet<ThreadId> = self.checkouts.values().map(|checkout| checkout.record.thread).collect();
        let mrs = self.mr_list(None).unwrap_or_default();
        let merged: HashSet<&str> = mrs.iter().filter(|mr| mr.status == "approved").map(|mr| mr.fork.as_str()).collect();
        let reviewing: HashSet<&str> = mrs
            .iter()
            .filter(|mr| mr.status == "open")
            .filter(|mr| {
                self.find_thread(&mr.target)
                    .ok()
                    .and_then(|target| self.threads.get(&target))
                    .is_some_and(|target| target.owner.is_empty() || target.owner == self.own_user(target.id))
            })
            .map(|mr| mr.target.as_str())
            .collect();
        let mut summaries: Vec<ThreadSummary> = records
            .into_iter()
            .map(|record| {
                let logged = logged[&record.id].clone();
                let lease = logged.lease;
                let checked_out = checked_out.contains(&record.id);
                let diverged = self.syncs.get(&record.family).is_some_and(|sync| sync.diverged().is_some());
                let location = if diverged {
                    "diverged"
                } else if lease.is_some_and(|holder| Some(holder) != self.device_for(record.id)) {
                    "moved"
                } else if checked_out || !record.repo_root.as_os_str().is_empty() {
                    // A later thread in the same folder takes its checkout over, and this one stays here.
                    "here"
                } else {
                    "remote"
                };
                ThreadSummary {
                    id: record.id.to_string(),
                    repo: if record.repo.is_empty() { record.repo_root.display().to_string() } else { record.repo.clone() },
                    title: logged.title,
                    created_ms: record.created_ms,
                    agent: logged.agent,
                    account: logged.account,
                    messages: logged.messages,
                    edits: logged.edits,
                    shared: logged.shared,
                    location: location.into(),
                    forked_from: logged.forked_from,
                    owner: record.owner.clone(),
                    collaborators: self.collaborators.of(record.id),
                    writable: self.may_write(record.id),
                    agent_state: self.shown_state(record.id),
                    background: self.shown_background(record.id),
                    last_ms: logged.last_ms.unwrap_or(record.created_ms),
                    merged: merged.contains(record.id.to_string().as_str()),
                    review: reviewing.contains(record.id.to_string().as_str()),
                    mine: self.personal.mine(record.id),
                    visibility: self.visibility.get(&record.id).cloned(),
                    server: self.remote_of(record.family).map(|remote| remote.config.url.clone()),
                    local_only: self.homes.get(&record.family) == Some(&crate::homes::Home::Local),
                    workspace: Some(self.family_workspace(record.family).id.to_string()),
                    cloud_agent: logged.cloud.as_ref().map(|(agent, _)| agent.clone()),
                    cloud: logged.cloud.map(|(_, id)| id),
                    machine: lease
                        .or_else(|| self.made_on(record.id))
                        .filter(|holder| matches!(location, "moved" | "remote") && Some(*holder) != self.device_for(record.id))
                        .and_then(|holder| self.machine_name(holder))
                        .map(str::to_owned),
                    terminal: self.shown_in_terminal(record.id),
                    agent_settings: self
                        .agent_runs
                        .get(&record.id)
                        .filter(|run| !run.settings.is_empty())
                        .map(|run| silt_proto::view::KeptSettings { agent: run.agent.clone(), settings: run.settings.clone() }),
                    computer: self.computer_added(record.id),
                    labels: logged.labels,
                }
            })
            .collect();
        summaries.sort_by_key(|summary| summary.created_ms);
        summaries
    }

    /// What each of `records`' summaries reads from its log: from its
    /// family's digest while it says what the family holds, else from what
    /// was folded of its log, the deltas added since folded in first.
    fn logged_summaries(&self, records: &[&ThreadRecord]) -> HashMap<ThreadId, LoggedSummary> {
        let mut logged = HashMap::new();
        let mut folding: BTreeSet<FamilyId> = BTreeSet::new();
        for record in records {
            match self.digested(record.family).and_then(|digest| digest.threads.get(&record.id)) {
                Some(digested) => {
                    logged.insert(record.id, digested.summary.clone());
                }
                None => {
                    folding.insert(record.family);
                }
            }
        }
        for family in folding {
            let records: Vec<&ThreadRecord> = records.iter().copied().filter(|record| record.family == family).collect();
            logged.extend(self.summaries_in(family, &records));
        }
        logged
    }

    /// The summaries of `records`, threads of `family`, read from its log.
    pub(crate) fn summaries_in(&self, family: FamilyId, records: &[&ThreadRecord]) -> HashMap<ThreadId, LoggedSummary> {
        let folds: Vec<(ThreadId, Option<ThreadFold>)> = self
            .folded(family, |folded| records.iter().map(|record| (record.id, folded.threads.get(&record.id).cloned())).collect());
        folds
            .into_iter()
            .map(|(thread, fold)| {
                let record = &self.thread_records()[&thread];
                (thread, self.summary_folded(record, &fold.unwrap_or_default()))
            })
            .collect()
    }

    /// `then` given the family's log folded: what was folded before, and
    /// the deltas added since (ADR 0117).
    pub(crate) fn folded<T>(&self, family: FamilyId, then: impl FnOnce(&FamilyFold) -> T) -> T {
        let mut folds = self.summary_folds.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let length = self.local_log_len(family);
        let fold = folds.entry(family).or_default();
        if fold.version > length {
            *fold = FamilyFold::default();
        }
        if fold.version < length {
            for delta in crate::sync::log_since_in(&self.families, family, fold.version) {
                fold.push(delta);
            }
            fold.version = length;
        }
        then(fold)
    }

    fn summary_folded(&self, record: &ThreadRecord, fold: &ThreadFold) -> LoggedSummary {
        let inherited = || {
            let family = self.families.get(&record.family)?;
            let inherited: Vec<&Delta> = family.history(record.id).into_iter().map(|item| item.delta).collect();
            title(&inherited)
        };
        LoggedSummary {
            // A fork says so until its own first prompt names it, so it isn't taken for its source.
            title: fold.named.clone().or_else(|| fold.first_prompt.clone()).or_else(|| match fold.forked_from {
                Some(from) => Some(format!("Fork of {}", inherited().unwrap_or_else(|| from.short()))),
                None => inherited(),
            }),
            agent: fold.agent.as_ref().map(|agent| {
                if agent == silt_agents::acp::AGENT {
                    fold.acp_name.clone().unwrap_or_else(|| agent.clone())
                } else {
                    silt_agents::agent(agent).map_or_else(|| agent.clone(), |known| known.command().to_owned())
                }
            }),
            messages: fold.messages,
            edits: fold.edits,
            shared: fold.shared,
            forked_from: fold.forked_from.map(|from| from.to_string()),
            lease: fold.lease,
            last_ms: fold.last_ms,
            cloud: fold.cloud.clone(),
            labels: fold.labels.clone(),
            account: fold
                .session
                .as_ref()
                .and_then(|session| fold.accounts.get(session))
                .filter(|account| account.as_str() != silt_workspace::DEFAULT_ACCOUNT)
                .cloned(),
        }
    }

    /// The thread's conversation across compactions, with the files each tool
    /// call changed listed after its result.
    pub(crate) fn show(&self, thread: ThreadId) -> Vec<ShowLine> {
        let family_id = self.thread_records()[&thread].family;
        if let Some(family) = self.families().get(&family_id) {
            return self.show_items(family, thread, family.history(thread));
        }
        let log = self.local_log(family_id);
        let rewound = silt_log::rewound_in(log, thread);
        let conversation: Vec<HistoryItem<'_>> = log
            .iter()
            .filter(|delta| delta.thread == thread && matches!(delta.op, Op::Conv(_)))
            .map(|delta| HistoryItem { delta, source: HistorySource::Own, rewound: rewound.contains(&delta.span.first()) })
            .collect();
        self.show_lines(None, thread, conversation)
    }

    /// Lines for `items` of `thread`'s history, with headings where the
    /// history moves between inherited, upstream and own parts.
    pub(crate) fn show_items(&self, family: &Family, thread: ThreadId, items: Vec<HistoryItem<'_>>) -> Vec<ShowLine> {
        self.show_lines(Some(family), thread, items)
    }

    fn show_lines(&self, family: Option<&Family>, thread: ThreadId, items: Vec<HistoryItem<'_>>) -> Vec<ShowLine> {
        let mut bases = RepoBases::maybe(None, self.store.blobs());
        let edits = family.map(|family| edits_by_tool(family, &mut bases, thread)).unwrap_or_default();
        let mut lines = Vec::new();
        let mut transcripts = Transcripts::default();
        let mut segment = (HistorySource::Own, thread);
        for item in items {
            let delta = item.delta;
            if (item.source, delta.thread) != segment && (item.source != HistorySource::Own || segment.0 != HistorySource::Own) {
                let label = match item.source {
                    HistorySource::Inherited => format!("from thread {} (before this fork)", delta.thread.short()),
                    HistorySource::Upstream => format!("upstream progress in thread {}", delta.thread.short()),
                    HistorySource::Own => format!("thread {}", thread.short()),
                };
                lines.push(ShowLine::Segment { label });
            }
            segment = (item.source, delta.thread);
            match &delta.op {
                Op::Merge { from, mr: None } => {
                    lines.push(ShowLine::Event { text: format!("pulled newer work from thread {}", from.short()) })
                }
                Op::Conv(ConvOp::Merged { from, title, summary, .. }) => lines.push(ShowLine::Event {
                    text: format!(
                        "merged \"{title}\" from fork {} (read it with `silt show {}`): {summary}",
                        from.short(),
                        from.short()
                    ),
                }),
                Op::Conv(ConvOp::Turn { mark, .. }) => {
                    if let TurnMark::PromptSubmitted | TurnMark::Stopped = mark {
                        lines.push(ShowLine::Turn { mark: format!("{mark:?}") });
                    }
                }
                Op::Conv(ConvOp::Native { .. }) => {
                    for entry in native_entries(&mut transcripts, delta) {
                        match entry {
                            Entry::ToolCall { id, name, input, .. } => {
                                lines.push(ShowLine::ToolCall { id, name, input: input.to_string() })
                            }
                            Entry::ToolResult { tool_use_id, text, .. } => {
                                lines.push(ShowLine::Entry { kind: "tool_result".into(), text });
                                if let Some(files) = edits.get(&(Some(tool_use_id.clone()), None)) {
                                    lines.push(ShowLine::Edits {
                                        tool_use_id: Some(tool_use_id),
                                        files: files.clone(),
                                        shared: None,
                                    });
                                }
                            }
                            Entry::Compaction { summary } => lines.push(ShowLine::Compaction { summary }),
                            Entry::Woke { text } => lines.push(ShowLine::Entry { kind: "wake".into(), text }),
                            Entry::Other { .. } => {}
                            other => lines.push(ShowLine::Entry {
                                kind: other.kind().to_owned(),
                                text: other.searchable_text().unwrap_or_default(),
                            }),
                        }
                    }
                }
                _ => {}
            }
        }
        for ((_, shared), files) in edits.iter().filter(|((tool, _), _)| tool.is_none()) {
            lines.push(ShowLine::Edits { tool_use_id: None, files: files.clone(), shared: shared.clone() });
        }
        lines
    }

    pub(crate) fn diff(
        &self,
        thread: ThreadId,
        turns: TurnRange,
        base: Option<&str>,
        only: Only<'_>,
        hide: Hide,
    ) -> Result<String, CoreError> {
        Ok(render_diff(&self.diff_changes(thread, turns, base, only, hide)?))
    }

    /// [`Self::diff`]'s files, each with its counts and how long its part of
    /// the diff is, so a page can ask for one file at a time.
    pub(crate) fn diff_stats(
        &self,
        thread: ThreadId,
        turns: TurnRange,
        base: Option<&str>,
        hide: Hide,
    ) -> Result<Vec<DiffStat>, CoreError> {
        Ok(self.diff_changes(thread, turns, base, Only::default(), hide)?.iter().map(diff_stat).collect())
    }

    /// The family a thread's diff reads, here.
    pub(crate) fn diff_family(&self, thread: ThreadId) -> Result<(FamilyId, &Family), CoreError> {
        let family_id = self.thread_records()[&thread].family;
        let family = self
            .families()
            .get(&family_id)
            .ok_or_else(|| CoreError::Invalid("the thread isn't on this machine yet; use `silt resume`".into()))?;
        Ok((family_id, family))
    }

    /// The files a diff of `thread` changes, without what `hide` leaves out:
    /// what git itself rewrote (ADR 0069), other agents' edits (ADR 0089).
    pub(crate) fn diff_changes(
        &self,
        thread: ThreadId,
        turns: TurnRange,
        base: Option<&str>,
        only: Only<'_>,
        hide: Hide,
    ) -> Result<Vec<FileChange>, CoreError> {
        let (family_id, family) = self.diff_family(thread)?;
        Ok(match diff_range(family, thread, turns, base)? {
            DiffRange::Git { head, rev } => self.diff_against_git(family_id, &head, rev, only)?,
            DiffRange::Versions { from, to } => {
                let paged = only.files.filter(|_| only.path.is_none());
                if let Some(changes) = paged.and_then(|page| self.kept_diff_page(thread, turns, base, hide, &page)) {
                    tracing::debug!(%thread, files = changes.len(), "a page of a diff read from the files its stats listed");
                    let repo = self.family_repo(family_id).ok();
                    let mut bases = RepoBases::maybe(repo.as_ref(), self.store.blobs());
                    return Ok(changes.into_iter().map(|change| change.read(&mut bases)).collect());
                }
                let hidden = family.hidden(hide);
                self.changes_in(family_id, &from, &to, only, hidden.as_ref())
            }
        })
    }

    /// [`Self::diff_changes`] with the texts still to read, and the family
    /// they're of; `None` against a branch, whose files are git's.
    pub(crate) fn diff_changes_to_read(
        &self,
        thread: ThreadId,
        turns: TurnRange,
        base: Option<&str>,
        hide: Hide,
    ) -> Result<Option<(FamilyId, Vec<ChangeToRead>)>, CoreError> {
        let (family_id, family) = self.diff_family(thread)?;
        Ok(match diff_range(family, thread, turns, base)? {
            DiffRange::Git { .. } => None,
            DiffRange::Versions { from, to } => {
                let hidden = family.hidden(hide);
                Some((family_id, self.changes_to_read(family_id, &from, &to, Only::default(), hidden.as_ref())))
            }
        })
    }

    /// [`Self::changes_to_count`] of a thread's diff, and the family it's of;
    /// `None` against a branch, whose files are git's.
    pub(crate) fn diff_changes_to_count(
        &self,
        thread: ThreadId,
        turns: TurnRange,
        base: Option<&str>,
        hide: Hide,
        first: usize,
    ) -> Result<Option<(FamilyId, ToCount)>, CoreError> {
        let (family_id, family) = self.diff_family(thread)?;
        Ok(match diff_range(family, thread, turns, base)? {
            DiffRange::Git { .. } => None,
            DiffRange::Versions { from, to } => {
                let hidden = family.hidden(hide);
                Some((family_id, self.changes_to_count(family_id, &from, &to, hidden.as_ref(), first)))
            }
        })
    }

    /// How the files at `head` differ from a commit's tree in this machine's
    /// clone, such as its main branch as it is now.
    fn diff_against_git(
        &self,
        family_id: FamilyId,
        head: &VersionVector,
        rev: GitBase,
        only: Only<'_>,
    ) -> Result<Vec<FileChange>, CoreError> {
        let family = &self.families()[&family_id];
        let repos = self.family_repos(family_id);
        let names: &[&str] = match rev {
            GitBase::Main => &["origin/HEAD", "origin/main", "origin/master", "main", "master"],
            GitBase::Rev(rev) => &[rev],
        };
        let (repo, commit) = names
            .iter()
            .find_map(|name| repos.iter().find_map(|repo| Some((repo, repo.commit_of(name).ok().flatten()?))))
            .ok_or_else(|| match rev {
                GitBase::Main => CoreError::Invalid("this machine's clone has no main branch".into()),
                GitBase::Rev(rev) => CoreError::Invalid(format!("{rev} names no commit in this machine's clone")),
            })?;
        let in_git: BTreeMap<String, GitOid> = repo
            .files_at(commit)?
            .into_iter()
            .filter(|file| file.mode != silt_git::FileMode::Symlink)
            .map(|file| (file.path, file.oid))
            .collect();
        let ours: BTreeMap<String, InodeId> = family
            .tree()
            .paths_at(head)
            .into_iter()
            .filter(|(_, inode)| family.tree().kind(*inode) == Some(InodeKind::File))
            .collect();
        let text = |base: Base| repos.iter().find_map(|repo| RepoBases::new(repo, self.store.blobs()).text(base));
        let paths: BTreeSet<&String> = in_git.keys().chain(ours.keys()).filter(|path| only.has(path)).collect();
        let mut changes = Vec::new();
        for path in paths {
            let theirs = in_git.get(path).copied();
            let inode = ours.get(path).copied();
            let view = inode.and_then(|inode| family.file_at(inode, head));
            if let (Some(oid), Some(FileView::GitText(same))) = (theirs, &view)
                && oid == *same
            {
                continue;
            }
            let old_text = theirs.map(|oid| text(Base::Git(oid)));
            let new_text = match &view {
                Some(FileView::Text(written)) => Some(Some(written.clone())),
                Some(view @ (FileView::GitText(_) | FileView::TextBlob(_))) => Some(view.base().and_then(text)),
                Some(FileView::Blob(_) | FileView::Unrecorded { .. }) => Some(None),
                None => None,
            };
            if old_text == new_text {
                continue;
            }
            let binary = matches!(old_text, Some(None)) || matches!(new_text, Some(None));
            changes.push(FileChange {
                inode,
                old_path: theirs.map(|_| path.clone()),
                new_path: view.as_ref().map(|_| path.clone()),
                old_text: old_text.flatten().unwrap_or_default(),
                new_text: new_text.flatten().unwrap_or_default(),
                binary,
                old_blob: None,
                new_blob: blob_of(view.as_ref()),
                old_unrecorded: None,
                new_unrecorded: unread(view.as_ref(), || {
                    inode.and_then(|inode| family.content_source_where(inode, |id| head.contains(id)))
                }),
                not_kept: self.not_kept_file([blob_of(view.as_ref())]),
            });
        }
        Ok(page_of(changes, only.files))
    }

    /// A file of the thread as a permalink shows it: at the version the link
    /// names, or at the thread's head for a new link (ADR 0031).
    pub(crate) fn file_for_link(&self, thread: ThreadId, query: &silt_proto::view::FileQuery) -> Result<FileAt, CoreError> {
        let family_id = self.threads[&thread].family;
        let family = self.families().get(&family_id).ok_or_else(|| {
            CoreError::Invalid(format!("thread {} isn't on this machine yet; resume or fork it first", thread.short()))
        })?;
        let at = match &query.at {
            Some(text) => text.parse().map_err(|_| CoreError::Invalid(format!("{text:?} is not a version")))?,
            None => family.thread_head(thread),
        };
        let missing = || CoreError::Invalid(format!("the thread had no {} at that version", query.path));
        let (mut media, mut unrecorded, mut not_kept) = (None, None, None);
        let text = match family.file_in_thread_at(thread, &query.path, &at).ok_or_else(missing)? {
            FileView::Text(text) => Some(text),
            view @ (FileView::GitText(_) | FileView::TextBlob(_)) => {
                let base = view.base().expect("a text base");
                let found = match base {
                    Base::Blob(_) => RepoBases::maybe(None, self.store.blobs()).text(base),
                    Base::Git(_) => {
                        self.family_repos(family_id).iter().find_map(|repo| RepoBases::new(repo, self.store.blobs()).text(base))
                    }
                };
                Some(found.ok_or_else(|| CoreError::Invalid(format!("this machine lacks the {base}")))?)
            }
            // Never read, so there's nothing to show (ADR 0146).
            FileView::Unrecorded { size } => {
                unrecorded = Some(UnrecordedFile { size, recordable: self.recordable(thread, &query.path, &at) });
                None
            }
            FileView::Blob(hash) => {
                not_kept = self.not_kept_file([Some(hash)]);
                // An image, a video or a sound plays on the page, by its blob (ADR 0121).
                media = not_kept.is_none().then(|| self.file_media(hash, &query.path)).flatten();
                if media.is_some() {
                    self.shows_file(thread, hash);
                }
                None
            }
        };
        Ok(FileAt { path: query.path.clone(), at: at.to_string(), text, media, unrecorded, not_kept })
    }

    /// [`Self::file_for_link`] for a binary version this machine lacks,
    /// asking its server whether anyone kept it (ADR 0146).
    pub(crate) async fn file_asking(&self, thread: ThreadId, query: &silt_proto::view::FileQuery) -> Result<FileAt, CoreError> {
        let mut file = self.file_for_link(thread, query)?;
        if file.text.is_some() || file.unrecorded.is_some() || file.not_kept.is_some() {
            return Ok(file);
        }
        let family_id = self.threads[&thread].family;
        let at: Frontier = file.at.parse().map_err(|_| CoreError::Invalid(format!("{} is not a version", file.at)))?;
        let Some(FileView::Blob(hash)) = self.families()[&family_id].file_in_thread_at(thread, &query.path, &at) else {
            return Ok(file);
        };
        if self.ask_if_kept(family_id, hash).await {
            file.not_kept = self.not_kept_file([Some(hash)]);
            file.media = None;
        }
        Ok(file)
    }

    /// Whether no one has blob `hash`, which this machine lacks, asking the
    /// family's server when this machine doesn't know yet (ADR 0146).
    pub(crate) async fn ask_if_kept(&self, family: FamilyId, hash: BlobHash) -> bool {
        let blobs = self.store.blobs();
        if blobs.not_kept(hash).is_some() {
            return true;
        }
        if blobs.contains(hash) {
            return false;
        }
        let Some(remote) = self.remote_of(family) else {
            return false;
        };
        match remote.blob_state(hash).await {
            Ok(state) => {
                crate::sync::note_if_not_kept(&self.store, hash, &state);
                blobs.not_kept(hash).is_some()
            }
            Err(error) => {
                tracing::debug!(%hash, %error, "could not ask the server whether a file was kept");
                false
            }
        }
    }

    /// What's known of the first of `blobs` no one has (ADR 0146).
    pub(crate) fn not_kept_file<const N: usize>(&self, blobs: [Option<BlobHash>; N]) -> Option<silt_proto::view::NotKeptFile> {
        not_kept_file(self.store.blobs(), blobs)
    }

    /// Whether this machine can record the unrecorded file at `path` as `at`
    /// has it: it holds the thread's checkout, and the file hasn't changed
    /// since `at` (ADR 0146).
    fn recordable(&self, thread: ThreadId, path: &str, at: &Frontier) -> bool {
        let family = &self.families()[&self.threads[&thread].family];
        let has_checkout = self.checkouts.values().any(|checkout| checkout.record.thread == thread);
        let (then, now) = (family.graph().version_vector(at), family.graph().version_vector(&family.thread_head(thread)));
        let source = |vv: &VersionVector| {
            let inode = *family.tree().paths_at(vv).get(path)?;
            Some((inode, family.content_source_where(inode, |id| vv.contains(id))?))
        };
        has_checkout && source(&then).is_some_and(|then| Some(then) == source(&now))
    }

    /// What a binary file is when it's an image, a video or a sound: by its first
    /// bytes when it's here, else by its name, as the server has it.
    fn file_media(&self, hash: silt_types::BlobHash, path: &str) -> Option<silt_proto::view::FileMedia> {
        let (media_type, size) = match self.store.blobs().open(hash) {
            Ok(blob) => {
                let size = blob.len();
                let mut head = Vec::with_capacity(silt_media::HEAD);
                std::io::Read::read_to_end(&mut std::io::Read::take(blob, silt_media::HEAD as u64), &mut head).ok()?;
                (silt_media::sniff(&head)?.0, size)
            }
            Err(_) => (media_type_by_name(path)?, 0),
        };
        Some(silt_proto::view::FileMedia { blob: hash.to_string(), media_type: media_type.to_owned(), size })
    }

    /// How the family's files differ between two versions.
    pub(crate) fn changes(&self, family_id: FamilyId, before: &VersionVector, after: &VersionVector) -> Vec<FileChange> {
        self.changes_in(family_id, before, after, Only::default(), None)
    }

    /// [`Self::changes`], in path order, only those `only` names, without
    /// the edits in `hidden`.
    fn changes_in(
        &self,
        family_id: FamilyId,
        before: &VersionVector,
        after: &VersionVector,
        only: Only<'_>,
        hidden: Option<&Hidden>,
    ) -> Vec<FileChange> {
        let to_read = self.changes_to_read(family_id, before, after, only, hidden);
        let repo = self.family_repo(family_id).ok();
        let mut bases = RepoBases::maybe(repo.as_ref(), self.store.blobs());
        to_read.into_iter().map(|change| change.read(&mut bases)).collect()
    }

    /// [`Self::changes_in`] with the texts still to read: those of git's
    /// and of blobs are read from disk, which for a change of thousands of
    /// files takes a while and needs nothing of the family.
    pub(crate) fn changes_to_read(
        &self,
        family_id: FamilyId,
        before: &VersionVector,
        after: &VersionVector,
        only: Only<'_>,
        hidden: Option<&Hidden>,
    ) -> Vec<ChangeToRead> {
        let Some(family) = self.families().get(&family_id) else {
            return Vec::new();
        };
        let hidden = hidden.filter(|hidden| !hidden.is_empty());
        let compared = self.files_compared(family_id, family, before, after, only, hidden);
        self.changes_compared(family, before, after, only.files, hidden, compared)
    }

    /// [`Self::changes_to_read`] of a whole diff, for its stats. A diff of
    /// thousands of files whose paths changed, as files written, has its
    /// first `first` read now and the rest left to read off the turn: their
    /// paths alone make them changes, and reading their states was seconds
    /// of the turn (ADR 0204).
    pub(crate) fn changes_to_count(
        &self,
        family_id: FamilyId,
        before: &VersionVector,
        after: &VersionVector,
        hidden: Option<&Hidden>,
        first: usize,
    ) -> ToCount {
        let Some(family) = self.families().get(&family_id) else {
            return ToCount::Ready(Vec::new());
        };
        let hidden = hidden.filter(|hidden| !hidden.is_empty());
        let mut compared = self.files_compared(family_id, family, before, after, Only::default(), hidden);
        // A turn's files whose paths stayed were read off the turn with its
        // comparison (#852).
        let read_apart = hidden.is_none().then(|| self.turn_compared.changes(family_id, before, after)).flatten();
        let mut changed = match read_apart {
            Some(changes) => {
                compared.retain(|compared| compared.old_path != compared.new_path);
                let mut changed = changes.to_vec();
                if compared.len() + changed.len() <= crate::diff_kept::COUNTED_IN_TURN {
                    changed.extend(self.changes_compared(family, before, after, None, hidden, compared));
                    changed.sort_by(|a, b| a.path().cmp(b.path()));
                    return ToCount::Ready(changed);
                }
                changed
            }
            None => {
                let kept_paths = compared.iter().filter(|compared| compared.old_path == compared.new_path).count();
                if compared.len() <= crate::diff_kept::COUNTED_IN_TURN || kept_paths > VIEWED_IN_TURN {
                    return ToCount::Ready(self.changes_compared(family, before, after, None, hidden, compared));
                }
                // Those whose paths stayed are changes only if their content did.
                let kept: Vec<Compared> = compared.extract_if(.., |compared| compared.old_path == compared.new_path).collect();
                self.changes_compared(family, before, after, None, hidden, kept)
            }
        };
        changed.sort_by(|a, b| a.path().cmp(b.path()));
        compared.sort_by(|a, b| a.path().cmp(b.path()));
        let mut changed = changed.into_iter().peekable();
        let mut entries = Vec::with_capacity(compared.len() + changed.len());
        for compared in compared {
            while let Some(read) = changed.next_if(|read| read.path() < compared.path()) {
                entries.push(Later::Read(Box::new(read)));
            }
            entries.push(Later::ToRead(compared));
        }
        entries.extend(changed.map(|read| Later::Read(Box::new(read))));
        let listed = &entries[..first.min(entries.len())];
        let now =
            listed.iter().filter_map(|entry| if let Later::ToRead(compared) = entry { Some(compared.clone()) } else { None });
        let mut read_now = self.changes_compared(family, before, after, None, hidden, now.collect()).into_iter();
        let first: Vec<ChangeToRead> = listed
            .iter()
            .filter_map(|entry| match entry {
                Later::Read(read) => Some(read.as_ref().clone()),
                Later::ToRead(_) => read_now.next(),
            })
            .collect();
        let inodes: Vec<InodeId> = entries
            .iter()
            .filter_map(|entry| if let Later::ToRead(compared) = entry { Some(compared.inode) } else { None })
            .collect();
        ToCount::Later {
            first,
            later: Box::new(LaterChanges {
                files: family.files_apart(&inodes),
                entries,
                before: before.clone(),
                after: after.clone(),
                hidden: hidden.cloned(),
                blobs: self.store.blobs().clone(),
            }),
        }
    }

    /// The files whose paths or content may differ between `before` and
    /// `after`, as their trees and the deltas between them tell. A turn's,
    /// with nothing hidden, come from those compared off the turn (#850).
    fn files_compared(
        &self,
        family_id: FamilyId,
        family: &Family,
        before: &VersionVector,
        after: &VersionVector,
        only: Only<'_>,
        hidden: Option<&Hidden>,
    ) -> Vec<Compared> {
        let only_these = |compared: &Compared| {
            compared.old_path.as_deref().is_some_and(|path| only.has(path))
                || compared.new_path.as_deref().is_some_and(|path| only.has(path))
        };
        if hidden.is_none()
            && let Some(kept) = self.turn_compared.kept(family_id, before, after)
        {
            return kept.iter().filter(|compared| only_these(compared)).cloned().collect();
        }
        let started = std::time::Instant::now();
        let compared = match hidden {
            None => {
                let now = family.graph().version_vector(family.graph().frontier());
                compare_trees(family.tree(), &now, before, after, &family.touched_between(before, after))
            }
            Some(hidden) => {
                let seen = |vv: &VersionVector, id: DeltaId| vv.contains(id) && !hidden.contains(id);
                let files = |tree: &silt_crdt::FileTree| -> BTreeMap<InodeId, String> {
                    tree.paths()
                        .into_iter()
                        .filter(|(_, inode)| tree.kind(*inode) == Some(InodeKind::File))
                        .map(|(path, inode)| (inode, path))
                        .collect()
                };
                let before_files = files(&family.tree().at(|id| seen(before, id)));
                let after_files = files(&family.tree().at(|id| seen(after, id)));
                compared_of(before_files, after_files, &family.touched_between(before, after))
            }
        };
        self.pulse.note_since("trees_ms", started);
        self.pulse.note("files_compared", compared.len() as u64);
        compared.into_iter().filter(only_these).collect()
    }

    /// Those of `compared` that changed, their states read now, in their
    /// paths' order and paged.
    pub(crate) fn changes_compared(
        &self,
        family: &Family,
        before: &VersionVector,
        after: &VersionVector,
        files: Option<FilePage>,
        hidden: Option<&Hidden>,
        compared: Vec<Compared>,
    ) -> Vec<ChangeToRead> {
        let started = std::time::Instant::now();
        let inodes: Vec<InodeId> = compared.iter().map(|compared| compared.inode).collect();
        let viewed = family.files_apart(&inodes).read_with(|state| Viewed::of(state, before, after, hidden));
        let mut changed: Vec<_> =
            compared.into_iter().zip(viewed).filter_map(|(compared, viewed)| change_of(compared, viewed)).collect();
        self.pulse.note_since("compared_ms", started);
        changed.sort_by(|(_, old_a, new_a, ..), (_, old_b, new_b, ..)| {
            new_a.as_ref().or(old_a.as_ref()).cmp(&new_b.as_ref().or(old_b.as_ref()))
        });
        // Texts are read only for the page asked for: a change touching
        // thousands of files shows them a page at a time.
        page_of(changed, files)
            .into_iter()
            .map(|(inode, old_path, new_path, old, new, sources)| {
                change_to_read(self.store.blobs(), inode, old_path, new_path, old, new, sources)
            })
            .collect()
    }
}

/// How many files whose paths stayed a large diff's stats read on the turn
/// at most, to tell whether their content changed; past it, all its files
/// are read there.
const VIEWED_IN_TURN: usize = 2000;

/// A file in both or either of a diff's versions, by its path in each.
#[derive(Clone)]
pub(crate) struct Compared {
    pub(crate) inode: InodeId,
    pub(crate) old_path: Option<String>,
    pub(crate) new_path: Option<String>,
}

/// A counted file: which it is, and its path where the diff starts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Listed {
    pub(crate) inode: InodeId,
    pub(crate) old_path: Option<String>,
}

/// The files whose paths or content may differ between `before` and
/// `after` in `tree`, `now` being its own version: one no delta between
/// the two touched is the same on both sides. Needs nothing of the core,
/// so a large family's is worked out off its turn (#850).
pub(crate) fn compare_trees(
    tree: &silt_crdt::FileTree,
    now: &VersionVector,
    before: &VersionVector,
    after: &VersionVector,
    touched: &HashSet<InodeId>,
) -> Vec<Compared> {
    let files_at = |vv: &VersionVector| -> BTreeMap<InodeId, String> {
        // The tree as it is now needs no rewinding.
        let paths = if vv == now { tree.paths() } else { tree.paths_at(vv) };
        paths
            .into_iter()
            .filter(|(_, inode)| tree.kind(*inode) == Some(InodeKind::File))
            .map(|(path, inode)| (inode, path))
            .collect()
    };
    compared_of(files_at(before), files_at(after), touched)
}

fn compared_of(
    mut before_files: BTreeMap<InodeId, String>,
    mut after_files: BTreeMap<InodeId, String>,
    touched: &HashSet<InodeId>,
) -> Vec<Compared> {
    let inodes: BTreeSet<InodeId> = before_files.keys().chain(after_files.keys()).copied().collect();
    inodes
        .into_iter()
        .map(|inode| Compared { inode, old_path: before_files.remove(&inode), new_path: after_files.remove(&inode) })
        .filter(|compared| compared.old_path != compared.new_path || touched.contains(&compared.inode))
        .collect()
}

impl Compared {
    fn path(&self) -> &str {
        self.new_path.as_deref().or(self.old_path.as_deref()).unwrap_or_default()
    }
}

/// A whole diff's changes to count.
pub(crate) enum ToCount {
    Ready(Vec<ChangeToRead>),
    /// Its first page read, and the whole of it to read off the turn.
    Later {
        first: Vec<ChangeToRead>,
        later: Box<LaterChanges>,
    },
}

enum Later {
    Read(Box<ChangeToRead>),
    ToRead(Compared),
}

/// A diff's changes, in their paths' order, with the states of those
/// whose paths changed to read: needing nothing of the core, it's read off
/// its turn.
pub(crate) struct LaterChanges {
    files: silt_log::FilesApart,
    entries: Vec<Later>,
    before: VersionVector,
    after: VersionVector,
    hidden: Option<Hidden>,
    blobs: silt_store::BlobStore,
}

impl LaterChanges {
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn read(self) -> Vec<ChangeToRead> {
        let Self { files, entries, before, after, hidden, blobs } = self;
        let mut viewed = files.read_with(|state| Viewed::of(state, &before, &after, hidden.as_ref())).into_iter();
        entries
            .into_iter()
            .map(|entry| match entry {
                Later::Read(read) => *read,
                Later::ToRead(Compared { inode, old_path, new_path }) => {
                    let viewed = viewed.next().unwrap_or_default();
                    let (old, new) = (old_path.as_ref().and(viewed.old), new_path.as_ref().and(viewed.new));
                    let sources = (old.is_some().then_some(viewed.old_source).flatten(), viewed.new_source);
                    change_to_read(&blobs, inode, old_path, new_path, old, new, sources)
                }
            })
            .collect()
    }
}

/// The files of `kept`, whose paths stayed, whose content changed, read
/// from `files`, taken of the same files in the same order: needing
/// nothing of the core, a large turn's are read off its turn (#852).
pub(crate) fn kept_changes(
    files: silt_log::FilesApart,
    kept: Vec<Compared>,
    before: &VersionVector,
    after: &VersionVector,
    blobs: &silt_store::BlobStore,
) -> Vec<ChangeToRead> {
    let viewed = files.read_with(|state| Viewed::of(state, before, after, None));
    kept.into_iter()
        .zip(viewed)
        .filter_map(|(compared, viewed)| change_of(compared, viewed))
        .map(|(inode, old_path, new_path, old, new, sources)| change_to_read(blobs, inode, old_path, new_path, old, new, sources))
        .collect()
}

type Change = (InodeId, Option<String>, Option<String>, Option<FileView>, Option<FileView>, (Option<DeltaId>, Option<DeltaId>));

/// `compared` as it was viewed, unless it's the same on both sides.
fn change_of(Compared { inode, old_path, new_path }: Compared, viewed: Viewed) -> Option<Change> {
    let (old, new) = (old_path.as_ref().and(viewed.old), new_path.as_ref().and(viewed.new));
    // Two versions never read are told apart by the deltas that set them (ADR 0146).
    let unread_changed = matches!(old, Some(FileView::Unrecorded { .. })) && viewed.old_source != viewed.new_source;
    if old == new && old_path == new_path && !unread_changed {
        return None;
    }
    let sources = (old.is_some().then_some(viewed.old_source).flatten(), viewed.new_source);
    Some((inode, old_path, new_path, old, new, sources))
}

/// A file as of a diff's two versions, and the deltas that set each.
#[derive(Default)]
struct Viewed {
    old: Option<FileView>,
    new: Option<FileView>,
    old_source: Option<DeltaId>,
    new_source: Option<DeltaId>,
}

impl Viewed {
    fn of(state: Option<&silt_log::FileApart>, before: &VersionVector, after: &VersionVector, hidden: Option<&Hidden>) -> Self {
        let Some(state) = state else {
            return Self::default();
        };
        let seen = |vv: &VersionVector, id: DeltaId| vv.contains(id) && !hidden.is_some_and(|hidden| hidden.contains(id));
        Self {
            old: state.view_where(|id| seen(before, id)),
            new: state.view_where(|id| seen(after, id)),
            old_source: state.source_where(|id| seen(before, id)),
            new_source: state.source_where(|id| seen(after, id)),
        }
    }
}

/// A changed file to read, from its two versions and the deltas that set
/// each.
fn change_to_read(
    blobs: &silt_store::BlobStore,
    inode: InodeId,
    old_path: Option<String>,
    new_path: Option<String>,
    old: Option<FileView>,
    new: Option<FileView>,
    (old_source, new_source): (Option<DeltaId>, Option<DeltaId>),
) -> ChangeToRead {
    ChangeToRead {
        change: FileChange {
            inode: Some(inode),
            binary: [&old, &new].iter().any(|view| matches!(view, Some(FileView::Blob(_) | FileView::Unrecorded { .. }))),
            old_blob: blob_of(old.as_ref()),
            new_blob: blob_of(new.as_ref()),
            old_unrecorded: unread(old.as_ref(), || old_source),
            new_unrecorded: unread(new.as_ref(), || new_source),
            not_kept: not_kept_file(blobs, [blob_of(new.as_ref()), blob_of(old.as_ref())]),
            old_text: String::new(),
            new_text: String::new(),
            old_path,
            new_path,
        },
        old,
        new,
    }
}

/// The title the agent gave the conversation, or else its first prompt.
pub(crate) fn title(conversation: &[&Delta]) -> Option<String> {
    named_title(conversation).or_else(|| first_prompt_and_messages(conversation).0)
}

/// The conversation's first prompt as a title, and how many prompts and
/// replies it has, read in one pass.
fn first_prompt_and_messages(conversation: &[&Delta]) -> (Option<String>, usize) {
    let mut transcripts = Transcripts::default();
    let mut first_prompt = None;
    let mut messages = 0;
    for entry in conversation.iter().flat_map(|delta| native_entries(&mut transcripts, delta)) {
        match entry {
            Entry::User { text } => {
                messages += 1;
                if first_prompt.is_none() {
                    first_prompt = text.lines().find(|line| !line.trim().is_empty()).map(|line| clip_title(line.trim()));
                }
            }
            Entry::Assistant { .. } => messages += 1,
            _ => {}
        }
    }
    (first_prompt, messages)
}

fn named_title(conversation: &[&Delta]) -> Option<String> {
    conversation.iter().rev().find_map(|delta| match &delta.op {
        Op::Conv(ConvOp::Native { line, .. }) => ai_title(line),
        Op::Conv(ConvOp::Title(title)) => Some(title.clone()),
        _ => None,
    })
}

/// The title an agent gave its conversation on `line`, if it did there.
fn ai_title(line: &str) -> Option<String> {
    // Parsing every line of a long conversation to find none is the
    // listing's main cost.
    if !line.contains("ai-title") {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    (value.get("type")?.as_str()? == "ai-title").then(|| value.get("aiTitle")?.as_str().map(str::to_owned)).flatten()
}

fn clip_title(text: &str) -> String {
    const TITLE_CHARS: usize = 60;
    if text.chars().count() <= TITLE_CHARS { text.to_owned() } else { text.chars().take(TITLE_CHARS).collect::<String>() + "…" }
}

/// Who made a group of edits in [`edits_by_tool`].
type EditsBy = (Option<String>, Option<SharedEdits>);

/// Files each tool call changed (`None`: changes made outside tool calls),
/// and apart from them those not this thread's agent's alone (ADR 0089).
fn edits_by_tool(family: &Family, bases: &mut dyn BaseText, thread: ThreadId) -> BTreeMap<EditsBy, Vec<FileEdit>> {
    let shared = |others, sessions: &[silt_log::SessionRef]| {
        let agents = sessions.iter().map(|session| format!("{} {:.8}", session.agent, session.id)).collect();
        Some(SharedEdits { others, agents })
    };
    let mut counts: BTreeMap<EditsBy, BTreeMap<InodeId, (usize, usize)>> = BTreeMap::new();
    for delta in family.log().iter().filter(|delta| delta.thread == thread) {
        let tool = match &delta.author {
            Author::Agent { tool_use_id, .. } => (tool_use_id.clone(), None),
            Author::User => (None, None),
            Author::Import => continue,
            Author::Others { sessions } => (None, shared(true, sessions)),
            Author::Agents { sessions } => (None, shared(false, sessions)),
        };
        let Some(inode) = touched_inode(delta) else {
            continue;
        };
        let counter = counts.entry(tool).or_default().entry(inode).or_default();
        match &delta.op {
            Op::Text { op: silt_crdt::TextOp::Insert { content, .. }, .. } => counter.0 += content.chars().count(),
            Op::Text { op: silt_crdt::TextOp::Delete { len, .. }, .. } => counter.1 += len,
            op => counter.0 += based_chars(bases, op),
        }
    }
    let paths: HashMap<InodeId, String> = family.tree().paths().into_iter().map(|(path, inode)| (inode, path)).collect();
    counts
        .into_iter()
        .map(|(tool, files)| {
            let files = files
                .into_iter()
                .filter(|(inode, _)| family.tree().kind(*inode) != Some(silt_crdt::InodeKind::Dir))
                .map(|(inode, (inserted, deleted))| FileEdit {
                    path: paths.get(&inode).cloned().unwrap_or_else(|| "(deleted)".into()),
                    inserted,
                    deleted,
                })
                .collect();
            (tool, files)
        })
        .collect()
}

/// One file's change between two versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileChange {
    /// None for a file only git has.
    pub(crate) inode: Option<InodeId>,
    pub(crate) old_path: Option<String>,
    pub(crate) new_path: Option<String>,
    pub(crate) old_text: String,
    pub(crate) new_text: String,
    /// Content on either side is stored whole rather than as text; the
    /// texts are then empty.
    pub(crate) binary: bool,
    /// The blob each side's content is, when it's stored whole.
    pub(crate) old_blob: Option<silt_types::BlobHash>,
    pub(crate) new_blob: Option<silt_types::BlobHash>,
    /// Each side, when it's over the record limit and never read (ADR 0146).
    pub(crate) old_unrecorded: Option<Unread>,
    pub(crate) new_unrecorded: Option<Unread>,
    /// The version no one has, the newer side's first (ADR 0146).
    pub(crate) not_kept: Option<silt_proto::view::NotKeptFile>,
}

/// A changed file whose texts aren't read yet.
#[derive(Clone)]
pub(crate) struct ChangeToRead {
    change: FileChange,
    old: Option<FileView>,
    new: Option<FileView>,
}

impl ChangeToRead {
    /// Which file it is, and where the diff starts it, for patching what's
    /// counted by what a turn touched; `None` for a file Silt doesn't hold.
    pub(crate) fn listed(&self) -> Option<Listed> {
        Some(Listed { inode: self.change.inode?, old_path: self.change.old_path.clone() })
    }

    pub(crate) fn path(&self) -> &str {
        self.change.path()
    }

    /// The change, its texts not read yet.
    pub(crate) fn change(&self) -> &FileChange {
        &self.change
    }

    /// The change with its texts, each base read once.
    pub(crate) fn read(self, bases: &mut dyn BaseText) -> FileChange {
        let Self { mut change, old, new } = self;
        let (old_base, new_base) = (old.as_ref().and_then(FileView::base), new.as_ref().and_then(FileView::base));
        change.old_text = text_of(old, bases);
        change.new_text = match new_base {
            // Moved, not changed.
            Some(_) if new_base == old_base => change.old_text.clone(),
            _ => text_of(new, bases),
        };
        change
    }
}

impl ChangeToRead {
    /// What its sides' texts are read from, when each is a base or no file:
    /// the same two read the same, whatever the paths.
    fn bases(&self) -> Option<Sides> {
        let change = &self.change;
        if change.binary || change.unrecorded().is_some() || change.not_kept.is_some() {
            return None;
        }
        let side = |view: &Option<FileView>| match view {
            None => Some(None),
            Some(view) => view.base().map(Some),
        };
        Some((side(&self.old)?, side(&self.new)?))
    }
}

/// What a change between two bases counts, its paths aside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counts {
    added: u32,
    removed: u32,
    /// The length of its diff past the `---` and `+++` lines, if the texts
    /// differ.
    hunks: Option<u64>,
}

/// Counts by the bases changed, so a file counted once isn't read again:
/// a diff of 190,000 files reads as many blobs from git. Bounded: a few
/// such diffs, about 20 MB.
static COUNTED: std::sync::LazyLock<std::sync::Mutex<HashMap<Sides, Counts>>> = std::sync::LazyLock::new(Default::default);

/// A change's sides by what their texts are read from.
type Sides = (Option<Base>, Option<Base>);
const COUNTED_AT_MOST: usize = 256 * 1024;

/// The `---` and `+++` lines of a change's diff.
fn names_len(change: &FileChange) -> u64 {
    let name = |path: Option<&String>, side: &str| path.map_or(9, |path| side.len() + path.len()) as u64;
    // "--- " and "+++ " with their newlines; "/dev/null" is 9.
    10 + name(change.old_path.as_ref(), "a/") + name(change.new_path.as_ref(), "b/")
}

/// [`diff_stat`] of each change once its texts are read, or as counted
/// before for the same bases. What's known is looked up, and what's new
/// kept, under one lock each: threads counting a diff's shares between
/// them otherwise wait on each other for every file.
///
/// Those not in memory are looked up in `kept`, the store's, and what's
/// counted is kept there too, so a diff counted again after a restart, or
/// another diff holding the same changes, reads only what's new (ADR 0206).
pub(crate) fn counted_stats(
    changes: Vec<ChangeToRead>,
    bases: &mut dyn BaseText,
    kept: Option<&silt_store::DiffCounts>,
) -> Vec<DiffStat> {
    let keys: Vec<Option<Sides>> = changes.iter().map(ChangeToRead::bases).collect();
    let mut known: Vec<Option<Counts>> = {
        let counted = COUNTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        keys.iter().map(|key| key.and_then(|key| counted.get(&key).copied())).collect()
    };
    let mut fresh = Vec::new();
    if let Some(kept) = kept {
        let missing: Vec<(usize, Sides)> = keys
            .iter()
            .zip(&known)
            .enumerate()
            .filter_map(|(at, (key, known))| if known.is_none() { Some((at, (*key)?)) } else { None })
            .collect();
        let read = kept.read_many(&missing.iter().map(|(_, sides)| sides_key(sides)).collect::<Vec<_>>());
        for ((at, sides), read) in missing.into_iter().zip(read) {
            if let Some(read) = read {
                let counts = Counts { added: read.added, removed: read.removed, hunks: read.hunks };
                known[at] = Some(counts);
                fresh.push((sides, counts, false));
            }
        }
    }
    let stats = changes
        .into_iter()
        .zip(keys)
        .zip(known)
        .map(|((change, key), known)| match (key, known) {
            (Some(_), Some(counts)) => {
                // Its texts unread, so the same as either side's: only its header.
                let mut stat = diff_stat(&change.change);
                stat.added = counts.added;
                stat.removed = counts.removed;
                stat.size += counts.hunks.map_or(0, |hunks| names_len(&change.change) + hunks);
                stat
            }
            (Some(key), None) => {
                let (stat, counts) = count_one(change.read(bases));
                fresh.push((key, counts, true));
                stat
            }
            (None, _) => diff_stat(&change.read(bases)),
        })
        .collect();
    if let Some(kept) = kept {
        let counted: Vec<([u8; 32], silt_store::KeptCount)> = fresh
            .iter()
            .filter(|(.., counted)| *counted)
            .map(|(sides, counts, _)| {
                (sides_key(sides), silt_store::KeptCount { added: counts.added, removed: counts.removed, hunks: counts.hunks })
            })
            .collect();
        keep_behind(kept, counted);
    }
    if !fresh.is_empty() {
        let mut counted = COUNTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if counted.len() + fresh.len() > COUNTED_AT_MOST {
            counted.clear();
        }
        counted.extend(fresh.into_iter().map(|(sides, counts, _)| (sides, counts)));
    }
    stats
}

/// What the writer of diffs' counts is asked.
enum Keep {
    Counts(silt_store::DiffCounts, Vec<([u8; 32], silt_store::KeptCount)>),
    #[cfg(test)]
    Written(std::sync::mpsc::Sender<()>),
}

/// Writes diffs' counts to the store on a thread of its own, in the order
/// they were counted. A count is made on a side's own thread too, and that
/// thread waiting on SQLite's write lock waited out the busy timeout
/// whenever a write of the side's own loop held it, and every writer with
/// it: a hook held 10 s (#839).
static KEEPER: std::sync::LazyLock<std::sync::mpsc::Sender<Keep>> = std::sync::LazyLock::new(|| {
    let (sender, asked) = std::sync::mpsc::channel::<Keep>();
    std::thread::Builder::new()
        .name("silt-diff-counts".into())
        .spawn(move || {
            for keep in asked {
                match keep {
                    Keep::Counts(kept, counted) => {
                        if let Err(error) = kept.keep(&counted) {
                            tracing::warn!(%error, "could not keep a diff's counts");
                        }
                    }
                    #[cfg(test)]
                    Keep::Written(written) => {
                        let _ = written.send(());
                    }
                }
            }
        })
        .expect("a thread to keep diffs' counts");
    sender
});

fn keep_behind(kept: &silt_store::DiffCounts, counted: Vec<([u8; 32], silt_store::KeptCount)>) {
    if !counted.is_empty() {
        let _ = KEEPER.send(Keep::Counts(kept.clone(), counted));
    }
}

/// Waits for every count kept so far to be written.
#[cfg(test)]
pub(crate) fn counts_written() {
    let (written, wait) = std::sync::mpsc::channel();
    let _ = KEEPER.send(Keep::Written(written));
    let _ = wait.recv();
}

/// The key a pair of texts' counts are kept under in the store.
fn sides_key((old, new): &Sides) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    for side in [old, new] {
        match side {
            None => hasher.update(&[0]),
            Some(Base::Git(oid)) => hasher.update(&[1]).update(&oid.0),
            Some(Base::Blob(hash)) => hasher.update(&[2]).update(&hash.0),
        };
    }
    *hasher.finalize().as_bytes()
}

/// A change's stat, and what it counts paths aside.
fn count_one(mut change: FileChange) -> (DiffStat, Counts) {
    let stat = diff_stat(&change);
    let differ = change.old_text != change.new_text;
    // Its header alone, without copying its texts.
    let texts = (std::mem::take(&mut change.old_text), std::mem::take(&mut change.new_text));
    let header = diff_stat(&change).size;
    drop(texts);
    let hunks = differ.then(|| stat.size.saturating_sub(header).saturating_sub(names_len(&change)));
    let counts = Counts { added: stat.added, removed: stat.removed, hunks };
    (stat, counts)
}

fn text_of(view: Option<FileView>, bases: &mut dyn BaseText) -> String {
    match view {
        Some(FileView::Text(text)) => text,
        Some(view @ (FileView::GitText(_) | FileView::TextBlob(_))) => {
            view.base().and_then(|base| bases.text(base)).unwrap_or_default()
        }
        Some(FileView::Blob(_) | FileView::Unrecorded { .. }) | None => String::new(),
    }
}

/// A side of a change that's over the record limit: its size, and the delta
/// that set it, which tells two such contents apart (ADR 0146).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unread {
    pub(crate) size: u64,
    pub(crate) source: Option<DeltaId>,
}

impl FileChange {
    /// Its sizes on the sides where it's unrecorded.
    pub(crate) fn unrecorded(&self) -> Option<silt_proto::view::UnrecordedSizes> {
        (self.old_unrecorded.is_some() || self.new_unrecorded.is_some()).then(|| silt_proto::view::UnrecordedSizes {
            old: self.old_unrecorded.map(|side| side.size),
            new: self.new_unrecorded.map(|side| side.size),
        })
    }
}

fn unread(view: Option<&FileView>, source: impl FnOnce() -> Option<DeltaId>) -> Option<Unread> {
    match view {
        Some(FileView::Unrecorded { size }) => Some(Unread { size: *size, source: source() }),
        _ => None,
    }
}

/// What's noted of the first of `hashes` this machine didn't keep.
fn not_kept_file<const N: usize>(
    blobs: &silt_store::BlobStore,
    hashes: [Option<BlobHash>; N],
) -> Option<silt_proto::view::NotKeptFile> {
    let note = hashes.into_iter().flatten().find_map(|hash| blobs.not_kept(hash))?;
    Some(silt_proto::view::NotKeptFile { size: note.size, from: note.from, here: note.here })
}

fn blob_of(view: Option<&FileView>) -> Option<silt_types::BlobHash> {
    match view {
        Some(FileView::Blob(hash)) => Some(*hash),
        _ => None,
    }
}

impl FileChange {
    pub(crate) fn path(&self) -> &str {
        self.new_path.as_deref().or(self.old_path.as_deref()).unwrap_or_default()
    }
}

/// Which of a diff's files to read: a page of them, the one at a path, or
/// all of them.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Only<'a> {
    pub(crate) files: Option<FilePage>,
    pub(crate) path: Option<&'a str>,
}

impl Only<'_> {
    fn has(&self, path: &str) -> bool {
        self.path.is_none_or(|only| only == path)
    }
}

/// A file's counts and size, as its part of the diff has them.
pub(crate) fn diff_stat(change: &FileChange) -> DiffStat {
    one_sided_stat(change).unwrap_or_else(|| rendered_stat(change))
}

/// [`diff_stat`] counted from the change's rendered diff.
fn rendered_stat(change: &FileChange) -> DiffStat {
    let rendered = render_diff(std::slice::from_ref(change));
    let (mut added, mut removed) = (0, 0);
    // Past the headers, a line's first character says what it is.
    let mut in_hunk = false;
    for line in rendered.lines() {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if in_hunk && line.starts_with('+') {
            added += 1;
        } else if in_hunk && line.starts_with('-') {
            removed += 1;
        }
    }
    DiffStat {
        path: change.path().to_owned(),
        old_path: change.new_path.as_ref().and(change.old_path.clone()).filter(|old| Some(old) != change.new_path.as_ref()),
        added,
        removed,
        binary: change.binary,
        size: rendered.len() as u64,
        unrecorded: change.unrecorded(),
        not_kept: change.not_kept.clone(),
        seen: None,
    }
}

/// What [`similar`] writes after a last line without one's end.
const NO_NEWLINE: &str = "\n\\ No newline at end of file\n";

/// [`diff_stat`] of a file added or removed whole, counted as its diff
/// would render without rendering it: every line of one side, signed. A
/// diff of 190,000 files written rendered 1.3 GB to count them.
fn one_sided_stat(change: &FileChange) -> Option<DiffStat> {
    if change.binary || change.unrecorded().is_some() || change.not_kept.is_some() {
        return None;
    }
    let (text, added) = match (change.old_text.is_empty(), change.new_text.is_empty()) {
        (true, false) => (&change.new_text, true),
        (false, true) => (&change.old_text, false),
        _ => return None,
    };
    let mut header = String::new();
    let (old_name, new_name) = render_header(change, &mut header);
    let (mut lines, mut counted, mut at_start, mut body) = (0_usize, 0_u32, true, 0_usize);
    // Lines end at `\n`, `\r` or `\r\n`, as `similar` splits them; a stat
    // counts those of the rendered diff that start with a sign, so a line
    // after one ending at a lone `\r` doesn't count.
    let bytes = text.as_bytes();
    let mut start = 0;
    while start < bytes.len() {
        let end = match memchr::memchr2(b'\n', b'\r', &bytes[start..]) {
            Some(at) if bytes[start + at] == b'\r' && bytes.get(start + at + 1) == Some(&b'\n') => start + at + 2,
            Some(at) => start + at + 1,
            None => bytes.len(),
        };
        lines += 1;
        counted += u32::from(at_start);
        at_start = bytes[end - 1] == b'\n';
        body += 1 + end - start;
        if !matches!(bytes[end - 1], b'\n' | b'\r') {
            body += NO_NEWLINE.len();
        }
        start = end;
    }
    let range = if lines == 1 { "1".to_owned() } else { format!("1,{lines}") };
    let hunk = if added { format!("@@ -0,0 +{range} @@\n") } else { format!("@@ -{range} +0,0 @@\n") };
    let files = format!("--- {old_name}\n+++ {new_name}\n");
    Some(DiffStat {
        path: change.path().to_owned(),
        old_path: change.new_path.as_ref().and(change.old_path.clone()).filter(|old| Some(old) != change.new_path.as_ref()),
        added: if added { counted } else { 0 },
        removed: if added { 0 } else { counted },
        binary: false,
        size: (header.len() + files.len() + hunk.len() + body) as u64,
        unrecorded: None,
        not_kept: None,
        seen: None,
    })
}

/// The page of `items` that `files` asks for, or all of them.
fn page_of<T>(items: Vec<T>, files: Option<FilePage>) -> Vec<T> {
    match files {
        Some(FilePage { offset, limit }) => items.into_iter().skip(offset).take(limit).collect(),
        None => items,
    }
}

/// Changes as a git-style unified diff, with renames.
pub(crate) fn render_diff(changes: &[FileChange]) -> String {
    let mut out = String::new();
    for change in changes {
        let (old_name, new_name) = render_header(change, &mut out);
        let named = if change.new_path.is_some() { &new_name } else { &old_name };
        if let Some(sizes) = change.unrecorded() {
            out.push_str(&format!("Unrecorded file {named}: {}\n", sizes.shown()));
        } else if let Some(lost) = &change.not_kept {
            out.push_str(&format!("Not kept file {named}: {}\n", lost.shown()));
        } else if change.binary {
            out.push_str(&format!("Binary files {old_name} and {new_name} differ\n"));
        } else if change.old_text != change.new_text {
            let diff = TextDiff::from_lines(&change.old_text, &change.new_text);
            out.push_str(&diff.unified_diff().header(&old_name, &new_name).to_string());
        }
    }
    out
}

/// Writes a change's `diff --git` line, and its rename's, and returns the
/// names its two sides are shown by.
fn render_header(change: &FileChange, out: &mut String) -> (String, String) {
    let shown = change.path();
    let (old, new) = (change.old_path.as_deref().unwrap_or(shown), change.new_path.as_deref().unwrap_or(shown));
    out.push_str(&format!("diff --git a/{old} b/{new}\n"));
    if let (Some(old), Some(new)) = (&change.old_path, &change.new_path)
        && old != new
    {
        out.push_str(&format!("rename from {old}\nrename to {new}\n"));
    }
    let old_name = change.old_path.as_ref().map_or_else(|| "/dev/null".to_owned(), |path| format!("a/{path}"));
    let new_name = change.new_path.as_ref().map_or_else(|| "/dev/null".to_owned(), |path| format!("b/{path}"));
    (old_name, new_name)
}

/// A diff base that is a commit in the clone rather than a version of the
/// thread: its main branch, or `branch:<rev>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitBase<'a> {
    Main,
    Rev(&'a str),
}

/// Which turns a diff covers: one, or `turn` to `to_turn`; none for the
/// diff from a base.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TurnRange {
    pub(crate) turn: Option<usize>,
    pub(crate) to_turn: Option<usize>,
}

/// The versions a diff runs between, or a branch as git has it against the
/// thread's head.
pub(crate) enum DiffRange<'a> {
    Versions { from: VersionVector, to: VersionVector },
    Git { head: VersionVector, rev: GitBase<'a> },
}

impl DiffRange<'_> {
    /// Whether it runs between versions of the thread, rather than against
    /// a branch, which is git's already.
    pub(crate) fn is_versions(&self) -> bool {
        matches!(self, Self::Versions { .. })
    }

    /// The version whose files the diff's new side shows.
    pub(crate) fn to(&self) -> &VersionVector {
        match self {
            Self::Versions { to, .. } => to,
            Self::Git { head, .. } => head,
        }
    }
}

/// The versions a diff of `thread` runs between: a range of its turns,
/// from the first's prompt to where the last ended, else from `base` to its
/// head.
pub(crate) fn diff_range<'a>(
    family: &Family,
    thread: ThreadId,
    turns: TurnRange,
    base: Option<&'a str>,
) -> Result<DiffRange<'a>, CoreError> {
    let graph = family.graph();
    let head = family.thread_head(thread);
    let Some(first) = turns.turn else {
        if turns.to_turn.is_some() {
            return Err(CoreError::Invalid("a range of turns needs its first turn".into()));
        }
        return Ok(match base.and_then(git_base) {
            Some(rev) => DiffRange::Git { head: graph.version_vector(&head), rev },
            None => DiffRange::Versions { from: diff_base(family, thread, base)?, to: graph.version_vector(&head) },
        });
    };
    let last = turns.to_turn.unwrap_or(first);
    if last < first {
        return Err(CoreError::Invalid(format!("turn {last} comes before turn {first}")));
    }
    let marks = prompt_marks(family, thread);
    let at = |turn: usize| {
        turn.checked_sub(1)
            .and_then(|index| marks.get(index))
            .ok_or_else(|| CoreError::Invalid(format!("thread has {} turns", marks.len())))
    };
    let (start, last_start) = (at(first)?, at(last)?);
    let next = marks.get(last).cloned().unwrap_or_else(|| head.clone());
    let end = turn_end(family, thread, last_start, &next).unwrap_or(next);
    // Never short of where it starts, which may hold more than the mark.
    let end = graph.minimize(end.ids().iter().chain(start.ids()).copied());
    Ok(DiffRange::Versions { from: graph.version_vector(start), to: graph.version_vector(&end) })
}

pub(crate) fn git_base(base: &str) -> Option<GitBase<'_>> {
    match base {
        "main" => Some(GitBase::Main),
        other => other.strip_prefix("branch:").map(GitBase::Rev),
    }
}

/// The version a diff of `thread` starts from (ADR 0011's diff bases).
pub(crate) fn diff_base(family: &Family, thread: ThreadId, base: Option<&str>) -> Result<VersionVector, CoreError> {
    let graph = family.graph();
    let head = family.thread_head(thread);
    let in_thread = graph.version_vector(&head);
    // The version at each commit; the files are imported after genesis.
    let commits = || {
        family.commit_marks().iter().filter(|mark| in_thread.contains(mark.delta)).map(|mark| {
            let version = if mark.genesis { imported_version(family, mark.thread) } else { Frontier::single(mark.last) };
            (version, mark.commit)
        })
    };
    let version = match base {
        None | Some("start") => start_version(family, thread),
        Some("merge-base") => match family.thread(thread).and_then(|state| state.forked_from()) {
            Some(source) => return Ok(in_thread.intersection(&graph.version_vector(&family.thread_head(source)))),
            None => start_version(family, thread),
        },
        Some("last-commit") => commits()
            .next_back()
            .map(|(version, _)| version)
            .ok_or_else(|| CoreError::Invalid("the thread has no commits".into()))?,
        Some("last-turn") => {
            prompt_marks(family, thread).pop().ok_or_else(|| CoreError::Invalid("the thread has no turns".into()))?
        }
        Some(other) => {
            let sha = other.strip_prefix("commit:").ok_or_else(|| {
                CoreError::Invalid(format!(
                    "unknown diff base {other:?}; use merge-base, last-commit, last-turn, commit:<sha>, main or branch:<name>"
                ))
            })?;
            commits()
                .rfind(|(_, commit)| commit.to_string().starts_with(sha))
                .map(|(version, _)| version)
                .ok_or_else(|| CoreError::Invalid(format!("the thread never was at a commit {sha}")))?
        }
    };
    Ok(graph.version_vector(&version))
}

/// Where the thread's own work starts: its fork point, or the import of
/// its files.
fn start_version(family: &Family, thread: ThreadId) -> Frontier {
    family.thread(thread).and_then(|state| state.fork_point().cloned()).unwrap_or_else(|| imported_version(family, thread))
}

/// The version right after the thread's files were imported.
fn imported_version(family: &Family, thread: ThreadId) -> Frontier {
    family.thread_marks(thread).and_then(ThreadMarks::imported).map_or_else(Frontier::root, Frontier::single)
}

/// Where the turn from `start` ended, before `next`: at its agent's stop,
/// with the agent's edits recorded just after it, as transcripts trail them.
/// What the person did in the clone between turns isn't the turn's (ADR
/// 0047). None when the agent didn't stop before `next`.
/// Read from the thread's marks, which keep its stops and its agents'
/// deltas in the log's order: reading the log decoded a long family's
/// every delta (#852).
fn turn_end(family: &Family, thread: ThreadId, start: &Frontier, next: &Frontier) -> Option<Frontier> {
    let graph = family.graph();
    let (from, to) = (graph.version_vector(start), graph.version_vector(next));
    let mut in_turn =
        family.thread_marks(thread)?.ends().iter().filter(|end| !from.contains(end.first) && to.contains(end.first));
    let stop = in_turn.by_ref().find(|end| end.stop)?;
    let late = in_turn.filter(|end| end.agent);
    Some(graph.minimize(std::iter::once(stop).chain(late).map(silt_log::EndMark::last)))
}

/// The version at the start of each prompt: its mark, and with it what the
/// thread's first scan imported where that was recorded after the mark. A
/// prompt doesn't wait out a first scan that takes long (ADR 0169), and the
/// files a thread started from are no turn's change.
pub(crate) fn prompt_marks(family: &Family, thread: ThreadId) -> Vec<Frontier> {
    let graph = family.graph();
    let Some(marks) = family.thread_marks(thread) else {
        return Vec::new();
    };
    let scanned = marks.first_scan_end();
    marks.prompts().iter().map(|prompt| graph.minimize(std::iter::once(*prompt).chain(scanned))).collect()
}

/// An image's, a video's or a sound's media type by its file's extension.
fn media_type_by_name(path: &str) -> Option<&'static str> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "weba" => "audio/webm",
        "mka" => "audio/x-matroska",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads no base: whatever's asked of it is a failure.
    struct Unreadable;

    impl BaseText for Unreadable {
        fn text(&mut self, base: Base) -> Option<String> {
            panic!("{base} was read again")
        }
    }

    /// Where a turn ended as it was found before the marks kept it, from the log.
    fn turn_end_in_log(family: &Family, thread: ThreadId, start: &Frontier, next: &Frontier) -> Option<Frontier> {
        let graph = family.graph();
        let (from, to) = (graph.version_vector(start), graph.version_vector(next));
        let within =
            |delta: &&Delta| delta.thread == thread && !from.contains(delta.span.first()) && to.contains(delta.span.first());
        let in_turn: Vec<&Delta> = family.log().iter().filter(within).collect();
        let stop =
            in_turn.iter().position(|delta| matches!(&delta.op, Op::Conv(ConvOp::Turn { mark: TurnMark::Stopped, .. })))?;
        let late = in_turn[stop + 1..]
            .iter()
            .copied()
            .filter(|delta| matches!(delta.author, Author::Agent { .. } | Author::Agents { .. }));
        Some(graph.minimize(std::iter::once(in_turn[stop]).chain(late).map(|delta| delta.span.last())))
    }

    #[test]
    fn a_turns_end_read_from_the_marks_is_where_the_log_says_it_ended_with_a_delta_concurrent_with_the_next_prompt() {
        use silt_log::SessionRef;
        use silt_types::ActorId;
        let (mine, theirs, thread) = (ActorId(1), ActorId(2), ThreadId(1));
        let session = SessionRef { agent: "claude".into(), id: "s".into() };
        let agent = Author::Agent { agent: "claude".into(), session: "s".into(), tool_use_id: None };
        let mut family = Family::new();
        let mut add = |actor: ActorId, author: Author, parents: Frontier, op: Op| {
            let delta = family.delta(actor, thread, author, 0, parents, op);
            family.apply(delta.clone(), &mut Unreadable).expect("applies");
            Frontier::single(delta.span.last())
        };
        let mark = |mark: TurnMark| Op::Conv(ConvOp::Turn { session: session.clone(), mark });
        let said = |text: &str| Op::Conv(ConvOp::Title(text.into()));
        let prompt = add(mine, Author::User, Frontier::root(), mark(TurnMark::PromptSubmitted));
        let worked = add(mine, agent.clone(), prompt.clone(), said("working"));
        let stopped = add(mine, Author::User, worked, mark(TurnMark::Stopped));
        let late = add(mine, agent.clone(), stopped.clone(), said("late"));
        // Another device's agent, after the stop and concurrent with the next prompt.
        let concurrent = add(theirs, agent.clone(), stopped.clone(), said("elsewhere"));
        let again = add(mine, Author::User, late.clone(), mark(TurnMark::PromptSubmitted));
        let stopped_again = add(mine, Author::User, again.clone(), mark(TurnMark::Stopped));
        let mut both = stopped_again.clone();
        both.insert(concurrent.ids()[0]);
        let after_both = add(mine, agent.clone(), both, said("after"));
        let head = family.thread_head(thread);
        for (start, next) in [(&prompt, &again), (&again, &head), (&prompt, &head), (&stopped, &after_both)] {
            assert_eq!(turn_end(&family, thread, start, next), turn_end_in_log(&family, thread, start, next));
        }
        assert_eq!(turn_end(&family, thread, &prompt, &again), Some(late), "the concurrent delta is no part of it");
        assert!(!family.thread_marks(thread).expect("marked").ends().is_empty());
    }

    #[tokio::test]
    async fn counts_kept_in_the_store_are_read_rather_than_the_texts_after_a_restart() {
        let dir = tempfile::tempdir().expect("dir");
        let store = silt_store::Store::open(dir.path()).await.expect("opens");
        // Ids of its own: the counts held in memory are the process's, and
        // other tests count other texts at the same time.
        let base = |byte: u8| Base::Git(GitOid([byte; 20]));
        let mut texts: HashMap<Base, String> = HashMap::new();
        texts.insert(base(11), "one\ntwo\nthree\n".into());
        texts.insert(base(12), "one\n2\nthree\nfour".into());
        let change = |old: u8, new: u8| ChangeToRead {
            change: FileChange {
                inode: None,
                old_path: Some("src/a.rs".to_owned()),
                new_path: Some("src/a.rs".to_owned()),
                old_text: String::new(),
                new_text: String::new(),
                binary: false,
                old_blob: None,
                new_blob: None,
                old_unrecorded: None,
                new_unrecorded: None,
                not_kept: None,
            },
            old: Some(FileView::GitText(GitOid([old; 20]))),
            new: Some(FileView::GitText(GitOid([new; 20]))),
        };
        let counted = counted_stats(vec![change(11, 12)], &mut texts, Some(store.diff_counts()));
        counts_written();
        // A restart: none of its counts held in memory.
        let ours = [Some(base(11)), Some(base(12))];
        COUNTED.lock().expect("not poisoned").retain(|(old, new), _| !ours.contains(old) && !ours.contains(new));
        let again = counted_stats(vec![change(11, 12)], &mut Unreadable, Some(store.diff_counts()));
        assert_eq!(again, counted);
        assert_eq!((again[0].added, again[0].removed), (2, 1));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_count_never_waits_on_a_write_the_counting_thread_holds_open() {
        let dir = tempfile::tempdir().expect("dir");
        let store = silt_store::Store::open(dir.path()).await.expect("opens");
        let mut texts: HashMap<Base, String> = HashMap::new();
        texts.insert(Base::Git(GitOid([21; 20])), "one\n".into());
        texts.insert(Base::Git(GitOid([22; 20])), "one\ntwo\n".into());
        let change = ChangeToRead {
            change: FileChange {
                inode: None,
                old_path: Some("a.rs".to_owned()),
                new_path: Some("a.rs".to_owned()),
                old_text: String::new(),
                new_text: String::new(),
                binary: false,
                old_blob: None,
                new_blob: None,
                old_unrecorded: None,
                new_unrecorded: None,
                not_kept: None,
            },
            old: Some(FileView::GitText(GitOid([21; 20]))),
            new: Some(FileView::GitText(GitOid([22; 20]))),
        };
        let sides = change.bases().expect("both are bases");
        // Held until this thread lets go of it, as a write of a side's own
        // loop is.
        let held = rusqlite::Connection::open(dir.path().join("silt.sqlite")).expect("opens");
        held.execute_batch("BEGIN IMMEDIATE").expect("takes the write lock");
        let started = std::time::Instant::now();
        let counted = counted_stats(vec![change], &mut texts, Some(store.diff_counts()));
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "waited {:?} for the write lock", started.elapsed());
        assert_eq!((counted[0].added, counted[0].removed), (1, 0));
        held.execute_batch("COMMIT").expect("lets go");
        counts_written();
        let kept = store.diff_counts().read_many(&[sides_key(&sides)]);
        assert_eq!(kept, [Some(silt_store::KeptCount { added: 1, removed: 0, hunks: kept[0].and_then(|kept| kept.hunks) })]);
        assert!(kept[0].is_some_and(|kept| kept.hunks.is_some()), "written once the lock was let go of");
    }

    #[test]
    fn a_file_counted_once_is_counted_the_same_from_its_bases_without_reading_them() {
        let base = |byte: u8| Base::Git(GitOid([byte; 20]));
        let mut texts: HashMap<Base, String> = HashMap::new();
        texts.insert(base(31), "one\ntwo\nthree\n".into());
        texts.insert(base(32), "one\n2\nthree\nfour".into());
        texts.insert(base(33), "x".into());
        let change = |old: Option<u8>, new: Option<u8>, paths: (&str, &str)| ChangeToRead {
            change: FileChange {
                inode: None,
                old_path: old.map(|_| paths.0.to_owned()),
                new_path: new.map(|_| paths.1.to_owned()),
                old_text: String::new(),
                new_text: String::new(),
                binary: false,
                old_blob: None,
                new_blob: None,
                old_unrecorded: None,
                new_unrecorded: None,
                not_kept: None,
            },
            old: old.map(|byte| FileView::GitText(GitOid([byte; 20]))),
            new: new.map(|byte| FileView::GitText(GitOid([byte; 20]))),
        };
        // Added, removed, changed, and moved unchanged.
        for (old, new) in [(None, Some(33)), (Some(31), None), (Some(31), Some(32)), (Some(32), Some(32))] {
            let first = counted_stats(vec![change(old, new, ("src/a.rs", "src/a.rs"))], &mut texts, None).remove(0);
            assert_eq!(first, diff_stat(&change(old, new, ("src/a.rs", "src/a.rs")).read(&mut texts)));
            // The same bases under other paths: their header differs, nothing else.
            let paths = ("lib/old/name.rs", "lib/new.rs");
            let again = counted_stats(vec![change(old, new, paths)], &mut Unreadable, None).remove(0);
            assert_eq!(again, diff_stat(&change(old, new, paths).read(&mut texts)), "{old:?} to {new:?}");
        }
    }

    #[test]
    fn a_file_added_or_removed_whole_counts_as_its_rendered_diff_does() {
        let pieces = ["a", "bc", "\n", "\r", "\r\n", "é", " ", "+", "@@ x"];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case in 0..5000 {
            let len = next() % 14;
            let text: String = (0..len).map(|_| pieces[(next() % pieces.len() as u64) as usize]).collect();
            if text.is_empty() {
                continue;
            }
            let (old_path, new_path) = match case % 3 {
                0 => (None, Some("src/new.rs".to_owned())),
                1 => (Some("src/old.rs".to_owned()), None),
                _ => (Some("src/old.rs".to_owned()), Some("lib/moved.rs".to_owned())),
            };
            let removed = case % 3 == 1 || (case % 3 == 2 && case % 2 == 0);
            let change = FileChange {
                inode: None,
                old_path,
                new_path,
                old_text: if removed { text.clone() } else { String::new() },
                new_text: if removed { String::new() } else { text.clone() },
                binary: false,
                old_blob: None,
                new_blob: None,
                old_unrecorded: None,
                new_unrecorded: None,
                not_kept: None,
            };
            assert_eq!(one_sided_stat(&change), Some(rendered_stat(&change)), "{text:?}, removed: {removed}");
        }
    }

    #[test]
    fn a_changed_binary_file_is_listed_as_such() {
        let change = FileChange {
            inode: None,
            old_path: Some("logo.png".into()),
            new_path: Some("logo.png".into()),
            old_text: String::new(),
            new_text: String::new(),
            binary: true,
            old_blob: Some(silt_types::BlobHash([1; 32])),
            new_blob: Some(silt_types::BlobHash([2; 32])),
            old_unrecorded: None,
            new_unrecorded: None,
            not_kept: None,
        };
        assert_eq!(render_diff(&[change]), "diff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n");
    }

    #[test]
    fn a_version_no_one_kept_is_marked_with_its_size_and_machine() {
        let lost = silt_proto::view::NotKeptFile { size: Some(40 << 20), from: Some("desktop".into()), here: false };
        let change = FileChange {
            inode: None,
            old_path: None,
            new_path: Some("harbour.uasset".into()),
            old_text: String::new(),
            new_text: String::new(),
            binary: true,
            old_blob: None,
            new_blob: Some(silt_types::BlobHash([2; 32])),
            old_unrecorded: None,
            new_unrecorded: None,
            not_kept: Some(lost.clone()),
        };
        assert!(
            render_diff(std::slice::from_ref(&change))
                .ends_with("Not kept file b/harbour.uasset: 40.0 MB (changed on desktop before it was uploaded)\n"),
            "{}",
            render_diff(std::slice::from_ref(&change))
        );
        assert_eq!(diff_stat(&change).not_kept, Some(lost));
        let here = silt_proto::view::NotKeptFile { size: None, from: None, here: true };
        assert_eq!(here.shown(), "(changed on this machine before it was uploaded)");
    }

    /// With two sides (ADR 0169), a prompt is marked without waiting out a
    /// first scan that takes long, so what the thread started from can be
    /// recorded after its first prompt.
    #[test]
    fn what_the_first_scan_imported_after_the_first_prompt_is_no_change_of_its_turn() {
        let (thread, actor) = (ThreadId(7), silt_types::ActorId(1));
        let session = silt_log::SessionRef { agent: "claude-code".into(), id: "s1".into() };
        let agent = Author::Agent { agent: session.agent.clone(), session: session.id.clone(), tool_use_id: Some("t1".into()) };
        let mark = |mark| Op::Conv(ConvOp::Turn { session: session.clone(), mark });
        let file = |name: &str, hash| Op::Create {
            kind: InodeKind::File,
            parent: silt_crdt::Parent::Root,
            name: name.into(),
            content: silt_log::Content::Blob(silt_types::BlobHash([hash; 32])),
            executable: false,
        };
        let mut family = Family::new();
        let add = |family: &mut Family, author: Author, op: Op| {
            let delta = family.delta(actor, thread, author, 0, family.thread_head(thread), op);
            let id = delta.span.last();
            family.apply(delta, &mut HashMap::new()).expect("applies");
            id
        };
        add(&mut family, Author::User, mark(TurnMark::PromptSubmitted));
        let draft = add(&mut family, Author::Import, file("DRAFT.md", 1));
        let made = add(&mut family, agent.clone(), file("made.txt", 2));
        add(&mut family, Author::User, mark(TurnMark::Stopped));
        add(&mut family, Author::User, mark(TurnMark::PromptSubmitted));
        // Read only now, as it was when the thread started (#385).
        let late = add(&mut family, Author::Import, file("large.bin", 3));
        let noted = add(&mut family, agent, file("NOTES.md", 4));

        let range = |turn| match diff_range(&family, thread, TurnRange { turn: Some(turn), to_turn: None }, None) {
            Ok(DiffRange::Versions { from, to }) => (from, to),
            _ => panic!("a turn's diff runs between versions"),
        };
        let (from, to) = range(1);
        assert!(from.contains(draft), "the first turn starts from the files the thread started with");
        assert!(!from.contains(made) && to.contains(made), "and holds what its tool made");
        assert!(!to.contains(late), "a file read later isn't part of that scan");
        let (from, to) = range(2);
        assert!(from.contains(made) && !from.contains(noted) && to.contains(noted));
    }

    #[tokio::test]
    async fn a_text_base_reads_as_text_and_an_unrecorded_file_as_a_whole_change() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = silt_store::Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = tokio::sync::mpsc::unbounded_channel();
        let mut core = Core::load(store, silt_types::ActorId(1), data.path(), events).await.expect("loads");
        let base = core.store.blobs().put(b"one\ntwo\n").await.expect("stores");
        let (thread, family_id) = (ThreadId(7), FamilyId(9));
        let mut family = Family::new();
        for (name, content) in
            [("notes.txt", silt_log::Content::TextBlob(base)), ("game.pak", silt_log::Content::Unrecorded { size: 1 << 40 })]
        {
            let op = Op::Create {
                kind: InodeKind::File,
                parent: silt_crdt::Parent::Root,
                name: name.into(),
                content,
                executable: false,
            };
            let delta = family.delta(silt_types::ActorId(1), thread, Author::User, 0, family.thread_head(thread), op);
            family.apply(delta, &mut RepoBases::maybe(None, core.store.blobs())).expect("applies");
        }
        let head = family.thread_head(thread);
        let after = family.graph().version_vector(&head);
        core.families.insert(family_id, family);
        let record = ThreadRecord {
            id: thread,
            family: family_id,
            repo_root: std::path::PathBuf::new(),
            repo: "example.com/repo".into(),
            created_ms: 0,
            owner: String::new(),
        };
        core.threads.insert(thread, record);

        let changes = core.changes(family_id, &VersionVector::default(), &after);
        let shown: Vec<(&str, &str, bool)> =
            changes.iter().map(|change| (change.path(), change.new_text.as_str(), change.binary)).collect();
        assert_eq!(shown, [("game.pak", "", true), ("notes.txt", "one\ntwo\n", false)]);
        let sizes = silt_proto::view::UnrecordedSizes { old: None, new: Some(1 << 40) };
        assert_eq!(changes[0].unrecorded(), Some(sizes));
        assert_eq!(diff_stat(&changes[0]).unrecorded, Some(sizes));
        assert!(
            render_diff(&changes[..1]).ends_with("Unrecorded file b/game.pak: 1024.00 GB\n"),
            "{}",
            render_diff(&changes[..1])
        );

        let link = |path: &str| silt_proto::view::FileQuery { path: path.into(), at: Some(head.to_string()) };
        assert_eq!(core.file_for_link(thread, &link("notes.txt")).expect("a file").text.as_deref(), Some("one\ntwo\n"));
        let unrecorded = core.file_for_link(thread, &link("game.pak")).expect("a file");
        assert_eq!((unrecorded.text, unrecorded.media), (None, None));
        // No checkout of the thread here, so it can't be recorded here.
        assert_eq!(unrecorded.unrecorded, Some(UnrecordedFile { size: 1 << 40, recordable: false }));
    }
}
