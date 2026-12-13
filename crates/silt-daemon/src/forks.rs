//! Pulls, merge requests and visibility (ADR 0010). Forking itself shares
//! its checkout and session restore with resume, in `resume.rs`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use silt_agents::{Entry, Transcripts};
use silt_crdt::{InodeId, VersionVector};
use silt_log::{Author, Content, ConvOp, Delta, Family, FileView, HistorySource, MergeRequest, MrOp, MrStatus, Op, ThreadState};
use silt_proto::{KeptMrView, Visibility};
use silt_store::CheckoutId;
use silt_types::{BlobHash, DeltaId, FamilyId, Frontier, ThreadId};
use similar::{DiffTag, TextDiff};
use tokio::sync::oneshot;
use tracing::warn;

use crate::core::{CanonicalCwd, Core, CoreError, RepoBases, now_ms, to_response, touched_inode};
use crate::protocol::{BinaryConflict, MrDetails, MrFile, MrGuide, MrSide, MrSummary, Pulled, Response};
use crate::transcripts::native_entries;
use crate::views::{ChangeToRead, FileChange, Only};

/// Files a generated merge request summary names: one naming all 20,000
/// of a build's files was 20,000 elements on the request's page, and went
/// into the target's history with the merge.
const NAMED_FILES: usize = 20;

/// Longest agent message quoted in a generated merge request summary.
const QUOTE_CHARS: usize = 600;

impl Core {
    /// The thread named by `selector`, or else the one checked out at `cwd`.
    pub(crate) fn thread_at(&self, selector: Option<&str>, cwd: &Path) -> Result<ThreadId, CoreError> {
        if let Some(selector) = selector {
            return self.find_thread(selector);
        }
        match self.threads_checked_out_at(&CanonicalCwd::new(cwd)?).as_slice() {
            [] => Err(CoreError::Invalid("no thread is checked out here; name one".into())),
            [thread] => Ok(*thread),
            several => {
                let named: Vec<String> = several.iter().map(|thread| thread.short().to_string()).collect();
                Err(CoreError::Invalid(format!("agents of threads {} work here; name one", named.join(", "))))
            }
        }
    }

    /// The thread of the innermost checkout holding `cwd`. In a clone
    /// several agents work in, the newest of their threads (ADR 0089).
    pub(crate) fn thread_checked_out_at(&self, cwd: &CanonicalCwd) -> Option<ThreadId> {
        self.threads_checked_out_at(cwd).last().copied()
    }

    /// The threads of the innermost checkouts holding `cwd`, oldest first:
    /// those whose agents work there, or else the one there.
    pub(crate) fn threads_checked_out_at(&self, cwd: &CanonicalCwd) -> Vec<ThreadId> {
        let Some(innermost) = self
            .checkouts
            .values()
            .filter(|checkout| cwd.starts_with(&checkout.record.path))
            .max_by_key(|checkout| checkout.record.path.as_os_str().len())
        else {
            return Vec::new();
        };
        let rows: Vec<&crate::core::Checkout> =
            self.checkouts.values().filter(|checkout| checkout.record.path == innermost.record.path).collect();
        let at_work: Vec<ThreadId> = rows
            .iter()
            .filter(|checkout| self.agent_at_work_anywhere(checkout.record.thread))
            .map(|checkout| checkout.record.thread)
            .collect();
        match at_work.as_slice() {
            [] => rows.last().map(|checkout| checkout.record.thread).into_iter().collect(),
            _ => at_work,
        }
    }

    fn loaded_family(&self, thread: ThreadId) -> Result<(FamilyId, &Family), CoreError> {
        let family_id = self.threads[&thread].family;
        let family = self.families.get(&family_id).ok_or_else(|| {
            CoreError::Invalid(format!("thread {} isn't on this machine yet; resume or fork it first", thread.short()))
        })?;
        Ok((family_id, family))
    }

    /// Fails unless the thread is this user's and this device holds its
    /// lease, or nobody does.
    pub(crate) fn ensure_writer(&self, thread: ThreadId) -> Result<(), CoreError> {
        let owner = &self.threads[&thread].owner;
        let user = self.own_user(thread);
        if !owner.is_empty() && !user.is_empty() && *owner != user {
            return Err(CoreError::Invalid(format!(
                "thread {} belongs to {owner}; fork it to continue the work",
                thread.short()
            )));
        }
        let (_, family) = self.loaded_family(thread)?;
        let lease = family.thread(thread).and_then(ThreadState::lease);
        let device = self.device_for(thread);
        match (lease, device) {
            (Some((holder, _)), Some(device)) if holder != device => Err(CoreError::Invalid(format!(
                "thread {} is being worked on from another device; run this there, or fork the thread",
                thread.short()
            ))),
            _ => Ok(()),
        }
    }

    /// Appends a delta by this daemon on `thread` with the given parents.
    pub(crate) async fn append_op(
        &mut self,
        family_id: FamilyId,
        thread: ThreadId,
        parents: Frontier,
        op: Op,
    ) -> Result<Delta, CoreError> {
        // The thread's own actor is the agent's side's to write as (ADR 0169).
        if self.side == Some(crate::log_hub::Side::Files) {
            return self
                .on_agent("forks: append op", move |agents| {
                    Box::pin(async move { agents.append_op(family_id, thread, parents, op).await })
                })
                .await?;
        }
        self.append_op_as(self.thread_actor(thread), family_id, thread, parents, op).await
    }

    /// [`Self::append_op`] for what the files' side learns of a thread, as
    /// its own actor ([`Self::files_actor`]).
    pub(crate) async fn append_files_op(
        &mut self,
        family_id: FamilyId,
        thread: ThreadId,
        parents: Frontier,
        op: Op,
    ) -> Result<Delta, CoreError> {
        self.append_op_as(self.files_actor(thread), family_id, thread, parents, op).await
    }

    async fn append_op_as(
        &mut self,
        actor: silt_types::ActorId,
        family_id: FamilyId,
        thread: ThreadId,
        parents: Frontier,
        op: Op,
    ) -> Result<Delta, CoreError> {
        let family = self.families.get_mut(&family_id).expect("caller loaded the family");
        let delta = family.delta(actor, thread, Author::User, crate::core::now_ms(), parents, op);
        family.apply(delta.clone(), &mut HashMap::new())?;
        self.persist(family_id, std::slice::from_ref(&delta)).await?;
        Ok(delta)
    }

    /// Writes what changed between two versions of the family into the
    /// checkouts whose threads now see it.
    async fn bring_checkouts_to(
        &mut self,
        family_id: FamilyId,
        before: &VersionVector,
        after: &VersionVector,
    ) -> Result<(), CoreError> {
        let changed: Vec<Delta> = self.families[&family_id]
            .log()
            .iter()
            .filter(|delta| after.contains(delta.span.first()) && !before.contains(delta.span.first()))
            .filter(|delta| touched_inode(delta).is_some())
            .cloned()
            .collect();
        self.update_checkouts(family_id, &changed).await
    }

