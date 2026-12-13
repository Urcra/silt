//! Importing the sessions agents already have on disk, each into a thread
//! of its own kept on this machine until sent (ADR 0043).

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use silt_agents::{Agent, Capture, Found, Mark, OnDisk, complete_lines_ending};
use silt_checkout::{ImportFile, import};
use silt_git::{FileMode, Repo};
use silt_log::{ConvOp, Delta, Family, Op, SessionRef, TurnMark};
use silt_redact::Redactor;
use silt_store::{ImportRecord, SearchRow, Store, ThreadRecord};
use silt_types::{ActorId, FamilyId, ThreadId};

use tokio::sync::oneshot;

use crate::core::{Core, CoreError, Event, now_ms, to_response};
use crate::homes::Home;
use crate::protocol::{BusEvent, FoundFolder, FoundSessions, ImportCandidate, ImportedThread, Response, Sent, error_chain};
use crate::remote::Remote;
use crate::screenshots::{Keeping, this_machine};
use crate::sessions::{ReadLine, agent_author, read_line, resolve_agent};
use crate::views::FamilyFold;

/// An import from the web UI under way: the sessions still to import, how
/// many there were, how many threads it made, and the sessions it couldn't
/// import.
pub(crate) struct ImportRun {
    left: VecDeque<ImportCandidate>,
    total: usize,
    made: usize,
    failed: Vec<String>,
}

/// Records staged before they are stored in one write.
const BATCH: usize = 4096;

impl From<(&str, OnDisk)> for ImportCandidate {
    fn from((agent, found): (&str, OnDisk)) -> Self {
        Self { agent: agent.to_owned(), id: found.id, transcript: found.transcript, cwd: found.cwd, started_ms: found.started_ms }
    }
}

/// The sessions on disk not yet recorded or imported, of `agent` or of
/// every agent, that ran under one of `paths` or anywhere without any.
/// Free of the core, as listing every agent's sessions takes seconds.
async fn candidates(
    store: &silt_store::Store,
    clones: &[PathBuf],
    paths: &[PathBuf],
    agent: Option<&str>,
) -> Result<Vec<ImportCandidate>, CoreError> {
    let agents: Vec<&'static dyn Agent> = match agent {
        Some(name) => vec![resolve_agent(name)?],
        None => silt_agents::AGENTS.to_vec(),
    };
    let paths: Vec<PathBuf> = paths.iter().map(|path| silt_os::canonicalize(path).unwrap_or_else(|_| path.clone())).collect();
    let known = known_sessions(store).await?;
    let mut found: Vec<ImportCandidate> = Vec::new();
    // Agents listed per directory are asked last, in the directories the
    // others' sessions ran in too.
    let (by_directory, whole): (Vec<_>, Vec<_>) = agents.into_iter().partition(|agent| agent.capture() == Capture::Snapshot);
    for agent in whole {
        let listed = tokio::task::spawn_blocking(move || agent.on_disk(&[])).await?;
        found.extend(listed.into_iter().map(|session| ImportCandidate::from((agent.id(), session))));
    }
    let mut dirs: BTreeSet<PathBuf> = clones.iter().cloned().collect();
    dirs.extend(paths.iter().cloned());
    dirs.extend(found.iter().filter_map(|candidate| candidate.cwd.clone()));
    let dirs: Vec<PathBuf> = dirs.into_iter().collect();
    for agent in by_directory {
        let dirs = dirs.clone();
        let listed = tokio::task::spawn_blocking(move || agent.on_disk(&dirs)).await?;
        found.extend(listed.into_iter().map(|session| ImportCandidate::from((agent.id(), session))));
    }
    found.retain(|candidate| {
        !known.contains(&(candidate.agent.clone(), candidate.id.clone()))
            && (paths.is_empty() || candidate.cwd.as_deref().is_some_and(|cwd| paths.iter().any(|path| cwd.starts_with(path))))
    });
    found.sort_by(|a, b| a.started_ms.cmp(&b.started_ms).then_with(|| a.id.cmp(&b.id)));
    Ok(found)
}

