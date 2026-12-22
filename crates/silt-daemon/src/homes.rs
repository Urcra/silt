//! Where each family syncs (ADR 0032): one of the servers this machine is
//! signed in to, or this machine only.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use silt_store::ThreadRecord;
use silt_types::{DeviceId, FamilyId, ThreadId};
use silt_workspace::{Why, Workspace, WorkspaceId, Workspaces};

use crate::core::{Core, CoreError};
use crate::remote::Remote;

/// What a family's workspace follows from: one of its threads' project and
/// clone, and the workspace it was made in.
type WorkspaceKey<'a> = (Option<(&'a str, &'a Path)>, Option<&'a WorkspaceId>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Home {
    Server(String),
    Local,
}

impl Home {
    /// As the store keeps it: the server's URL, or empty for this machine.
    pub(crate) fn from_stored(text: String) -> Self {
        if text.is_empty() { Self::Local } else { Self::Server(text) }
    }

    pub(crate) fn stored(&self) -> &str {
        match self {
            Self::Server(url) => url,
            Self::Local => "",
        }
    }

    /// As people name it: the server's URL, or `local`.
    pub(crate) fn shown(&self) -> &str {
        match self {
            Self::Server(url) => url,
            Self::Local => "local",
        }
    }
}

impl Core {
    /// The server a family syncs with: its home, or the default for a
    /// family given none. `None` for this machine only, or for a home
    /// signed out of.
    pub(crate) fn remote_of(&self, family: FamilyId) -> Option<&Remote> {
        let all = self.workspaces.is_some().then(|| self.workspaces());
        let record = self.threads.values().find(|record| record.family == family);
        let workspace = all.as_ref().map(|all| self.family_workspace_in(all, family, record));
        self.remote_with(all.as_ref(), workspace.as_ref(), family, record)
    }

    /// [`Self::remote_of`] each of `families` that has one, reading the
    /// threads and the workspaces once rather than once a family: for what
    /// goes through every family, as sync does at each tick.
    pub(crate) fn remotes_of(&self, families: impl IntoIterator<Item = FamilyId>) -> HashMap<FamilyId, Remote> {
        let all = self.workspaces.is_some().then(|| self.workspaces());
        let mut records: HashMap<FamilyId, &ThreadRecord> = HashMap::new();
        for record in self.threads.values() {
            records.entry(record.family).or_insert(record);
        }
        // A family's workspace follows from its project and the workspace it
        // was made in, which many families share.
        let mut workspaces: HashMap<WorkspaceKey<'_>, Workspace> = HashMap::new();
        let mut remotes = HashMap::new();
        for family in families {
            let record = records.get(&family).copied();
            let workspace = all.as_ref().map(|all| {
                let key = (
                    record.map(|record| (record.repo.as_str(), record.repo_root.as_path())),
                    self.family_workspaces.get(&family),
                );
                &*workspaces.entry(key).or_insert_with(|| self.family_workspace_in(all, family, record))
            });
            if let Some(remote) = self.remote_with(all.as_ref(), workspace, family, record) {
                remotes.insert(family, remote.clone());
            }
        }
        remotes
    }

    /// The threads that sync with the server at `url`: [`Self::homed_at`]
    /// of every thread at once.
    pub(crate) fn homed_threads(&self, url: &str) -> std::collections::HashSet<ThreadId> {
        let remotes = self.remotes_of(self.threads.values().map(|record| record.family).collect::<BTreeSet<_>>());
        self.threads
            .values()
            .filter(|record| remotes.get(&record.family).is_some_and(|remote| remote.config.url == url))
            .map(|record| record.id)
            .collect()
    }

    /// [`Self::remote_of`] the family, given every workspace and its own when
    /// the person made any, and one of its threads.
    fn remote_with(
        &self,
        all: Option<&Workspaces>,
        workspace: Option<&Workspace>,
        family: FamilyId,
        record: Option<&ThreadRecord>,
    ) -> Option<&Remote> {
        // Whatever home it had before, a Local only workspace's family stays here (ADR 0092).
        if workspace.is_some_and(|workspace| workspace.policy.local_only) {
            return None;
        }
        let remote = match self.homes.get(&family) {
            Some(Home::Server(url)) => self.remotes.iter().find(|remote| remote.config.url == *url),
            Some(Home::Local) => None,
            None => self.default_remote(),
        }?;
        // A project an org claims syncs with its server only, whatever home
        // its family had before the claim (ADR 0172).
        if let (Some(all), Some(server)) = (all, workspace.and_then(Workspace::org_server))
            && server != remote.config.url
            && record.is_some_and(|record| all.claimants(&record.repo).next().is_some())
        {
            return None;
        }
        // Nor does a thread go to a server whose org doesn't take it.
        if let Some(record) = record
            && !self.server_takes(&remote.config.url, &record.repo)
        {
            return None;
        }
        Some(remote)
    }

