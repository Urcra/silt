//! A person's memory as families (ADR 0137): each store, the memory
//! everywhere and each project's, is a thread of a reserved memory project
//! whose checkout is the store's folder. It syncs to the person's servers
//! like any private thread, and edits from any machine land in every
//! machine's folder, merged as text.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use silt_agents::memory;
use silt_types::{FamilyId, ThreadId};
use tracing::warn;

use crate::core::{Core, CoreError, Defer, now_ms};
use crate::homes::Home;

/// How often the stores are checked for a thread.
const EVERY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct MemoryThreads {
    last: Option<Instant>,
    /// The stores whose thread is adopted once its family is loaded.
    waiting: std::collections::HashSet<PathBuf>,
    /// Where in the stores the next tick starts.
    next: usize,
    /// The families the agent's side has just caught up for a memory
    /// thread to be adopted: its adoption doesn't ask again.
    caught_up: std::collections::HashSet<FamilyId>,
}

impl MemoryThreads {
    /// Whether the agent's side has just caught `family` up for its memory
    /// thread's adoption.
    pub(crate) fn is_caught_up(&self, family: FamilyId) -> bool {
        self.caught_up.contains(&family)
    }

    /// Looks at the stores again at the next tick.
    pub(crate) fn wake(&mut self) {
        self.last = None;
    }
}

impl Core {
    /// Has the stores of memory looked at again at the next tick, on the
    /// files' side, which keeps their threads.
    pub(crate) fn wake_memory_threads(&mut self) {
        self.memory_threads.wake();
        if let (Some(crate::log_hub::Side::Agent), Some(files)) = (self.side, &self.other) {
            files.send("memory threads: wake", |files| Box::pin(async move { files.memory_threads.wake() }));
        }
    }

    /// Gives each store of memory here its thread, while agents share
    /// memory: adopting the one a server lists, else making one once the
    /// server that would hold it has listed what it holds, so two machines
    /// don't each make one.
    pub(crate) async fn drive_memory_threads(&mut self) {
        if !self.resident || !memory::sharing(&self.data_dir) {
            return;
        }
        if self.memory_threads.last.is_some_and(|last| last.elapsed() < EVERY) {
            return;
        }
        self.memory_threads.last = Some(Instant::now());
        let places = self.memory_places();
        self.pulse.note("memory_stores", places.len() as u64);
        // One store's thread a tick: after a data dir moved, each of a few
        // dozen is adopted again, a second's work in all. The next tick goes
        // on from the store after, so one adopted again and again can't keep
        // the others from their turn.
        let from = self.memory_threads.next.min(places.len());
        for (at, (project, folder)) in places.iter().enumerate().skip(from).chain(places.iter().enumerate().take(from)) {
            match self.keep_memory_thread(project.as_deref(), folder, Defer::UntilLoaded).await {
                Ok(true) => {
                    self.memory_threads.next = at + 1;
                    self.memory_threads.wake();
                    return;
                }
                Ok(false) => {}
                Err(error) => warn!(%error, folder = %folder.display(), "couldn't keep this memory in a thread"),
            }
        }
        self.memory_threads.next = 0;
    }

    /// The stores of memory here: the memory everywhere, and each project's
    /// with a clone here.
    fn memory_places(&self) -> Vec<(Option<String>, PathBuf)> {
        let mut places = vec![(None, memory::everywhere_dir(&self.data_dir))];
        for (repo, clone) in &self.clones {
            if silt_types::is_personal(repo) {
                continue;
            }
            if let Some(folder) = self.project_memory_store(repo, clone) {
                places.push((Some(repo.clone()), folder));
            }
        }
        places
    }

    /// Whether it did anything for the store.
    async fn keep_memory_thread(&mut self, project: Option<&str>, folder: &Path, defer: Defer) -> Result<bool, CoreError> {
        let name = silt_types::memory_project(project);
        // The oldest thread of the project, should two machines have made
        // one each before either heard of the other's.
        let listed = self
            .threads
            .values()
            .filter(|record| record.repo == name)
            .min_by_key(|record| (record.created_ms, record.id))
            .map(|record| record.id);
        // A checkout records its folder as the file system names it: on macOS
        // a data dir under `/var` is `/private/var` there.
        let canonical = silt_os::canonicalize(folder).ok();
        let held = self
            .checkouts
            .values()
            .find(|checkout| checkout.record.path == folder || canonical.as_ref() == Some(&checkout.record.path))
            .map(|checkout| checkout.record.thread);
        match (held, listed) {
            // The folder already holds the oldest, or no thread is listed yet.
            (Some(held), Some(oldest)) if held == oldest => return Ok(false),
            (Some(_), None) => return Ok(false),
            // This machine's is the newer of two: it moves to the older one,
            // bringing what it holds, so both machines' folders converge.
            (Some(_), Some(oldest)) => return self.adopt_or_wait(project, folder, oldest, defer).await,
            (None, _) => {}
        }
        if !folder.join(".git").exists() {
            silt_git::Repo::init_memory(folder, &name)?;
        }
        match listed {
            Some(thread) => self.adopt_or_wait(project, folder, thread, defer).await,
            None if self.may_make_memory_thread(project) => {
                self.pulse.note("memory_threads_made", 1);
                self.create_thread(folder, false, true, None).await.map(|_| true)
            }
            None => Ok(false),
        }
    }