async fn known_sessions(store: &silt_store::Store) -> Result<HashSet<(String, String)>, CoreError> {
    let recorded = store.sessions().await?.into_iter().map(|record| (record.agent, record.session_id));
    let imported = store.imports().await?.into_iter().map(|record| (record.agent, record.session_id));
    Ok(recorded.chain(imported).collect())
}

/// The folders `candidates` ran in, newest first: each a clone's root, or
/// the folder itself outside git (ADR 0044).
fn folders_of(candidates: Vec<ImportCandidate>, clones: &[PathBuf]) -> Result<Vec<FoundFolder>, CoreError> {
    let mut folders: Vec<FoundFolder> = Vec::new();
    for candidate in candidates {
        let Some(cwd) = candidate.cwd.as_deref().filter(|cwd| cwd.is_dir()) else {
            continue;
        };
        let repo = Repo::discover(cwd).ok();
        let path = repo.as_ref().map_or_else(|| cwd.to_owned(), |repo| repo.root().to_owned());
        let agent =
            resolve_agent(&candidate.agent).map_or_else(|_| candidate.agent.clone(), |agent| agent.display_name().to_owned());
        let index = match folders.iter().position(|folder| folder.path == path) {
            Some(index) => index,
            None => {
                let repo_name = match &repo {
                    Some(repo) => repo.remote_url("origin")?.map(|url| silt_git::normalize_remote(&url)).unwrap_or_default(),
                    None => String::new(),
                };
                folders.push(FoundFolder {
                    added: clones.contains(&path),
                    path,
                    repo: repo_name,
                    git: repo.is_some(),
                    sessions: Vec::new(),
                    last_ms: None,
                });
                folders.len() - 1
            }
        };
        let folder = &mut folders[index];
        match folder.sessions.iter_mut().find(|sessions| sessions.agent == agent) {
            Some(sessions) => sessions.count += 1,
            None => folder.sessions.push(FoundSessions { agent, agent_id: candidate.agent.clone(), count: 1 }),
        }
        folder.last_ms = folder.last_ms.max(candidate.started_ms);
    }
    for folder in &mut folders {
        folder.sessions.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.agent.cmp(&b.agent)));
    }
    folders.sort_by(|a, b| b.last_ms.cmp(&a.last_ms).then_with(|| a.path.cmp(&b.path)));
    Ok(folders)
}

impl Core {
    pub(crate) async fn import_candidates(
        &self,
        paths: &[PathBuf],
        agent: Option<&str>,
    ) -> Result<Vec<ImportCandidate>, CoreError> {
        candidates(&self.store, &self.known_clones(), paths, agent).await
    }

    /// The folders the sessions not yet imported ran in, answered off the
    /// core's loop, which listing them would hold up for seconds.
    pub(crate) fn found_folders(&self) -> impl Future<Output = Result<Vec<FoundFolder>, CoreError>> + Send + use<> {
        let (store, clones) = (self.store.clone(), self.known_clones());
        async move { folders_of(candidates(&store, &clones, &[], None).await?, &clones) }
    }

    fn known_clones(&self) -> Vec<PathBuf> {
        self.clones.values().cloned().collect()
    }

    /// Imports every session not yet imported under `paths`, or all of
    /// them, and answers how many threads it made. One session a turn of
    /// the core's loop, so what else is asked meanwhile is answered between
    /// them rather than after the whole history.
    pub(crate) fn import_found(&self, paths: Vec<PathBuf>, reply: oneshot::Sender<Response>) {
        let (store, clones, events) = (self.store.clone(), self.known_clones(), self.events.clone());
        tokio::spawn(async move {
            match candidates(&store, &clones, &paths, None).await {
                Ok(left) => {
                    let run = ImportRun { total: left.len(), left: left.into(), made: 0, failed: Vec::new() };
                    let _ = events.send(Event::Importing { run, reply });
                }
                Err(error) => {
                    let _ = reply.send(Response::error(error));
                }
            }
        });
    }