    /// Merges the source's newer code and conversation into a fork.
    pub(crate) async fn pull(&mut self, selector: Option<&str>, cwd: &Path) -> Result<Pulled, CoreError> {
        let thread = self.thread_at(selector, cwd)?;
        self.ensure_writer(thread)?;
        let (family_id, family) = self.loaded_family(thread)?;
        let source = family
            .thread(thread)
            .and_then(ThreadState::forked_from)
            .ok_or_else(|| CoreError::Invalid(format!("thread {} is not a fork; there is nothing to pull", thread.short())))?;
        let head = family.thread_head(thread);
        let source_head = family.thread_head(source);
        let mut pulled = Pulled { thread: thread.to_string(), from: source.to_string(), messages: 0, files: Vec::new() };
        if source_head.ids().iter().all(|id| family.graph().is_ancestor(*id, &head)) {
            return Ok(pulled);
        }
        let before = family.graph().version_vector(&head);
        let known: HashSet<DeltaId> = family.history(thread).iter().map(|item| item.delta.span.first()).collect();
        let parents: Frontier = head.ids().iter().chain(source_head.ids()).copied().collect();
        self.append_op(family_id, thread, parents, Op::Merge { from: source, mr: None }).await?;

        let family = &self.families[&family_id];
        let after = family.graph().version_vector(&family.thread_head(thread));
        let mut transcripts = Transcripts::default();
        pulled.messages = family
            .history(thread)
            .iter()
            .filter(|item| item.source == HistorySource::Upstream && !known.contains(&item.delta.span.first()))
            .flat_map(|item| native_entries(&mut transcripts, item.delta))
            .filter(|entry| matches!(entry, Entry::User { .. } | Entry::Assistant { .. }))
            .count();
        pulled.files = self.changes(family_id, &before, &after).iter().map(|change| change.path().to_owned()).collect();
        self.bring_checkouts_to(family_id, &before, &after).await?;
        self.notify(
            thread,
            format!(
                "Silt pulled newer work from thread {source} (this thread is a fork of it): {} new messages{}. \
                 Run `silt show {source}` to read its conversation.",
                pulled.messages,
                files_note(&pulled.files)
            ),
        )
        .await;
        Ok(pulled)
    }

    /// Merges `from`'s code and conversation into `into`, as a pull the
    /// other way: an ask's own checkout taken into the thread that asked
    /// (ADR 0120). Returns the files it changed.
    pub(crate) async fn take_changes(&mut self, into: ThreadId, from: ThreadId) -> Result<Vec<String>, CoreError> {
        self.ensure_writer(into)?;
        let (family_id, family) = self.loaded_family(into)?;
        let head = family.thread_head(into);
        let from_head = family.thread_head(from);
        if from_head.ids().iter().all(|id| family.graph().is_ancestor(*id, &head)) {
            return Ok(Vec::new());
        }
        let before = family.graph().version_vector(&head);
        let parents: Frontier = head.ids().iter().chain(from_head.ids()).copied().collect();
        self.append_op(family_id, into, parents, Op::Merge { from, mr: None }).await?;
        let family = &self.families[&family_id];
        let after = family.graph().version_vector(&family.thread_head(into));
        let files: Vec<String> = self.changes(family_id, &before, &after).iter().map(|change| change.path().to_owned()).collect();
        self.bring_checkouts_to(family_id, &before, &after).await?;
        Ok(files)
    }

    /// Offers a fork's work back to its source, on a daemon's one side.
    pub(crate) async fn mr_create(
        &mut self,
        selector: Option<&str>,
        cwd: &Path,
        title: Option<String>,
        summary: Option<String>,
    ) -> Result<MrSummary, CoreError> {
        let to_open = self.mr_to_open(selector, cwd, title, summary).await?;
        self.mr_open(to_open).await
    }

    /// The files' side's part of opening a merge request: what's on disk
    /// recorded, and what it changes summed up.
    pub(crate) async fn mr_to_open(
        &mut self,
        selector: Option<&str>,
        cwd: &Path,
        title: Option<String>,
        summary: Option<String>,
    ) -> Result<MrToOpen, CoreError> {
        let thread = self.thread_at(selector, cwd)?;
        self.ensure_writer(thread)?;
        let since = std::time::Instant::now();
        self.take_in_disk(thread).await?;
        self.pulse.note_since("take_in_ms", since);
        let since = std::time::Instant::now();
        let (family_id, family) = self.loaded_family(thread)?;
        let target = family.thread(thread).and_then(ThreadState::forked_from).ok_or_else(|| {
            CoreError::Invalid(format!("thread {} is not a fork; merge requests go from a fork to its source", thread.short()))
        })?;
        let title = title
            .or_else(|| family.thread(thread).and_then(ThreadState::title).map(str::to_owned))
            .unwrap_or_else(|| format!("Changes from fork {}", thread.short()));
        let head = family.thread_head(thread);
        let summary = match summary {
            Some(summary) => summary,
            None => {
                let graph = family.graph();
                let base = graph.version_vector(&head).intersection(&graph.version_vector(&family.thread_head(target)));
                let files: Vec<String> = self
                    .changes(family_id, &base, &graph.version_vector(&head))
                    .iter()
                    .map(|change| change.path().to_owned())
                    .collect();
                generated_summary(family, thread, &files)
            }
        };
        self.pulse.note_since("summary_ms", since);
        Ok(MrToOpen { family: family_id, thread, head, target, title, summary })
    }

    /// The agent's side's part of opening a merge request: its delta, which
    /// is the thread's actor's to write (ADR 0169).
    pub(crate) async fn mr_open(&mut self, to_open: MrToOpen) -> Result<MrSummary, CoreError> {
        let MrToOpen { family, thread, head, target, title, summary } = to_open;
        let delta = self.append_op(family, thread, head, Op::Mr(MrOp::Opened { target, title, summary })).await?;
        let mr = delta.span.first();
        self.keep_view_on_server(&mr.to_string());
        self.summary_of(family, mr)
    }

    /// Hands the server the request's view, read off the turn, for the
    /// hosted app to show without asking a device (ADR 0192).
    fn keep_view_on_server(&self, mr: &str) {
        let Ok(mut to_read) = self.mr_view_to_read(mr, silt_log::Hide::default()) else {
            return;
        };
        let Some(remote) = to_read.remote.take() else {
            return;
        };
        let mr = to_read.mr.clone();
        tokio::spawn(async move {
            if let Ok((_, Some(kept))) = tokio::task::spawn_blocking(move || to_read.read()).await {
                keep_on_server(&remote, &mr, &kept).await;
            }
        });
    }

    /// Records what's on disk in `thread`'s checkouts here now, so a request
    /// is opened or merged as the person sees the files, even before
    /// capture has taken in what they just saved: a binary saved before a
    /// text file can be taken in after it.
    async fn take_in_disk(&mut self, thread: ThreadId) -> Result<(), CoreError> {
        let checkouts: Vec<CheckoutId> =
            self.checkouts.iter().filter(|(_, checkout)| checkout.record.thread == thread).map(|(id, _)| *id).collect();
        for checkout in checkouts {
            if self.disk_recorded(checkout) {
                self.pulse.note("rescans_skipped", 1);
                continue;
            }
            self.rescan(checkout).await?;
        }
        Ok(())
    }

    /// Whether everything on the checkout's disk is recorded already: its
    /// watcher has told of every change, and nothing it told of or was
    /// asked waits here. A rescan of a large checkout took most of opening
    /// a merge request (#700). Whenever it isn't sure, it's rescanned.
    fn disk_recorded(&self, checkout_id: CheckoutId) -> bool {
        let Some(checkout) = self.checkouts.get(&checkout_id) else {
            return false;
        };
        checkout._watched.as_ref().is_some_and(crate::watch::Watched::quiet)
            && !self.files.pending(checkout_id)
            && !self.settling.contains(&checkout_id)
            && !self.large_changes.contains_key(&checkout_id)
            && !self.first_captures.contains_key(&checkout_id)
    }