    /// [`Self::remote_of`] the thread's family.
    pub(crate) fn remote_for(&self, thread: ThreadId) -> Option<&Remote> {
        self.remote_of(self.threads.get(&thread)?.family)
    }

    /// The server a thread syncs with, for what needs one.
    pub(crate) fn server_for(&self, thread: ThreadId) -> Result<Remote, CoreError> {
        if self.threads.get(&thread).is_some_and(|record| self.homes.get(&record.family) == Some(&Home::Local)) {
            return Err(CoreError::Invalid(format!("thread {} stays on this machine only", thread.short())));
        }
        self.remote_for(thread).cloned().ok_or_else(|| self.no_server(self.server_url_for(thread).as_deref()))
    }

    /// The server a thread's family is homed at, paused or not.
    pub(crate) fn server_url_for(&self, thread: ThreadId) -> Option<String> {
        match self.homes.get(&self.threads.get(&thread)?.family) {
            Some(Home::Server(url)) => Some(url.clone()),
            Some(Home::Local) => None,
            None => self.default_server.clone(),
        }
    }

    /// Takes in the sign-ins as they are on disk: who to talk to, who's
    /// paused, and the default (ADR 0237).
    pub(crate) fn load_servers(&mut self) {
        let servers = crate::remote::Servers::load(&self.data_dir);
        self.remotes = servers.live;
        self.paused = servers.paused;
        self.default_server = servers.default;
    }

    /// Whether this machine is signed in to `url`, paused or not.
    pub(crate) fn signed_in_to(&self, url: &str) -> bool {
        self.remotes.iter().any(|remote| remote.config.url == url) || self.paused_at(url).is_some()
    }

    /// The sign-in to `url` when it's paused.
    pub(crate) fn paused_at(&self, url: &str) -> Option<&crate::remote::RemoteConfig> {
        self.paused.iter().find(|paused| paused.url == url)
    }

    /// Why there's no server to ask: `url` paused, or no sign-in.
    pub(crate) fn no_server(&self, url: Option<&str>) -> CoreError {
        match url {
            Some(url) if self.paused_at(url).is_some() => CoreError::Invalid(format!(
                "{url} is paused; resume it in Settings › Devices and sync, or with `silt auth resume`"
            )),
            _ => CoreError::Invalid("not connected to a server; use `silt auth login`".into()),
        }
    }

    /// Whether the thread syncs with the server at `url`.
    pub(crate) fn homed_at(&self, thread: ThreadId, url: &str) -> bool {
        self.remote_for(thread).is_some_and(|remote| remote.config.url == url)
    }

    /// The first server signed in to, where new projects' threads go; none
    /// while it's paused, rather than the next one.
    pub(crate) fn default_remote(&self) -> Option<&Remote> {
        let default = self.default_server.as_deref()?;
        self.remotes.iter().find(|remote| remote.config.url == default)
    }

    /// The server what belongs to no thread is asked of: the one the request
    /// names with `Request::OnServer`, or the default.
    pub(crate) fn asked_remote(&self) -> Option<&Remote> {
        match &self.asked_server {
            Some(url) => self.remotes.iter().find(|remote| remote.config.url == *url),
            None => self.default_remote(),
        }
    }

    /// The servers what belongs to no thread and spans them, such as the
    /// inbox, is read from: the one the request names, or all of them.
    pub(crate) fn asked_remotes(&self) -> Result<Vec<Remote>, CoreError> {
        let remotes: Vec<Remote> = match &self.asked_server {
            Some(_) => self.asked_remote().into_iter().cloned().collect(),
            None => self.remotes.clone(),
        };
        if remotes.is_empty() {
            return Err(self.no_server(self.asked_server.as_deref().or(self.default_server.as_deref())));
        }
        Ok(remotes)
    }

    /// This machine's user on the thread's server; empty without one.
    pub(crate) fn own_user(&self, thread: ThreadId) -> String {
        self.remote_for(thread).map(|remote| remote.config.user.clone()).unwrap_or_default()
    }

    /// This machine's user on the family's server; empty without one.
    pub(crate) fn own_user_in(&self, family: FamilyId) -> String {
        self.remote_of(family).map(|remote| remote.config.user.clone()).unwrap_or_default()
    }

    /// This machine as a device of the thread's server.
    pub(crate) fn device_for(&self, thread: ThreadId) -> Option<DeviceId> {
        self.remote_for(thread).map(|remote| remote.config.device)
    }