    /// The next of an import's sessions, then the rest once it's taken in.
    /// A session that can't be imported doesn't stop the others; the answer
    /// names it once they're done.
    pub(crate) async fn import_next(&mut self, mut run: ImportRun, reply: oneshot::Sender<Response>) {
        if let Some(candidate) = run.left.pop_front() {
            return self.import(candidate, Then::Run(run, reply)).await;
        }
        if let Some(first) = run.failed.first() {
            let others = match run.failed.len() {
                1 => String::new(),
                more => format!(" and {} more", more - 1),
            };
            let made = run.made;
            let _ = reply.send(Response::error(format!("imported {made}; could not import {first}{others}")));
        } else {
            let _ = reply.send(Response::ok(run.made));
        }
    }

    async fn known_sessions(&self) -> Result<HashSet<(String, String)>, CoreError> {
        known_sessions(&self.store).await
    }

    /// Imports one session into a new thread, answering `None` when it was
    /// recorded or imported before. Its files are read, and its family made
    /// and stored, off the core; the core then takes in the thread (ADR 0185).
    pub(crate) async fn import(&mut self, candidate: ImportCandidate, then: Then) {
        let key = (candidate.agent.clone(), candidate.id.clone());
        match self.import_job(candidate).await {
            Ok(Some(job)) => {
                self.sessions_importing.insert(key);
                let events = self.events.clone();
                tokio::spawn(async move {
                    let (agent, candidate, thread, family) = (job.agent, job.candidate.clone(), job.thread, job.family);
                    let built = job.run().await;
                    let imported = Imported { agent, candidate, thread, family, built, then };
                    let _ = events.send(Event::Done(Box::new(crate::off_core::Done::Imported(Box::new(imported)))));
                });
            }
            Ok(None) => self.imported_then(then, &key, Ok(None)).await,
            Err(error) => self.imported_then(then, &key, Err(error)).await,
        }
    }

    /// What the core decides before an import leaves it.
    async fn import_job(&self, candidate: ImportCandidate) -> Result<Option<Job>, CoreError> {
        let agent = resolve_agent(&candidate.agent)?;
        if !silt_agents::is_safe_id(&candidate.id) {
            return Err(CoreError::Invalid(format!("{:?} isn't a session id", candidate.id)));
        }
        let key = (agent.id().to_owned(), candidate.id.clone());
        if self.sessions_importing.contains(&key) || self.known_sessions().await?.contains(&key) {
            return Ok(None);
        }
        let thread = ThreadId(uuid::Uuid::now_v7().as_u128());
        Ok(Some(Job {
            agent,
            candidate,
            thread,
            family: FamilyId(uuid::Uuid::now_v7().as_u128()),
            actor: self.thread_actor(thread),
            by: crate::log_hub::By { side: self.side, projected: true },
            store: self.store.clone(),
            log: self.log.clone(),
            redactor: self.redactor.clone(),
            screenshots: self.screenshot_rules(),
        }))
    }

    /// Takes in an import made off the core, then answers or goes on.
    pub(crate) async fn imported(&mut self, imported: Imported) {
        let Imported { agent, candidate, thread, family, built, then } = imported;
        let key = (agent.id().to_owned(), candidate.id.clone());
        let taken = match built {
            Ok(built) => self.take_import(agent, candidate, thread, family, built).await.map(Some),
            Err(error) => Err(error),
        };
        self.imported_then(then, &key, taken).await;
    }

    async fn imported_then(&mut self, then: Then, key: &(String, String), taken: Result<Option<ImportedThread>, CoreError>) {
        self.sessions_importing.remove(key);
        match then {
            Then::Reply(reply) => {
                let _ = reply.send(to_response(taken));
            }
            Then::Run(mut run, reply) => {
                match taken {
                    Ok(Some(_)) => run.made += 1,
                    Ok(None) => {}
                    Err(error) => run.failed.push(format!("{} session {}: {}", key.0, key.1, error_chain(&error))),
                }
                self.announce(BusEvent::Importing { done: run.total - run.left.len(), total: run.total });
                if run.left.is_empty() {
                    Box::pin(self.import_next(run, reply)).await;
                } else {
                    // After whatever else is waiting.
                    let _ = self.events.send(Event::Importing { run, reply });
                }
            }
        }
    }