    /// Merge requests involving `selector`'s thread, or all of them.
    pub(crate) fn mr_list(&self, selector: Option<&str>) -> Result<Vec<MrSummary>, CoreError> {
        let thread = selector.map(|selector| self.find_thread(selector)).transpose()?;
        let families: Vec<FamilyId> = self.families.keys().copied().collect();
        let mut requests: Vec<(MergeRequest, MrSummary)> = families
            .into_iter()
            .flat_map(|family| self.requests_in(family))
            .filter(|(request, _)| thread.is_none_or(|thread| request.fork == thread || request.target == thread))
            .collect();
        requests.sort_by_key(|(request, _)| request.opened_ms);
        Ok(requests.into_iter().map(|(_, summary)| summary).collect())
    }

    /// The family's merge requests with their summaries: from the family if
    /// held, else from its digest.
    pub(crate) fn requests_in(&self, family_id: FamilyId) -> Vec<(MergeRequest, MrSummary)> {
        if let Some(digest) = self.digested(family_id) {
            return digest.requests.clone();
        }
        if !self.families.contains_key(&family_id) {
            return Vec::new();
        }
        self.folded(family_id, |folded| {
            silt_log::merge_requests_in(&folded.requests)
                .into_iter()
                .map(|request| {
                    let moved = folded.threads.get(&request.fork).and_then(|fork| fork.moved_ms);
                    let summary = mr_summary(&request, moved);
                    (request, summary)
                })
                .collect()
        })
    }

    /// `request`, of the family, as listed.
    fn request_summary(&self, family_id: FamilyId, request: &MergeRequest) -> MrSummary {
        let moved = self.folded(family_id, |folded| folded.threads.get(&request.fork).and_then(|fork| fork.moved_ms));
        mr_summary(request, moved)
    }

    pub(crate) fn find_mr(&self, selector: &str) -> Result<(FamilyId, MergeRequest), CoreError> {
        let families: Vec<FamilyId> = self.families.keys().copied().collect();
        let matches: Vec<(FamilyId, MergeRequest)> = families
            .into_iter()
            .flat_map(|family| self.requests_in(family).into_iter().map(move |(request, _)| (family, request)))
            .filter(|(_, request)| short_mr(request.id) == selector || request.id.to_string() == selector)
            .collect();
        match <[_; 1]>::try_from(matches) {
            Ok([found]) => Ok(found),
            Err(matches) if matches.is_empty() => Err(CoreError::Invalid(format!("no merge request {selector}"))),
            Err(_) => Err(CoreError::Invalid(format!("{selector} matches several merge requests"))),
        }
    }

    /// How the target and the request each changed the files since their
    /// merge base: the base, what's offered, and both sides' changes.
    fn request_sides(
        &self,
        family_id: FamilyId,
        request: &MergeRequest,
    ) -> (VersionVector, VersionVector, Vec<FileChange>, Vec<FileChange>) {
        let (base, offered, target) = request_versions(&self.families[&family_id], request);
        let ours = self.changes(family_id, &base, &target);
        let theirs = self.changes(family_id, &base, &offered);
        (base, offered, ours, theirs)
    }

    /// Answers `MrShow`: what changed is found in the turn, and the texts
    /// read, the diff rendered and the view handed to the server on a
    /// blocking thread, as a long fork's take a while (#667).
    pub(crate) fn mr_show_asked(&self, selector: &str, hide: silt_log::Hide, reply: oneshot::Sender<Response>) {
        let mut to_read = match self.mr_view_to_read(selector, hide) {
            Ok(to_read) => to_read,
            Err(error) => {
                let _ = reply.send(Response::error(error));
                return;
            }
        };
        let (remote, mr) = (to_read.remote.take(), to_read.mr.clone());
        tokio::spawn(async move {
            let Ok((details, kept)) = tokio::task::spawn_blocking(move || to_read.read()).await else {
                let _ = reply.send(Response::error("the merge request's changes couldn't be read"));
                return;
            };
            let _ = reply.send(to_response(Ok::<_, CoreError>(details)));
            if let (Some(remote), Some(kept)) = (remote, kept) {
                keep_on_server(&remote, &mr, &kept).await;
            }
        });
    }

    /// What a merge request's view needs of its family, without the texts
    /// of git's and of blobs, which are read after.
    fn mr_view_to_read(&self, selector: &str, hide: silt_log::Hide) -> Result<MrViewToRead, CoreError> {
        let since = std::time::Instant::now();
        let (family_id, request) = self.find_mr(selector)?;
        self.pulse.note_since("find_ms", since);
        let family = &self.families[&family_id];
        let since = std::time::Instant::now();
        let (base, offered, target) = request_versions(family, &request);
        let ours = self.changes_to_read(family_id, &base, &target, Only::default(), None);
        let theirs = self.changes_to_read(family_id, &base, &offered, Only::default(), None);
        // Seen marks keep to the files as they are, git's edits and all.
        let shown = hide.any().then(|| {
            let hidden = family.hidden(hide);
            self.changes_to_read(family_id, &base, &offered, Only::default(), hidden.as_ref())
        });
        self.pulse.note_since("sides_ms", since);
        let merged = approval_of(family, &request).map(|approved| family.graph().version_vector(&Frontier::single(approved)));
        let ours_inodes: HashSet<InodeId> = ours.iter().filter_map(|change| change.change().inode).collect();
        let merged_views = merged
            .map(|merged| {
                theirs
                    .iter()
                    .filter_map(|change| change.change().inode)
                    .filter(|inode| ours_inodes.contains(inode))
                    .map(|inode| (inode, family.file_at(inode, &merged)))
                    .collect()
            })
            .unwrap_or_default();
        let since = std::time::Instant::now();
        let conversation = self.show_items(
            family,
            request.fork,
            family
                .history(request.fork)
                .into_iter()
                .filter(|item| item.source != HistorySource::Inherited && offered.contains(item.delta.span.first()))
                .collect(),
        );
        self.pulse.note_since("conversation_ms", since);
        let mr = request.id.to_string();
        // A view with nothing left out is the one the server keeps.
        let remote = self.remote_of(family_id).filter(|_| !hide.any()).cloned();
        let keep = remote.is_some().then(|| {
            let digest = family.thread_marks(request.target).map_or(0, silt_log::ThreadMarks::digest);
            (digest, request.status == MrStatus::Open)
        });
        Ok(MrViewToRead {
            summary: self.request_summary(family_id, &request),
            guide: request.guide.clone().map(|(text, by)| MrGuide { text, by }),
            conversation,
            seen: self.personal.seen_in(&mr),
            mr,
            ours,
            theirs,
            shown,
            merged_views,
            root: self.family_repo(family_id).ok().map(|repo| repo.root().to_path_buf()),
            blobs: self.store.blobs().clone(),
            keep,
            remote,
        })
    }

    /// The files the request changes, each with the hash of its text in it.
    pub(crate) fn request_files(&self, family_id: FamilyId, request: &MergeRequest) -> Vec<(String, String)> {
        let family = &self.families[&family_id];
        let graph = family.graph();
        let offered = graph.version_vector(&Frontier::single(request.id));
        let target = graph.version_vector(&family.thread_head(request.target));
        file_hashes(&self.changes(family_id, &offered.intersection(&target), &offered))
    }