    /// Where a new family of the project `repo` goes: the project's home,
    /// unless its workspace locks it, else its workspace's server (ADR 0065).
    /// `None` before any workspace or sign-in, so the family syncs with the
    /// first server signed in to later.
    /// A project an org claims goes to its server or stays here (ADR 0172).
    pub(crate) fn new_home(&self, repo: &str) -> Option<Home> {
        let (workspace, why) = self.project_workspace(repo, None);
        let locked = self.effective_policy(&workspace).keeps_home();
        let claimed = matches!(why, Why::Claim(_));
        self.project_homes
            .get(repo)
            .filter(|_| !locked)
            .filter(|home| !claimed || self.workspace_home(&workspace).as_ref() == Some(*home) || **home == Home::Local)
            .cloned()
            .or_else(|| self.workspace_home(&workspace))
    }

    /// [`Self::new_home`] for a family started in `clone`: this machine
    /// only for a repository without a remote, which no other machine can
    /// clone from, unless its project was given a home (ADR 0053).
    pub(crate) fn new_home_in(&self, clone: &silt_git::Repo, project: &str) -> Result<Option<Home>, CoreError> {
        // A project's memory goes where the project does, and the memory
        // everywhere where chats do (ADR 0137).
        match silt_types::remembered(project) {
            Some(Some(remembered)) => return Ok(self.new_home(remembered)),
            Some(None) => {
                let workspace = self.workspaces().default_workspace().clone();
                return Ok(self.workspace_home(&workspace));
            }
            None => {}
        }
        // A chat follows its person to its workspace's server, as every
        // machine can make its folder (ADR 0059, ADR 0065).
        if silt_types::is_chat(project) {
            let id = self.new_family_workspace(clone, project);
            if let Some(workspace) = self.workspaces().get(&id) {
                return Ok(self.workspace_home(workspace));
            }
        }
        if !silt_types::is_chat(project) && !self.project_homes.contains_key(project) && clone.remote_url("origin")?.is_none() {
            return Ok(Some(Home::Local));
        }
        Ok(self.new_home(project))
    }

    /// The server a project's new threads sync with, for what needs one.
    pub(crate) fn server_for_project(&self, repo: &str) -> Result<Remote, CoreError> {
        match self.new_home(repo) {
            Some(Home::Server(url)) => {
                return self
                    .remotes
                    .iter()
                    .find(|remote| remote.config.url == url)
                    .cloned()
                    .ok_or_else(|| self.no_server(Some(&url)));
            }
            Some(Home::Local) => return Err(CoreError::Invalid(format!("project {repo} stays on this machine only"))),
            None => None,
        }
        .ok_or_else(|| self.no_server(None))
    }

    /// Sets where the project's new threads go: a server signed in to, or
    /// `local` for this machine only. Its threads kept on this machine move
    /// to a new server home, and from then on sync there; threads already
    /// on a server stay where they are, as others may hold them there.
    pub(crate) async fn set_project_home(&mut self, repo: &str, home: &str) -> Result<String, CoreError> {
        let (workspace, why) = self.project_workspace(repo, None);
        self.rules(&workspace).check_home().map_err(|refusal| CoreError::Invalid(refusal.to_string()))?;
        let home = if home == "local" {
            Home::Local
        } else {
            let url = home.trim_end_matches('/');
            if let (Why::Claim(claim), Some(server)) = (&why, workspace.org_server())
                && server != url
            {
                return Err(CoreError::Invalid(format!(
                    "{repo} is claimed by {server} ({claim}), so its threads sync there or stay on this machine"
                )));
            }
            if !self.signed_in_to(url) {
                return Err(CoreError::Invalid(format!("not signed in to {url}; run `silt auth login --server {url}` first")));
            }
            Home::Server(url.to_owned())
        };
        self.store.set_project_home(repo, home.stored()).await?;
        self.project_homes.insert(repo.to_owned(), home.clone());
        let held = self.held_imports().await?;
        let families: BTreeSet<FamilyId> = self
            .threads
            .values()
            .filter(|record| record.repo == repo && !held.contains(&record.family))
            .map(|record| record.family)
            .collect();
        let mut moved = 0;
        let mut staying = BTreeSet::new();
        for family in families {
            match (&home, self.homes.get(&family)) {
                (Home::Server(_), Some(Home::Local)) => {
                    self.set_home(family, home.clone()).await?;
                    moved += self.threads.values().filter(|record| record.family == family).count();
                }
                _ => {
                    if let Some(remote) = self.remote_of(family) {
                        staying.insert(remote.config.url.clone());
                    }
                }
            }
        }
        self.drive_sync();
        self.announce(crate::protocol::BusEvent::Threads);
        let mut said = match &home {
            Home::Local => format!("new threads of {repo} stay on this machine only"),
            Home::Server(url) => format!("new threads of {repo} sync with {url}"),
        };
        if moved > 0 {
            said.push_str(&format!("; {moved} threads kept on this machine now sync there too"));
        }
        if !staying.is_empty() {
            let servers: Vec<String> = staying.into_iter().collect();
            said.push_str(&format!("; its threads already on {} stay there", servers.join(" and ")));
        }
        Ok(said)
    }