    /// Takes in the thread of a session whose family was made and stored
    /// off the core: a few records, and the family held projected.
    async fn take_import(
        &mut self,
        agent: &'static dyn Agent,
        candidate: ImportCandidate,
        thread: ThreadId,
        family_id: FamilyId,
        built: Built,
    ) -> Result<ImportedThread, CoreError> {
        let Built { started, project, clone_root, checkout_root, record, family, fold, covers, lines, secrets } = built;
        self.homes.insert(family_id, Home::Local);
        let (workspace, _) = self.project_workspace(&project, clone_root.as_deref());
        self.pin_workspace(family_id, &workspace.id).await?;
        self.register_thread(&record);
        self.threads.insert(thread, record);
        self.families.insert(family_id, family);
        self.summary_folds.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(family_id, fold);
        if let Some(covers) = covers {
            self.families.set_snapshotted(&family_id, covers);
        }
        self.learn_secrets(secrets);
        self.store
            .add_import(
                &ImportRecord { agent: agent.id().to_owned(), session_id: candidate.id.clone(), thread, family: family_id },
                now_ms(),
            )
            .await?;
        // The folder its agent ran in is a clone the person works in, so its project
        // can start threads; a clone already known, which a worktree's session also
        // names, stays the one.
        if !project.is_empty() && !self.clones.contains_key(&project) {
            self.remember_clone(&checkout_root).await;
        }
        self.announce_family(family_id, &[]);
        Ok(ImportedThread {
            thread: thread.to_string(),
            agent: agent.id().to_owned(),
            session_id: candidate.id,
            project,
            cwd: candidate.cwd,
            started_ms: started,
            lines,
        })
    }

    /// Gives a thread with a genesis that never had a file the genesis
    /// commit's tree, as a new thread starts with, before it is
    /// checked out: imported threads leave it until needed (ADR 0043).
    pub(crate) async fn import_tree_if_missing(&mut self, thread: ThreadId, repo: &Repo) -> Result<(), CoreError> {
        let family_id = self.threads[&thread].family;
        // Trashed files stay in the tree, so a thread that deleted every
        // file isn't mistaken for one that never had any.
        if !self.families[&family_id].thread_view(thread).tree().inodes().is_empty() {
            return Ok(());
        }
        let Some(commit) = self.genesis_commit(family_id)? else {
            return Ok(());
        };
        let files: Vec<ImportFile> = repo
            .files_at(commit)?
            .into_iter()
            .filter(|file| file.mode != FileMode::Symlink)
            .map(|file| ImportFile { path: file.path, oid: file.oid, executable: file.mode == FileMode::Executable })
            .collect();
        if files.is_empty() {
            return Ok(());
        }
        let actor = self.files_actor(thread);
        let family = self.families.get_mut(&family_id).expect("projected above");
        // `import` applies them; storing them is what's left.
        let created = import(family, actor, thread, None, &files, now_ms())?;
        self.persist(family_id, &created).await
    }