    /// Merges a merge request into its target on the device that holds the
    /// target, and tells the target's agent, on a daemon's one side.
    pub(crate) async fn mr_approve(&mut self, selector: &str, keep: &BTreeMap<String, MrSide>) -> Result<MrSummary, CoreError> {
        let to_merge = self.mr_to_merge(selector, keep).await?;
        let merged = self.mr_merge(to_merge).await?;
        self.mr_merged(merged).await
    }

    /// The files' side's part of merging a request: what's on disk in its
    /// target recorded, and the side each binary conflict keeps.
    pub(crate) async fn mr_to_merge(&mut self, selector: &str, keep: &BTreeMap<String, MrSide>) -> Result<MrToMerge, CoreError> {
        let (family, request) = self.open_request(selector)?;
        let since = std::time::Instant::now();
        self.take_in_disk(request.target).await?;
        self.pulse.note_since("take_in_ms", since);
        let since = std::time::Instant::now();
        let picks = {
            let (_, _, ours, theirs) = self.request_sides(family, &request);
            picked_sides(&binary_conflicts(&ours, &theirs), keep)?
        };
        self.pulse.note_since("sides_ms", since);
        Ok(MrToMerge { family, request, picks })
    }

    /// The agent's side's part of merging a request: the target's deltas
    /// that merge it, which are the thread's actor's to write (ADR 0169).
    pub(crate) async fn mr_merge(&mut self, to_merge: MrToMerge) -> Result<MrMerged, CoreError> {
        let MrToMerge { family: family_id, request, picks } = to_merge;
        let family = &self.families[&family_id];
        let head = family.thread_head(request.target);
        let before = family.graph().version_vector(&head);
        let parents: Frontier = head.ids().iter().copied().chain([request.id]).collect();
        let merge = Op::Merge { from: request.fork, mr: Some(request.id) };
        self.append_op(family_id, request.target, parents, merge).await?;
        for (inode, wanted) in picks {
            let family = &self.families[&family_id];
            let head = family.thread_head(request.target);
            let vv = family.graph().version_vector(&head);
            let now = family.file_at(inode, &vv);
            let content = match wanted {
                Picked::Blob(hash) if now != Some(FileView::Blob(hash)) => Content::Blob(hash),
                // Content can only be set whole as a blob, so text kept
                // over a binary is stored as one.
                Picked::Text(text) if now != Some(FileView::Text(text.clone())) => {
                    Content::Blob(self.store.blobs().put(text.as_bytes()).await?)
                }
                // Never read, so the kept side is told by the delta that set it.
                Picked::Unrecorded { size, source } if family.content_source_where(inode, |id| vv.contains(id)) != source => {
                    Content::Unrecorded { size }
                }
                _ => continue,
            };
            // Written after both sides, so it wins over either.
            self.append_op(family_id, request.target, head, Op::SetContent { inode, content }).await?;
        }
        let head = self.families[&family_id].thread_head(request.target);
        self.append_op(family_id, request.target, head, Op::Mr(MrOp::Approved { mr: request.id })).await?;
        let merged =
            ConvOp::Merged { from: request.fork, mr: request.id, title: request.title.clone(), summary: request.summary.clone() };
        self.append_conv(family_id, request.target, Author::User, merged).await?;
        let family = &self.families[&family_id];
        let after = family.graph().version_vector(&family.thread_head(request.target));
        let summary = self.summary_of(family_id, request.id)?;
        self.keep_view_on_server(&request.id.to_string());
        Ok(MrMerged { family: family_id, request, before, after, summary })
    }

    /// The files' side's part of merging a request once merged: the
    /// target's checkouts brought to it, and its agent told.
    pub(crate) async fn mr_merged(&mut self, merged: MrMerged) -> Result<MrSummary, CoreError> {
        let MrMerged { family, request, before, after, summary } = merged;
        let since = std::time::Instant::now();
        let files: Vec<String> = self.changes(family, &before, &after).iter().map(|change| change.path().to_owned()).collect();
        self.pulse.note_since("changes_ms", since);
        let since = std::time::Instant::now();
        self.bring_checkouts_to(family, &before, &after).await?;
        self.pulse.note_since("checkouts_ms", since);
        self.notify(
            request.target,
            format!(
                "Silt merged the merge request \"{}\" from fork {} into this thread{}. Its summary:\n{}\n\
                 The fork's full conversation stays readable with `silt show {}`.",
                request.title,
                request.fork,
                files_note(&files),
                request.summary,
                request.fork
            ),
        )
        .await;
        Ok(summary)
    }

    pub(crate) async fn mr_decline(&mut self, selector: &str, reason: Option<String>) -> Result<MrSummary, CoreError> {
        let (family_id, request) = self.open_request(selector)?;
        let head = self.families[&family_id].thread_head(request.target);
        let declined = MrOp::Declined { mr: request.id, reason: reason.unwrap_or_default() };
        self.append_op(family_id, request.target, head, Op::Mr(declined)).await?;
        self.keep_view_on_server(&request.id.to_string());
        self.summary_of(family_id, request.id)
    }

    /// Keeps the request open and asks its fork for changes; its agent, if
    /// running here, hears the reason with its next prompt (ADR 0025).
    pub(crate) async fn mr_request_changes(&mut self, selector: &str, reason: String) -> Result<MrSummary, CoreError> {
        if reason.trim().is_empty() {
            return Err(CoreError::Invalid("say what should change".into()));
        }
        let (family_id, request) = self.open_request(selector)?;
        let head = self.families[&family_id].thread_head(request.target);
        let asked = MrOp::ChangesRequested { mr: request.id, reason: reason.clone() };
        self.append_op(family_id, request.target, head, Op::Mr(asked)).await?;
        self.notify(request.fork, changes_requested_notice(&request.title, &reason)).await;
        self.summary_of(family_id, request.id)
    }

    /// Records `guide` as the request's change guide, on its fork.
    pub(crate) async fn keep_guide(
        &mut self,
        family_id: FamilyId,
        request: &MergeRequest,
        guide: String,
        by: String,
    ) -> Result<(), CoreError> {
        let head = self.families[&family_id].thread_head(request.fork);
        self.append_op(family_id, request.fork, head, Op::Mr(MrOp::Guided { mr: request.id, guide, by })).await?;
        self.announce(crate::protocol::BusEvent::Mrs);
        Ok(())
    }

    fn summary_of(&self, family_id: FamilyId, mr: silt_types::DeltaId) -> Result<MrSummary, CoreError> {
        self.requests_in(family_id)
            .into_iter()
            .find(|(found, _)| found.id == mr)
            .map(|(_, summary)| summary)
            .ok_or_else(|| CoreError::Invalid(format!("merge request {} is gone", short_mr(mr))))
    }

    /// An open merge request whose target this device may write to.
    fn open_request(&self, selector: &str) -> Result<(FamilyId, MergeRequest), CoreError> {
        let (family_id, request) = self.find_mr(selector)?;
        if request.status != MrStatus::Open {
            return Err(CoreError::Invalid(format!(
                "merge request {} is already {}",
                short_mr(request.id),
                status_text(&request.status)
            )));
        }
        self.ensure_writer(request.target)?;
        Ok((family_id, request))
    }