    /// Gives a family a home, unless it has one.
    pub(crate) async fn settle_home(&mut self, family: FamilyId, home: Home) -> Result<(), CoreError> {
        if self.homes.contains_key(&family) {
            return Ok(());
        }
        self.set_home(family, home).await
    }

    pub(crate) async fn set_home(&mut self, family: FamilyId, home: Home) -> Result<(), CoreError> {
        self.store.set_family_home(family, home.stored()).await?;
        self.homes.insert(family, home);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use silt_store::Store;
    use silt_types::ActorId;
    use tokio::sync::mpsc;

    use super::*;
    use crate::remote::RemoteConfig;

    fn signed_in(url: &str) -> Remote {
        let config = RemoteConfig {
            url: url.to_owned(),
            token: String::new(),
            device: DeviceId(1),
            name: String::new(),
            user: String::new(),
            paused_ms: None,
        };
        Remote::new(config)
    }

    #[tokio::test]
    async fn every_familys_server_is_the_one_it_has_alone() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = mpsc::unbounded_channel();
        let mut core = Core::load(store, ActorId(1), data.path(), events).await.expect("loads");
        core.remotes = vec![signed_in("https://a.example"), signed_in("https://b.example")];
        core.default_server = Some("https://a.example".into());
        for (thread, family) in [(1, 1), (2, 1), (3, 2), (4, 3)] {
            let record = ThreadRecord {
                id: ThreadId(thread),
                family: FamilyId(family),
                repo_root: Default::default(),
                repo: "example.com/repo".into(),
                created_ms: 1,
                owner: String::new(),
            };
            core.threads.insert(record.id, record);
        }
        core.homes.insert(FamilyId(2), Home::Server("https://b.example".into()));
        core.homes.insert(FamilyId(3), Home::Local);
        // Homed by a listing before any of its threads are here.
        core.homes.insert(FamilyId(4), Home::Server("https://b.example".into()));
        let families = [1, 2, 3, 4, 5].map(FamilyId);
        let all = core.remotes_of(families);
        for family in families {
            let url = |remote: &Remote| remote.config.url.clone();
            assert_eq!(all.get(&family).map(url), core.remote_of(family).map(url), "{family}");
        }
        assert_eq!(all[&FamilyId(4)].config.url, "https://b.example", "a family heard of only now has its server");
        assert!(all.contains_key(&FamilyId(5)), "and one with no home yet the first");
        assert!(!all.contains_key(&FamilyId(3)));
        let homed = core.homed_threads("https://b.example");
        assert_eq!(homed, [ThreadId(3)].into_iter().collect());
    }

    #[tokio::test]
    async fn a_paused_default_keeps_new_threads_from_another_server() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = mpsc::unbounded_channel();
        let mut core = Core::load(store, ActorId(1), data.path(), events).await.expect("loads");
        for url in ["https://a.example", "https://b.example"] {
            crate::remote::keep_sign_in(data.path(), &signed_in(url).config).expect("signs in");
        }
        crate::remote::set_paused(data.path(), "https://a.example", Some(5)).expect("pauses");
        core.load_servers();
        assert_eq!(core.remotes.iter().map(|remote| remote.config.url.as_str()).collect::<Vec<_>>(), ["https://b.example"]);
        assert!(core.signed_in_to("https://a.example"), "a paused server is still signed in to");
        assert!(core.default_remote().is_none(), "the default is paused, not replaced by the next");
        assert!(core.remote_of(FamilyId(1)).is_none(), "a family with no home yet waits for it");
        core.homes.insert(FamilyId(2), Home::Server("https://b.example".into()));
        assert_eq!(core.remote_of(FamilyId(2)).map(|remote| remote.config.url.as_str()), Some("https://b.example"));
        core.threads.insert(
            ThreadId(1),
            ThreadRecord {
                id: ThreadId(1),
                family: FamilyId(1),
                repo_root: Default::default(),
                repo: "example.com/repo".into(),
                created_ms: 1,
                owner: String::new(),
            },
        );
        let why = core.server_for(ThreadId(1)).map(|_| ()).expect_err("its server is paused").to_string();
        assert!(why.contains("https://a.example is paused"), "{why}");

        crate::remote::set_paused(data.path(), "https://a.example", None).expect("resumes");
        core.load_servers();
        assert_eq!(core.remote_of(FamilyId(1)).map(|remote| remote.config.url.as_str()), Some("https://a.example"));
    }
}