    /// Sends imported threads kept on this machine to a server signed in
    /// to (ADR 0043): `threads`, those of `project`, or with neither all.
    pub(crate) async fn send(
        &mut self,
        threads: &[String],
        project: Option<&str>,
        server: Option<&str>,
    ) -> Result<Sent, CoreError> {
        let named = match server {
            Some(url) => {
                let url = url.trim_end_matches('/');
                Some(self.remotes.iter().find(|remote| remote.config.url == url).cloned().ok_or_else(|| {
                    CoreError::Invalid(format!("not signed in to {url}; run `silt auth login --server {url}` first"))
                })?)
            }
            None => None,
        };
        let held: HashMap<ThreadId, FamilyId> = self
            .store
            .imports()
            .await?
            .into_iter()
            .filter(|record| self.threads.contains_key(&record.thread) && self.homes.get(&record.family) == Some(&Home::Local))
            .map(|record| (record.thread, record.family))
            .collect();
        let chosen: Vec<ThreadId> = if threads.is_empty() {
            held.keys().copied().filter(|thread| project.is_none_or(|project| self.threads[thread].repo == project)).collect()
        } else {
            let mut chosen = Vec::new();
            for selector in threads {
                let thread = self.find_thread(selector)?;
                if !held.contains_key(&thread) {
                    return Err(CoreError::Invalid(format!(
                        "thread {} isn't an imported thread kept on this machine",
                        thread.short()
                    )));
                }
                chosen.push(thread);
            }
            chosen
        };
        // The secrets file as it is now: the guide says to add old secrets
        // to it before sending.
        let added = crate::core::redactor(&self.data_dir).secrets().to_vec();
        self.redactor = self.redactor.clone().with(added.iter().cloned());
        self.learn_secrets(added);
        let mut secrets = BTreeSet::new();
        let mut sent_to = BTreeSet::new();
        for thread in &chosen {
            let family = held[thread];
            let remote = self.send_target(family, named.as_ref())?;
            sent_to.insert(remote.config.url.clone());
            for delta in self.local_log(family) {
                secrets.extend(self.redactor.redact_delta(delta).found);
            }
            self.set_home(family, Home::Server(remote.config.url.clone())).await?;
            let record = ThreadRecord { owner: remote.config.user.clone(), ..self.threads[thread].clone() };
            self.store.create_thread(&record).await?;
            self.threads.insert(*thread, record);
        }
        self.drive_sync();
        self.announce(BusEvent::Threads);
        let server = sent_to.into_iter().collect::<Vec<_>>().join(", ");
        Ok(Sent { threads: chosen.len(), server, redacted: secrets.len() })
    }

    /// The server an imported family is sent to: the one named, else its
    /// workspace's (ADR 0065). A workspace that locks its home takes no other.
    fn send_target(&self, family: FamilyId, named: Option<&Remote>) -> Result<Remote, CoreError> {
        let workspace = self.family_workspace(family);
        let home = self.workspace_home(&workspace);
        let own = match &home {
            Some(Home::Server(url)) => self.remotes.iter().find(|remote| remote.config.url == *url),
            _ => None,
        };
        if let Some(named) = named {
            if own.is_none_or(|own| own.config.url != named.config.url) {
                self.rules(&workspace).check_home().map_err(|refusal| CoreError::Invalid(refusal.to_string()))?;
            }
            return Ok(named.clone());
        }
        match home {
            Some(Home::Local) => Err(CoreError::Invalid(format!(
                "{} keeps its threads on this machine; name a server with --server to send them anyway",
                workspace.name
            ))),
            _ => own
                .or_else(|| self.default_remote())
                .cloned()
                .ok_or_else(|| CoreError::Invalid("not connected to a server; use `silt auth login`".into())),
        }
    }

    /// Imported families kept on this machine until sent, which a project's
    /// new home doesn't move.
    pub(crate) async fn held_imports(&self) -> Result<HashSet<FamilyId>, CoreError> {
        Ok(self
            .store
            .imports()
            .await?
            .into_iter()
            .map(|record| record.family)
            .filter(|family| self.homes.get(family) == Some(&Home::Local))
            .collect())
    }
}

/// What follows an import: answering it, or the next of a run's sessions.
pub(crate) enum Then {
    Reply(oneshot::Sender<Response>),
    Run(ImportRun, oneshot::Sender<Response>),
}

/// An import made off the core, for the core to take in.
pub(crate) struct Imported {
    agent: &'static dyn Agent,
    candidate: ImportCandidate,
    thread: ThreadId,
    family: FamilyId,
    built: Result<Built, CoreError>,
    then: Then,
}

/// An import as it leaves the core: the ids the core chose, and what it
/// needs to make and store the family by itself.
struct Job {
    agent: &'static dyn Agent,
    candidate: ImportCandidate,
    thread: ThreadId,
    family: FamilyId,
    actor: ActorId,
    by: crate::log_hub::By,
    store: Store,
    log: crate::log_hub::LogHub,
    redactor: Redactor,
    screenshots: crate::workspaces::ScreenshotRules,
}