    pub(crate) async fn set_visibility(
        &mut self,
        cwd: &Path,
        selector: Option<&str>,
        visibility: Visibility,
    ) -> Result<String, CoreError> {
        let refused = |source| CoreError::Server { doing: "change the visibility", source };
        match selector {
            Some(selector) => {
                let thread = self.find_thread(selector)?;
                let remote = self.server_for(thread)?;
                remote.set_visibility(None, Some(thread), visibility.clone()).await.map_err(refused)?;
                // Shown at once, before the next listing says so.
                self.visibility.insert(thread, visibility.clone());
                self.announce(crate::protocol::BusEvent::Threads);
                Ok(format!("thread {} is now {visibility}; forks without a setting of their own follow it", thread.short(),))
            }
            None => {
                let repo = silt_git::Repo::discover(&CanonicalCwd::new(cwd)?)?;
                let identity = repo
                    .remote_url("origin")?
                    .map(|url| silt_git::normalize_remote(&url))
                    .ok_or_else(|| CoreError::Invalid("this clone has no origin remote".into()))?;
                let remote = self.server_for_project(&identity)?;
                remote.set_visibility(Some(identity.clone()), None, visibility.clone()).await.map_err(refused)?;
                Ok(format!("project {identity} is now {visibility}"))
            }
        }
    }

    /// Keeps a message for the agent working in `thread`, handed over on its
    /// next prompt. One that can't be kept is only logged: what it tells of
    /// has happened either way.
    pub(crate) async fn notify(&self, thread: ThreadId, message: String) {
        if let Err(error) = self.store.add_notice(thread, &message, now_ms()).await {
            warn!(%error, %thread, "could not keep a message for the agent");
        }
    }

    /// Takes the messages waiting for `thread`'s agent.
    pub(crate) async fn take_notices(&self, thread: ThreadId) -> Option<String> {
        match self.store.take_notices(thread).await {
            Ok(notices) => (!notices.is_empty()).then(|| notices.join("\n\n")),
            Err(error) => {
                warn!(%error, %thread, "could not read the messages for the agent");
                None
            }
        }
    }
}

/// A merge request to open, as the files' side found it.
pub(crate) struct MrToOpen {
    family: FamilyId,
    thread: ThreadId,
    head: Frontier,
    target: ThreadId,
    title: String,
    summary: String,
}

/// A merge request to merge, as the files' side found it.
pub(crate) struct MrToMerge {
    family: FamilyId,
    request: MergeRequest,
    picks: Vec<(InodeId, Picked)>,
}

/// A merge request the agent's side merged: its target before and after.
pub(crate) struct MrMerged {
    family: FamilyId,
    request: MergeRequest,
    before: VersionVector,
    after: VersionVector,
    summary: MrSummary,
}

/// A request's merge base, what it offers, and the target it's offered to:
/// a merged one shows what it brought, against the target as it was before.
fn request_versions(family: &Family, request: &MergeRequest) -> (VersionVector, VersionVector, VersionVector) {
    let graph = family.graph();
    let offered = graph.version_vector(&Frontier::single(request.id));
    let target =
        graph.version_vector(&target_before_merge(family, request).unwrap_or_else(|| family.thread_head(request.target)));
    (offered.intersection(&target), offered, target)
}

/// A merge request's view as found in a turn, its texts still to read.
pub(crate) struct MrViewToRead {
    summary: MrSummary,
    guide: Option<MrGuide>,
    conversation: Vec<crate::protocol::ShowLine>,
    mr: String,
    /// The files of it marked seen, with the hash each was seen as.
    seen: HashMap<String, String>,
    ours: Vec<ChangeToRead>,
    theirs: Vec<ChangeToRead>,
    /// What's shown, when something is left out of it.
    shown: Option<Vec<ChangeToRead>>,
    /// Each file both sides changed as it is once merged, for a merged one.
    merged_views: HashMap<InodeId, Option<FileView>>,
    root: Option<std::path::PathBuf>,
    blobs: silt_store::BlobStore,
    /// The target's digest and whether the request is open, when the
    /// server keeps the view.
    keep: Option<(u64, bool)>,
    remote: Option<crate::remote::Remote>,
}

impl MrViewToRead {
    /// The view, and what the server keeps of it unless something was left
    /// out of it.
    fn read(self) -> (MrDetails, Option<KeptMrView>) {
        let repo = self.root.and_then(|root| silt_git::Repo::discover(&root).ok());
        let mut bases = RepoBases::maybe(repo.as_ref(), &self.blobs);
        let ours: Vec<FileChange> = self.ours.into_iter().map(|change| change.read(&mut bases)).collect();
        let theirs: Vec<FileChange> = self.theirs.into_iter().map(|change| change.read(&mut bases)).collect();
        let shown: Option<Vec<FileChange>> =
            self.shown.map(|shown| shown.into_iter().map(|change| change.read(&mut bases)).collect());
        let content_size = |change: &FileChange| match (change.new_unrecorded, change.new_blob) {
            (Some(unread), _) => Some(unread.size),
            (None, Some(hash)) => self.blobs.size(hash),
            (None, None) => Some(change.new_text.len() as u64),
        };
        let binary_conflicts: Vec<BinaryConflict> = binary_conflicts(&ours, &theirs)
            .into_iter()
            .map(|(ours, theirs)| BinaryConflict {
                path: theirs.path().to_owned(),
                fork_size: content_size(theirs),
                target_size: content_size(ours),
                kept: theirs
                    .inode
                    .and_then(|inode| self.merged_views.get(&inode))
                    .and_then(|now| kept_side(now.as_ref(), ours, theirs)),
                unrecorded: ours.new_unrecorded.is_some() && theirs.new_unrecorded.is_some(),
            })
            .collect();
        let conflicts = conflicts(&ours, &theirs);
        let hashes = file_hashes(&theirs);
        let shown = shown.unwrap_or(theirs);
        let shown_paths: HashSet<&str> = shown.iter().map(FileChange::path).collect();
        let seen = |path: &str, hash: &str| self.seen.get(path).is_some_and(|seen| seen == hash);
        let files: Vec<MrFile> = hashes
            .iter()
            .filter(|(path, _)| shown_paths.contains(path.as_str()))
            .map(|(path, hash)| MrFile { seen: seen(path, hash), path: path.clone() })
            .collect();
        let seen_files = files.iter().filter(|file| file.seen).count() as u64;
        let diff = crate::views::render_diff(&shown);
        let kept = self.keep.map(|(target_digest, open)| KeptMrView {
            target_digest,
            open,
            diff: diff.clone(),
            conflicts: conflicts.clone(),
            binary_conflicts: binary_conflicts.clone(),
            files: hashes,
        });
        let details = MrDetails {
            mr: self.summary,
            diff,
            conflicts,
            conversation: self.conversation,
            files,
            seen_files,
            guide: self.guide,
            binary_conflicts,
            totals: None,
        };
        (details, kept)
    }
}

/// Hands the server what this device computed of merge request `mr`. One
/// it can't take, as an older server can't, is shown by asking a device.
async fn keep_on_server(remote: &crate::remote::Remote, mr: &str, kept: &KeptMrView) {
    if let Err(error) = remote.keep_mr_view(mr, kept).await {
        tracing::debug!(%error, mr, "the server didn't keep the merge request's view");
    }
}