    /// Adopts `thread` in `folder`, or, when its family isn't held, does so
    /// in a turn of its own once it's loaded: the files' side doesn't wait
    /// for a load in its tick. Whether it did either now.
    async fn adopt_or_wait(
        &mut self,
        project: Option<&str>,
        folder: &Path,
        thread: ThreadId,
        defer: Defer,
    ) -> Result<bool, CoreError> {
        let family = self.threads.get(&thread).map(|record| record.family);
        // The family is caught up with its server first, on the agent's side,
        // with this side free meanwhile: that took up to 8 s right after a
        // start, which whatever a person asked of this side waited behind
        // (#766). The adoption then comes as a turn of its own.
        let catching_up = family.filter(|family| !self.memory_threads.caught_up.contains(family)).zip(self.other.clone());
        if let (Some((family, agents)), Some(crate::log_hub::Side::Files)) = (catching_up, self.side) {
            if !self.memory_threads.waiting.insert(folder.to_owned()) {
                return Ok(false);
            }
            self.pulse.note("memory_threads_catching_up", 1);
            let (project, folder, background) = (project.map(str::to_owned), folder.to_owned(), self.background.sender.clone());
            tokio::spawn(async move {
                let caught_up = agents
                    .call("memory thread: catch up", move |core| Box::pin(async move { core.catch_up(family).await }))
                    .await
                    .is_ok_and(|caught_up| caught_up.is_ok());
                let job: crate::sides::Job = Box::new(move |core| {
                    Box::pin(async move {
                        core.memory_threads.waiting.remove(&folder);
                        // A later tick tries again, as when the adoption itself failed.
                        if !caught_up {
                            warn!(folder = %folder.display(), "couldn't catch up this memory's thread to adopt it");
                            return;
                        }
                        core.memory_threads.caught_up.insert(family);
                        if let Err(error) = core.keep_memory_thread(project.as_deref(), &folder, Defer::No).await {
                            warn!(%error, folder = %folder.display(), "couldn't keep this memory in a thread");
                        }
                        core.memory_threads.caught_up.remove(&family);
                    })
                });
                let _ = background.send(crate::core::Event::JobFor { family, name: "memory thread: adopt once caught up", job });
            });
            return Ok(true);
        }
        if let Some(family) = family.filter(|family| defer == Defer::UntilLoaded && self.unheld(*family)) {
            if !self.memory_threads.waiting.insert(folder.to_owned()) {
                return Ok(false);
            }
            self.pulse.note("memory_threads_waiting_for_loads", 1);
            let (project, folder) = (project.map(str::to_owned), folder.to_owned());
            let job: crate::sides::Job = Box::new(move |core| {
                Box::pin(async move {
                    core.memory_threads.waiting.remove(&folder);
                    if let Err(error) = core.keep_memory_thread(project.as_deref(), &folder, Defer::No).await {
                        warn!(%error, folder = %folder.display(), "couldn't keep this memory in a thread");
                    }
                })
            });
            // On the background lane: what a person asks for, as a resume
            // just after the daemon starts, goes first (#766).
            let _ =
                self.background.sender.send(crate::core::Event::JobFor { family, name: "memory thread: adopt once loaded", job });
            return Ok(true);
        }
        self.pulse.note("memory_threads_adopted", 1);
        self.adopt_memory_thread(thread, folder).await.map(|()| true)
    }

    /// Whether this machine may make the store's thread: the server that
    /// would hold it has listed what it holds since the daemon started, or
    /// the store stays on this machine.
    fn may_make_memory_thread(&self, project: Option<&str>) -> bool {
        let home = match project {
            Some(project) => self.new_home(project),
            None => self.workspace_home(self.workspaces().default_workspace()),
        };
        match home {
            // Listings are the agent's side's to ask for and hear.
            Some(Home::Server(server)) if self.side == Some(crate::log_hub::Side::Files) => {
                self.told.now().listed_from.contains(&server)
            }
            Some(Home::Server(server)) => self.listed_from.contains(&server),
            Some(Home::Local) => true,
            None => self.remotes.is_empty(),
        }
    }

    /// Takes on the memory thread another machine made, in this machine's
    /// folder: its files are written there, and what the folder held that
    /// the thread hasn't is brought in, as edits the thread then records.
    async fn adopt_memory_thread(&mut self, thread: ThreadId, folder: &Path) -> Result<(), CoreError> {
        let kept = self.data_dir.join("runs").join(format!("memory-{}-{}", thread.short(), now_ms()));
        std::fs::create_dir_all(&kept)?;
        let result = async {
            for entry in std::fs::read_dir(folder)?.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if (memory::is_entry_file(&name) || name == memory::INDEX) && entry.path().is_file() {
                    std::fs::copy(entry.path(), kept.join(&name))?;
                }
            }
            self.check_out_memory(thread, folder).await?;
            memory::merge_into(&kept, folder, "here")?;
            Ok::<_, CoreError>(())
        }
        .await;
        let _ = std::fs::remove_dir_all(&kept);
        result
    }
}