/// A session's family, made and stored.
struct Built {
    started: i64,
    project: String,
    clone_root: Option<PathBuf>,
    checkout_root: PathBuf,
    record: ThreadRecord,
    family: Family,
    fold: FamilyFold,
    /// How much of its log a snapshot stored covers.
    covers: Option<usize>,
    lines: usize,
    /// Secrets its side files were redacted of.
    secrets: Vec<String>,
}

/// Where a session ran, as git has it.
struct Place {
    started: i64,
    cwd: PathBuf,
    project: String,
    base: Option<silt_types::GitOid>,
    clone_root: Option<PathBuf>,
    checkout_root: PathBuf,
}

impl Job {
    /// Reads the session, makes its family and stores it, holding no side.
    /// Its family is new, and nothing else knows its ids until the core
    /// takes it in, so nothing else writes to it meanwhile.
    async fn run(self) -> Result<Built, CoreError> {
        let Self { agent, candidate, thread, family: family_id, actor, by, store, log, redactor, screenshots } = self;
        let place = {
            let candidate = candidate.clone();
            tokio::task::spawn_blocking(move || place_of(&candidate)).await??
        };
        // Imported families start at home here, so a screenshot kept names
        // this machine as capture does (ADR 0161).
        let keeping = (!screenshots.sync(&place.project, place.clone_root.as_deref()))
            .then(|| Keeping { blobs: store.blobs().clone(), machine: this_machine() });
        // Exported before anything is stored, so a session that can't be
        // leaves nothing behind and is offered again.
        let snapshot = if agent.capture() == Capture::Snapshot {
            let found = Found { id: candidate.id.clone(), transcript: candidate.transcript.clone() };
            let ran_in = place.cwd.clone();
            let lines = tokio::task::spawn_blocking(move || agent.snapshot(&found, &ran_in))
                .await?
                .map_err(|source| CoreError::Agent { doing: "export the session", source })?;
            Some(lines)
        } else {
            None
        };
        let (mut building, lines) = {
            let candidate = candidate.clone();
            let (base, cwd, checkout_root, started) = (place.base, place.cwd.clone(), place.checkout_root.clone(), place.started);
            tokio::task::spawn_blocking(move || -> Result<_, CoreError> {
                let mut building = Building::new(agent, &candidate, thread, actor, started, keeping);
                building.genesis(base)?;
                building.session_started(&candidate, &cwd, &checkout_root)?;
                let lines = building.read(&candidate, snapshot)?;
                Ok((building, lines))
            })
            .await??
        };
        let mut secrets = Vec::new();
        if building.read_files {
            for (name, path) in agent.attachments(&candidate.transcript) {
                let Ok(bytes) = tokio::fs::read(&path).await else {
                    continue;
                };
                let bytes = match String::from_utf8(bytes) {
                    Ok(text) => {
                        let (redacted, found) = redactor.replace_found(&text);
                        secrets.extend(found);
                        redacted.into_bytes()
                    }
                    Err(error) => error.into_bytes(),
                };
                let blob = store.blobs().put(&bytes).await?;
                building.stage(ConvOp::Attachment { session: building.reference.clone(), name, blob }, Vec::new())?;
            }
            building.close_open_tool()?;
        }
        store.set_family_home(family_id, Home::Local.stored()).await?;
        let record = ThreadRecord {
            id: thread,
            family: family_id,
            repo_root: place.clone_root.clone().unwrap_or_default(),
            repo: place.project.clone(),
            created_ms: place.started,
            owner: String::new(),
        };
        store.create_thread(&record).await?;
        let Building { mut family, batches, fold, .. } = building;
        for (deltas, rows) in batches {
            log.commit_new(by, family_id, &deltas, store.append_deltas_with(family_id, &deltas, &rows, None)).await?;
        }
        let covers = if family.log_len() >= crate::load::SNAPSHOT_EVERY {
            match crate::load::save_snapshot(&store, family_id, &mut family).await {
                Ok(covers) => Some(covers),
                Err(error) => {
                    tracing::warn!(%error, family = %family_id, "could not save a snapshot of the imported family");
                    None
                }
            }
        } else {
            None
        };
        Ok(Built {
            started: place.started,
            project: place.project,
            clone_root: place.clone_root,
            checkout_root: place.checkout_root,
            record,
            family,
            fold,
            covers,
            lines,
            secrets,
        })
    }
}