/// The target's head just before it merged `request`, for a merged one: its
/// merge's parents are that head and the request's point.
fn target_before_merge(family: &Family, request: &MergeRequest) -> Option<Frontier> {
    let parents = family.mr_marks(request.id)?.merge_parents.as_ref()?;
    let before: Frontier = parents.ids().iter().copied().filter(|parent| *parent != request.id).collect();
    (!before.is_empty()).then_some(before)
}

/// The target's delta approving `request`, once it's merged: the merge and
/// the content kept for each binary conflict come before it.
fn approval_of(family: &Family, request: &MergeRequest) -> Option<DeltaId> {
    family.mr_marks(request.id)?.approved
}

/// Which side's content a file holds as `now`, if it's either's.
fn kept_side(now: Option<&FileView>, ours: &FileChange, theirs: &FileChange) -> Option<MrSide> {
    let holds = |change: &FileChange| match (now, change.new_blob) {
        (Some(FileView::Blob(hash)), Some(blob)) => *hash == blob,
        (Some(FileView::Blob(hash)), None) => *hash == BlobHash(*blake3::hash(change.new_text.as_bytes()).as_bytes()),
        (Some(FileView::Text(text)), None) => *text == change.new_text,
        // A text base's hash is of its text as recorded (ADR 0146).
        (Some(FileView::TextBlob(hash)), None) => *hash == BlobHash(*blake3::hash(change.new_text.as_bytes()).as_bytes()),
        (Some(FileView::Unrecorded { size }), _) => change.new_unrecorded.is_some_and(|side| side.size == *size),
        _ => false,
    };
    if holds(theirs) {
        Some(MrSide::Fork)
    } else if holds(ours) {
        Some(MrSide::Target)
    } else {
        None
    }
}

/// The files and the fork's last agent message, for a merge request whose
/// author gave no summary.
/// A generated summary's first line: the files it changes, the first
/// [`NAMED_FILES`] by name.
fn files_changed(files: &[String]) -> String {
    // As code, so a path such as `calc/__init__.py` isn't read as Markdown's bold.
    let named: Vec<String> = files.iter().take(NAMED_FILES).map(|file| format!("`{file}`")).collect();
    match &named[..] {
        [] => "No file changes.".to_owned(),
        [file] => format!("Changes {file}."),
        named if files.len() > NAMED_FILES => {
            format!("Changes {} files, among them {}, and {} more.", files.len(), named.join(", "), files.len() - NAMED_FILES)
        }
        named => format!("Changes {} files: {}.", files.len(), named.join(", ")),
    }
}

fn generated_summary(family: &Family, thread: ThreadId, files: &[String]) -> String {
    let mut summary = files_changed(files);
    let mut transcripts = Transcripts::default();
    let own: Vec<Entry> = family
        .history(thread)
        .iter()
        .filter(|item| item.source == HistorySource::Own)
        .flat_map(|item| native_entries(&mut transcripts, item.delta))
        .collect();
    // The fork's prompts stay out: the summary goes into the target's history with the merge, and the
    // fork's conversation stays the fork's.
    let last_message = own.iter().rev().find_map(|entry| match entry {
        Entry::Assistant { text } if !text.trim().is_empty() => Some(text.trim()),
        _ => None,
    });
    // Set apart as a quote, so the agent's words don't read as the request's own.
    if let Some(message) = last_message {
        summary.push_str("\n\nWhere the fork's agent left it:\n\n");
        for line in quoted(message, QUOTE_CHARS).lines() {
            summary.push_str(&format!("> {line}\n"));
        }
    }
    summary.trim_end().to_owned()
}

/// `text`, or as much of it as fits in `limit` characters, cut at a line,
/// else at a word, and saying so: a cut in a word, or in a Markdown list,
/// reads as a mistake.
fn quoted(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let head: String = text.chars().take(limit).collect();
    let cut = head.rfind('\n').filter(|at| *at > limit / 2).or_else(|| head.rfind(char::is_whitespace)).unwrap_or(head.len());
    format!("{} …", head[..cut].trim_end())
}

fn files_note(files: &[String]) -> String {
    match files {
        [] => String::new(),
        files => format!("; files changed: {}", files.join(", ")),
    }
}

/// Where both sides changed the same lines of a file since the merge base,
/// and the files stored whole that both changed to different content.
fn conflicts(ours: &[FileChange], theirs: &[FileChange]) -> Vec<String> {
    let mut conflicts = Vec::new();
    for change in theirs {
        let Some(other) = counterpart(ours, change) else {
            continue;
        };
        if change.binary || other.binary {
            if content_of(change).is_some() && content_of(other).is_some() && content_of(change) != content_of(other) {
                conflicts.push(format!("{}: both changed this binary file; approving keeps the side you pick", change.path()));
            }
            continue;
        }
        for (start, end) in overlapping_lines(&change.old_text, &other.new_text, &change.new_text) {
            conflicts.push(format!(
                "{}: both changed lines {}-{} of the merge base",
                change.path(),
                start + 1,
                end.max(start + 1)
            ));
        }
    }
    conflicts
}

/// The target's change to the file `change` changes.
fn counterpart<'a>(ours: &'a [FileChange], change: &FileChange) -> Option<&'a FileChange> {
    ours.iter().find(|other| other.inode.is_some() && other.inode == change.inode)
}

/// What a change leaves the file holding, or none when it deletes it.
fn content_of(change: &FileChange) -> Option<(Option<BlobHash>, &str, Option<DeltaId>)> {
    change
        .new_path
        .as_ref()
        .map(|_| (change.new_blob, change.new_text.as_str(), change.new_unrecorded.and_then(|side| side.source)))
}

/// Files stored whole on either side that both sides changed to different
/// content since the merge base, each as the target's and the request's
/// change. Such content can't be merged, so one side is kept.
fn binary_conflicts<'a>(ours: &'a [FileChange], theirs: &'a [FileChange]) -> Vec<(&'a FileChange, &'a FileChange)> {
    theirs
        .iter()
        .filter_map(|change| Some((counterpart(ours, change)?, change)))
        .filter(|(other, change)| change.binary || other.binary)
        .filter(|(other, change)| {
            let (ours, theirs) = (content_of(other), content_of(change));
            ours.is_some() && theirs.is_some() && ours != theirs
        })
        .collect()
}

/// What a conflicting file is set to once merged.
#[derive(Debug, PartialEq, Eq)]
enum Picked {
    Blob(BlobHash),
    Text(String),
    /// Over the record limit on the side kept: its size, and the delta that
    /// set it there (ADR 0146).
    Unrecorded {
        size: u64,
        source: Option<DeltaId>,
    },
}

/// The content each binary conflict keeps, by the side `keep` names for
/// its path; every conflict needs one, and nothing else may have one.
fn picked_sides(
    conflicts: &[(&FileChange, &FileChange)],
    keep: &BTreeMap<String, MrSide>,
) -> Result<Vec<(InodeId, Picked)>, CoreError> {
    let stray: Vec<&str> =
        keep.keys().map(String::as_str).filter(|path| !conflicts.iter().any(|(_, theirs)| theirs.path() == *path)).collect();
    if !stray.is_empty() {
        return Err(CoreError::Invalid(format!("{} is not a binary file both sides changed", stray.join(", "))));
    }
    let unpicked: Vec<&str> =
        conflicts.iter().map(|(_, theirs)| theirs.path()).filter(|path| !keep.contains_key(*path)).collect();
    if !unpicked.is_empty() {
        return Err(CoreError::Invalid(format!(
            "both sides changed the binary {} {}; say which side each keeps with --keep <path>=fork or --keep <path>=target",
            if unpicked.len() == 1 { "file" } else { "files" },
            unpicked.join(", ")
        )));
    }
    Ok(conflicts
        .iter()
        .filter_map(|(ours, theirs)| {
            let kept = match keep[theirs.path()] {
                MrSide::Fork => theirs,
                MrSide::Target => ours,
            };
            let picked = match (kept.new_unrecorded, kept.new_blob) {
                (Some(unread), _) => Picked::Unrecorded { size: unread.size, source: unread.source },
                (None, Some(hash)) => Picked::Blob(hash),
                (None, None) => Picked::Text(kept.new_text.clone()),
            };
            Some((theirs.inode?, picked))
        })
        .collect())
}