/// Where the session ran, and the commit it started from. A session that
/// ran in a managed checkout is a thread of the clone the checkout was made
/// from, which is given its commit.
fn place_of(candidate: &ImportCandidate) -> Result<Place, CoreError> {
    let started = candidate
        .started_ms
        .or_else(|| fs::metadata(&candidate.transcript).ok()?.modified().ok().map(system_ms))
        .unwrap_or_else(now_ms);
    let cwd = candidate.cwd.clone().unwrap_or_default();
    let repo = candidate.cwd.as_deref().filter(|cwd| cwd.is_dir()).and_then(|cwd| Repo::discover(cwd).ok());
    let project = match &repo {
        Some(repo) => repo.project()?,
        None => String::new(),
    };
    let base = match &repo {
        Some(repo) => repo.commit_at(started)?,
        None => None,
    };
    let clone = repo.as_ref().and_then(Repo::managed_source);
    if let (Some(clone), Some(repo), Some(base)) = (&clone, &repo, base)
        && let Err(error) = clone.fetch_from_checkout(repo, base)
    {
        tracing::warn!(%error, "could not fetch an imported session's commit into its clone");
    }
    let clone_root = clone.as_ref().or(repo.as_ref()).map(|repo| repo.root().to_owned());
    let checkout_root = repo.as_ref().map_or_else(|| cwd.clone(), |repo| repo.root().to_owned());
    Ok(Place { started, cwd, project, base, clone_root, checkout_root })
}

/// A new family being made of a session's records, in the batches they're
/// stored in, as recording them live would make it.
struct Building {
    agent: &'static dyn Agent,
    reference: SessionRef,
    thread: ThreadId,
    actor: ActorId,
    family: Family,
    batches: Vec<(Vec<Delta>, Vec<SearchRow>)>,
    /// Its summary's fold, as the thread listing would fold it.
    fold: FamilyFold,
    /// The time the next delta is stamped with: the last record's.
    time: i64,
    /// Whether the session's own files were read, rather than an export.
    read_files: bool,
    /// Where its computer screenshots are kept, unless its workspace syncs
    /// them.
    keeping: Option<Keeping>,
}

impl Building {
    fn new(
        agent: &'static dyn Agent,
        candidate: &ImportCandidate,
        thread: ThreadId,
        actor: ActorId,
        started: i64,
        keeping: Option<Keeping>,
    ) -> Self {
        Self {
            agent,
            reference: SessionRef { agent: agent.id().to_owned(), id: candidate.id.clone() },
            thread,
            actor,
            family: Family::new(),
            batches: vec![(Vec::new(), Vec::new())],
            fold: FamilyFold::default(),
            time: started,
            read_files: false,
            keeping,
        }
    }

    fn genesis(&mut self, base: Option<silt_types::GitOid>) -> Result<(), CoreError> {
        let deltas = import(&mut self.family, self.actor, self.thread, base.map(|commit| (commit, None)), &[], self.time)?;
        deltas.iter().for_each(|delta| self.fold.push(delta));
        self.batches[0].0.extend(deltas);
        Ok(())
    }

    fn session_started(&mut self, candidate: &ImportCandidate, cwd: &Path, checkout_root: &Path) -> Result<(), CoreError> {
        let op = ConvOp::SessionStarted {
            session: self.reference.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            checkout_root: checkout_root.to_string_lossy().into_owned(),
        };
        self.stage(op, Vec::new())?;
        self.session_dir(candidate)
    }