/// Line ranges of `base` that both `ours` and `theirs` changed, as
/// half-open ranges.
fn overlapping_lines(base: &str, ours: &str, theirs: &str) -> Vec<(usize, usize)> {
    let changed = |other: &str| -> Vec<(usize, usize)> {
        TextDiff::from_lines(base, other)
            .ops()
            .iter()
            .filter(|op| op.tag() != DiffTag::Equal)
            .map(|op| (op.old_range().start, op.old_range().end))
            .collect()
    };
    let (ours, theirs) = (changed(ours), changed(theirs));
    let mut overlaps: Vec<(usize, usize)> = Vec::new();
    for (start, end) in &theirs {
        for (other_start, other_end) in &ours {
            // An insertion is an empty range; it overlaps what touches it.
            if start <= other_end && other_start <= end {
                overlaps.push(((*start).min(*other_start), (*end).max(*other_end)));
            }
        }
    }
    overlaps.sort_unstable();
    overlaps.dedup();
    overlaps
}

pub(crate) fn short_mr(id: DeltaId) -> String {
    let actor = id.actor.to_string();
    format!("{}.{}", &actor[actor.len() - 6..], id.lamport.0)
}

fn status_text(status: &MrStatus) -> String {
    match status {
        MrStatus::Open => "open".into(),
        MrStatus::Approved => "approved".into(),
        MrStatus::Declined { reason } if reason.is_empty() => "declined".into(),
        MrStatus::Declined { reason } => format!("declined: {reason}"),
    }
}

/// Each changed file's path and the BLAKE3 of its content in the change
/// (a blob's hash is that already), or of nothing for one the change
/// deletes, so a seen mark goes stale when the file differs (ADR 0024).
fn file_hashes(changes: &[FileChange]) -> Vec<(String, String)> {
    changes
        .iter()
        .map(|change| {
            let hash = match (&change.new_path, change.new_blob) {
                (Some(_), Some(blob)) => blob.to_string(),
                (Some(_), None) => blake3::hash(change.new_text.as_bytes()).to_hex().to_string(),
                (None, _) => blake3::hash(b"").to_hex().to_string(),
            };
            (change.path().to_owned(), hash)
        })
        .collect()
}

/// What the fork's agent is told when changes are asked of its request.
pub(crate) fn changes_requested_notice(title: &str, reason: &str) -> String {
    format!(
        "The reviewer asked for changes to the merge request \"{title}\" from this thread before taking it: {reason}\n\
         Make them here; the request stays open and shows that the fork moved on."
    )
}

/// `request` as listed, its fork having last moved at `fork_moved_ms`.
fn mr_summary(request: &MergeRequest, fork_moved_ms: Option<i64>) -> MrSummary {
    let open = request.status == MrStatus::Open;
    let asked = request.changes_requested.as_ref().filter(|_| open);
    MrSummary {
        id: short_mr(request.id),
        fork: request.fork.to_string(),
        target: request.target.to_string(),
        title: request.title.clone(),
        summary: request.summary.clone(),
        status: status_text(&request.status),
        opened_ms: request.opened_ms,
        decided_ms: request.decided_ms,
        changes_requested: asked.map(|asked| asked.reason.clone()),
        updated_since: asked.is_some_and(|asked| fork_moved_ms.is_some_and(|moved| moved > asked.at_ms)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_checkout_is_rescanned_unless_its_watcher_told_of_everything_and_nothing_waits() {
        let home = tempfile::tempdir().expect("home");
        let dir = tempfile::tempdir().expect("checkout");
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(dir.path()).status().expect("git").success());
        let root = silt_os::canonicalize(dir.path()).expect("canonical");
        std::fs::write(root.join("a.txt"), "a").expect("write");
        let store = silt_store::Store::open(home.path()).await.expect("store");
        let mut core = Core::visiting(store, silt_types::ActorId(1), home.path()).await.expect("core");
        core.start_session(&root, "claude", None, false, false).await.expect("session");
        let id = *core.checkouts.keys().next().expect("checkout");
        assert!(!core.disk_recorded(id), "a checkout nothing watches");

        let watchers = crate::watch::Watchers::new();
        let watched = watchers.watch(&root, |_| {});
        core.checkouts.get_mut(&id).expect("checkout")._watched = Some(watched);
        let quiet = |core: &Core| core.checkouts[&id]._watched.as_ref().is_some_and(crate::watch::Watched::quiet);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !quiet(&core) {
            assert!(std::time::Instant::now() < deadline, "the watcher settles");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(core.disk_recorded(id), "watched, quiet, nothing waiting");

        core.settling.insert(id);
        assert!(!core.disk_recorded(id), "files left to settle");
        core.settling.remove(&id);
        core.first_captures.insert(id, std::collections::VecDeque::from(["a.txt".to_owned()]));
        assert!(!core.disk_recorded(id), "files left to a first capture");
        core.first_captures.remove(&id);
        core.files.push(id, crate::files_queue::Work::ScanDated);
        assert!(!core.disk_recorded(id), "work asked of the checkout");
    }

    #[test]
    fn a_generated_summary_names_the_first_files_of_many() {
        let files = |count: usize| (0..count).map(|n| format!("f{n}")).collect::<Vec<_>>();
        assert_eq!(files_changed(&files(0)), "No file changes.");
        assert_eq!(files_changed(&files(1)), "Changes `f0`.");
        assert_eq!(files_changed(&files(2)), "Changes 2 files: `f0`, `f1`.");
        let many = files_changed(&files(20_001));
        assert!(many.starts_with("Changes 20001 files, among them `f0`, `f1`,"), "{many}");
        assert!(many.ends_with("`f19`, and 19981 more."), "{many}");
        assert_eq!(many.matches('`').count(), 2 * NAMED_FILES);
    }

    #[test]
    fn overlapping_edits_are_hinted_and_separate_ones_are_not() {
        let base = "a\nb\nc\nd\ne\n";
        assert_eq!(overlapping_lines(base, "a\nB\nc\nd\ne\n", "a\nb\nc\nd\nE\n"), vec![]);
        assert_eq!(overlapping_lines(base, "a\nB\nc\nd\ne\n", "a\nb2\nc\nd\ne\n"), vec![(1, 2)]);
        assert_eq!(overlapping_lines(base, "a\nb\nc\nd\ne\n", "x\n"), vec![]);
    }

    #[test]
    fn conflicts_name_the_file_and_lines_both_sides_changed() {
        let change = |actor: u128, path: &str, new_text: &str| FileChange {
            inode: Some(InodeId(DeltaId::new(silt_types::ActorId(actor), silt_types::Lamport(0)))),
            old_path: Some(path.to_owned()),
            new_path: Some(path.to_owned()),
            old_text: "a\nb\nc\n".to_owned(),
            new_text: new_text.to_owned(),
            binary: false,
            old_blob: None,
            new_blob: None,
            old_unrecorded: None,
            new_unrecorded: None,
            not_kept: None,
        };
        let ours = [change(1, "x.rs", "a\nB\nc\n"), change(2, "y.rs", "a\nB\nc\n")];
        let theirs = [change(1, "x.rs", "a\nb2\nc\n"), change(3, "z.rs", "a\nb2\nc\n")];
        assert_eq!(conflicts(&ours, &theirs), ["x.rs: both changed lines 2-2 of the merge base"]);
    }

    #[test]
    fn a_file_is_hashed_as_the_request_leaves_it() {
        let change = |new_path: Option<&str>, new_text: &str| FileChange {
            inode: None,
            old_path: Some("x.rs".to_owned()),
            new_path: new_path.map(str::to_owned),
            old_text: "old\n".to_owned(),
            new_text: new_text.to_owned(),
            binary: false,
            old_blob: None,
            new_blob: None,
            old_unrecorded: None,
            new_unrecorded: None,
            not_kept: None,
        };
        let edited = file_hashes(&[change(Some("x.rs"), "new\n")]);
        let edited_again = file_hashes(&[change(Some("x.rs"), "newer\n")]);
        let deleted = file_hashes(&[change(None, "")]);
        assert_eq!(edited[0].0, "x.rs");
        assert_ne!(edited[0].1, edited_again[0].1, "a changed file is unseen again");
        assert_eq!(deleted[0], ("x.rs".to_owned(), blake3::hash(b"").to_hex().to_string()));
    }

    fn blob_change(actor: u128, path: &str, blob: Option<u8>) -> FileChange {
        FileChange {
            inode: Some(InodeId(DeltaId::new(silt_types::ActorId(actor), silt_types::Lamport(0)))),
            old_path: Some(path.to_owned()),
            new_path: blob.map(|_| path.to_owned()),
            old_text: String::new(),
            new_text: String::new(),
            binary: true,
            old_blob: Some(BlobHash([0; 32])),
            new_blob: blob.map(|byte| BlobHash([byte; 32])),
            old_unrecorded: None,
            new_unrecorded: None,
            not_kept: None,
        }
    }

    #[test]
    fn a_binary_both_sides_changed_differently_is_a_conflict() {
        let ours = [blob_change(1, "logo.png", Some(1)), blob_change(2, "same.png", Some(5)), blob_change(3, "gone.png", None)];
        let theirs =
            [blob_change(1, "logo.png", Some(2)), blob_change(2, "same.png", Some(5)), blob_change(3, "gone.png", Some(6))];
        let found: Vec<&str> = binary_conflicts(&ours, &theirs).iter().map(|(_, theirs)| theirs.path()).collect();
        assert_eq!(found, ["logo.png"], "the same bytes on both sides, or a deletion, isn't one");
        assert_eq!(conflicts(&ours, &theirs), ["logo.png: both changed this binary file; approving keeps the side you pick"]);
    }

    #[test]
    fn approving_a_binary_conflict_needs_a_side_for_it() {
        let (ours, theirs) = ([blob_change(1, "logo.png", Some(1))], [blob_change(1, "logo.png", Some(2))]);
        let conflicts = binary_conflicts(&ours, &theirs);
        let keep = |side| BTreeMap::from([("logo.png".to_owned(), side)]);
        assert!(picked_sides(&conflicts, &BTreeMap::new()).is_err());
        assert!(picked_sides(&conflicts, &BTreeMap::from([("other.png".to_owned(), MrSide::Fork)])).is_err());
        assert_eq!(picked_sides(&conflicts, &keep(MrSide::Fork)).unwrap()[0].1, Picked::Blob(BlobHash([2; 32])));
        assert_eq!(picked_sides(&conflicts, &keep(MrSide::Target)).unwrap()[0].1, Picked::Blob(BlobHash([1; 32])));
    }

    fn unrecorded_change(path: &str, size: u64, source: u64) -> FileChange {
        let side =
            |size| crate::views::Unread { size, source: Some(DeltaId::new(silt_types::ActorId(9), silt_types::Lamport(source))) };
        FileChange {
            old_blob: None,
            new_blob: None,
            old_unrecorded: Some(side(1)),
            new_unrecorded: Some(side(size)),
            not_kept: None,
            ..blob_change(1, path, Some(0))
        }
    }

    #[test]
    fn an_unrecorded_file_both_sides_replaced_is_a_conflict_kept_by_the_delta_that_set_it() {
        let ours = [unrecorded_change("game.pak", 10, 1)];
        let theirs = [unrecorded_change("game.pak", 10, 2)];
        let found = binary_conflicts(&ours, &theirs);
        assert_eq!(found.len(), 1, "the same size, set apart");
        let picked = picked_sides(&found, &BTreeMap::from([("game.pak".to_owned(), MrSide::Fork)])).unwrap();
        assert_eq!(
            picked[0].1,
            Picked::Unrecorded { size: 10, source: Some(DeltaId::new(silt_types::ActorId(9), silt_types::Lamport(2))) }
        );
        let same = [unrecorded_change("game.pak", 10, 1)];
        assert!(binary_conflicts(&ours, &same).is_empty(), "both sides have the version one delta set");
    }

    #[test]
    fn the_kept_side_is_the_one_whose_content_the_file_holds() {
        let (ours, theirs) = (blob_change(1, "logo.png", Some(1)), blob_change(1, "logo.png", Some(2)));
        let holds = |byte| kept_side(Some(&FileView::Blob(BlobHash([byte; 32]))), &ours, &theirs);
        assert_eq!(holds(2), Some(MrSide::Fork));
        assert_eq!(holds(1), Some(MrSide::Target));
        assert_eq!(holds(9), None, "changed again since");
    }

    #[test]
    fn a_side_whose_text_is_held_as_a_text_base_is_the_kept_one() {
        let text_change = |text: &str| FileChange { new_text: text.to_owned(), ..blob_change(1, "notes.txt", None) };
        let (ours, theirs) = (text_change("ours\n"), text_change("theirs\n"));
        let base = |text: &str| FileView::TextBlob(BlobHash(*blake3::hash(text.as_bytes()).as_bytes()));
        assert_eq!(kept_side(Some(&base("theirs\n")), &ours, &theirs), Some(MrSide::Fork));
        assert_eq!(kept_side(Some(&base("ours\n")), &ours, &theirs), Some(MrSide::Target));
        assert_eq!(kept_side(Some(&base("neither\n")), &ours, &theirs), None);
    }

    #[test]
    fn a_binary_is_hashed_by_its_blob() {
        let hashes = file_hashes(&[blob_change(1, "logo.png", Some(1)), blob_change(1, "logo.png", Some(2))]);
        assert_eq!(hashes[0].1, BlobHash([1; 32]).to_string());
        assert_ne!(hashes[0].1, hashes[1].1, "another version of a binary is unseen again");
    }

    #[test]
    fn a_long_quote_is_cut_between_words_and_says_so() {
        assert_eq!(quoted("short enough", 40), "short enough");
        assert_eq!(quoted("I also added divide to the import line", 30), "I also added divide to the …");
        assert_eq!(quoted("first line\nsecond line\nthird line", 25), "first line\nsecond line …");
    }
}