    fn session_dir(&mut self, candidate: &ImportCandidate) -> Result<(), CoreError> {
        if let Some(dir) = self.agent.session_dir(&candidate.transcript) {
            let op = ConvOp::SessionDir { session: self.reference.clone(), dir: dir.to_string_lossy().into_owned() };
            self.stage(op, Vec::new())?;
        }
        Ok(())
    }

    /// Everything the session's files hold, or its `snapshot`, with the
    /// times its records carry. How many records it read.
    fn read(&mut self, candidate: &ImportCandidate, snapshot: Option<Vec<String>>) -> Result<usize, CoreError> {
        if let Some(lines) = snapshot {
            return self.lines("main", lines);
        }
        let mut files = vec![("main".to_owned(), candidate.transcript.clone())];
        files.extend(
            self.agent.side_transcripts(&candidate.transcript).into_iter().map(|(name, path)| (format!("subagent:{name}"), path)),
        );
        let mut read = 0;
        for (key, path) in files {
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let (lines, _) = complete_lines_ending(&bytes);
            let lines = lines.into_iter().map(|(line, _)| line).collect();
            read += self.lines(&key, lines)?;
        }
        self.session_dir(candidate)?;
        self.read_files = true;
        Ok(read)
    }

    /// One file's records, a batch ending before each turn mark so marks
    /// follow the records they belong to.
    fn lines(&mut self, key: &str, lines: Vec<String>) -> Result<usize, CoreError> {
        let count = lines.len();
        let mut reader = self.agent.reader();
        for line in lines {
            self.time = silt_agents::record_time(&line).unwrap_or(self.time);
            let line = match &self.keeping {
                Some(keeping) => keeping.keep(&self.reference, line, self.family.log())?,
                None => line,
            };
            let ReadLine { op, texts, marks, .. } = read_line(self.agent, reader.as_mut(), &self.reference, key, line);
            self.stage(op, texts)?;
            for mark in marks {
                self.mark(turn_mark(mark))?;
            }
        }
        Ok(count)
    }

    /// Ends the turn of a session that stopped with a tool still open, so
    /// the tool doesn't go on taking the credit for later edits.
    fn close_open_tool(&mut self) -> Result<(), CoreError> {
        if self.family.open_tool(&self.reference).is_some() {
            self.mark(TurnMark::Stopped)?;
        }
        Ok(())
    }

    fn mark(&mut self, mark: TurnMark) -> Result<(), CoreError> {
        if self.family.has_turn_mark(&self.reference, &mark) {
            return Ok(());
        }
        self.stage(ConvOp::Turn { session: self.reference.clone(), mark }, Vec::new())
    }

    fn stage(&mut self, op: ConvOp, texts: Vec<(String, String)>) -> Result<(), CoreError> {
        let (family, thread) = (&mut self.family, self.thread);
        let author = agent_author(&self.reference);
        let delta = family.delta(self.actor, thread, author, self.time, family.thread_head(thread), Op::Conv(op));
        family.apply(delta.clone(), &mut HashMap::new())?;
        let (first, time_ms) = (delta.span.first(), delta.time_ms);
        let rows = texts.into_iter().map(|(kind, body)| SearchRow { thread, delta: first, kind, body, time_ms });
        if self.batches.last().is_none_or(|(deltas, _)| deltas.len() >= BATCH) {
            self.batches.push((Vec::new(), Vec::new()));
        }
        self.fold.push(&delta);
        let (deltas, batch_rows) = self.batches.last_mut().expect("pushed above");
        deltas.push(delta);
        batch_rows.extend(rows);
        Ok(())
    }
}

fn turn_mark(mark: Mark) -> TurnMark {
    match mark {
        Mark::PromptSubmitted => TurnMark::PromptSubmitted,
        Mark::ToolStarted { tool_use_id, tool } => TurnMark::ToolStarted { tool_use_id, tool },
        Mark::ToolFinished { tool_use_id } => TurnMark::ToolFinished { tool_use_id },
        Mark::Stopped => TurnMark::Stopped,
    }
}

fn system_ms(time: std::time::SystemTime) -> i64 {
    time.duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}
