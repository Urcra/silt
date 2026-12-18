//! Workspaces on this machine (ADR 0065): which one a project and a family
//! are in, the server that decides their home, and the rules for the agents
//! started in them.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use silt_proto::view::RecordLimitView;
use silt_store::{CheckoutId, ThreadRecord};
use silt_types::FamilyId;
use silt_workspace::{
    InvalidWorkspaces, MatchRule, OrgPolicy, Policy, ProjectSettings, ProjectsSettings, RecordLimit, Rules, SandboxChoice,
    ServerBinding, Source, Why, Workspace, WorkspaceId, Workspaces, check_record_limit, record_limit,
};

use crate::core::{Core, CoreError};
use crate::homes::Home;
use crate::protocol::{BackendView, Preset, WorkspaceProject, WorkspaceView, WorkspacesView};

const FILE: &str = "workspaces.json";

/// The workspaces kept in `data_dir`; `None` when the person never made one,
/// so the one Default workspace follows the default sign-in.
pub fn load(data_dir: &Path) -> Option<Workspaces> {
    let bytes = std::fs::read(data_dir.join(FILE)).ok()?;
    match serde_json::from_slice::<Workspaces>(&bytes).map(tidied) {
        Ok(workspaces) if workspaces.validate().is_ok() => Some(workspaces),
        Ok(workspaces) => {
            tracing::warn!(error = %workspaces.validate().unwrap_err(), "ignoring {FILE}");
            None
        }
        Err(error) => {
            tracing::warn!(%error, "ignoring {FILE}");
            None
        }
    }
}

/// Whether `data_dir` has a workspaces file [`load`] ignores, which nothing
/// overwrites so the person can fix it.
pub(crate) fn unreadable(data_dir: &Path) -> bool {
    data_dir.join(FILE).exists() && load(data_dir).is_none()
}

fn limit_view(workspace: &Workspace, project: Option<&ProjectSettings>) -> RecordLimitView {
    RecordLimitView {
        workspace: workspace.id.to_string(),
        workspace_mib: workspace.defaults.record_limit_mib,
        project_mib: project.and_then(|project| project.record_limit_mib),
        effective_mib: u32::try_from(record_limit(Some(workspace), project).bytes() >> 20).unwrap_or(u32::MAX),
        default_mib: RecordLimit::DEFAULT_MIB,
    }
}

const PROJECTS_FILE: &str = "projects.json";

/// Each project's settings on this machine, kept in `data_dir`.
pub(crate) fn load_project_settings(data_dir: &Path) -> ProjectsSettings {
    let Ok(bytes) = std::fs::read(data_dir.join(PROJECTS_FILE)) else {
        return ProjectsSettings::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        tracing::warn!(%error, "ignoring {PROJECTS_FILE}");
        ProjectsSettings::new()
    })
}

fn save_project_settings(data_dir: &Path, settings: &ProjectsSettings) -> Result<(), CoreError> {
    let bytes = serde_json::to_vec_pretty(settings).map_err(std::io::Error::other)?;
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join(PROJECTS_FILE);
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(partial, path)?;
    Ok(())
}

fn tidied(mut workspaces: Workspaces) -> Workspaces {
    workspaces.tidy();
    for dropped in workspaces.drop_refused_folders() {
        tracing::warn!(%dropped, "leaving out a folder of {FILE}");
    }
    workspaces
}

pub(crate) fn save(data_dir: &Path, workspaces: &Workspaces) -> Result<(), CoreError> {
    workspaces.validate().map_err(invalid)?;
    let bytes = serde_json::to_vec_pretty(workspaces).map_err(std::io::Error::other)?;
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join(FILE);
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(partial, path)?;
    Ok(())
}

fn invalid(error: InvalidWorkspaces) -> CoreError {
    CoreError::Invalid(error.to_string())
}

/// A folder rule as the person wrote it, absolute and `/`-separated, with
/// `~` for their home.
pub fn folder_rule(folder: &str) -> Result<MatchRule, CoreError> {
    let expanded = match folder.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = silt_os::home_dir().ok_or_else(|| CoreError::Invalid("no home folder to expand ~ in".into()))?;
            format!("{}{rest}", home.to_string_lossy().trim_end_matches('/'))
        }
        _ => folder.to_owned(),
    };
    if !Path::new(&expanded).is_absolute() && !expanded.starts_with('/') {
        return Err(CoreError::Invalid(format!("the folder {folder} must be absolute or start with ~")));
    }
    Ok(MatchRule::folder(&expanded.replace('\\', "/")))
}

/// Why a project is in its workspace, as the Projects page says it.
pub(crate) fn why_text(why: &Why) -> String {
    match why {
        Why::Chosen => "set by you".into(),
        Why::Claim(pattern) => format!("its org claims {pattern}"),
        Why::Rule(MatchRule::Remote(pattern) | MatchRule::Folder(pattern)) => format!("by rule {pattern}"),
        Why::Default => "matched nothing".into(),
    }
}

/// The source of a policy not fetched yet, before its org's name is known.
fn not_fetched(server: &str) -> Source {
    Source::Org { org: "the org".into(), server: server.to_owned() }
}

/// The org policies that apply in `workspace`: its server's, then those of
/// the other servers claiming its project (ADR 0172). `Err` for one this
/// machine hasn't fetched yet.
fn orgs_of<'a>(workspace: &Workspace, kept: &'a HashMap<String, OrgPolicy>) -> Vec<Result<&'a OrgPolicy, Source>> {
    workspace
        .server
        .iter()
        .map(|binding| binding.url.as_str())
        .chain(workspace.also_claimed_by.iter().map(String::as_str))
        .map(|url| kept.get(url).ok_or_else(|| not_fetched(url)))
        .collect()
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// What decides whether a new family's computer screenshots sync, taken
/// from the core so an import can decide off it, once it knows the project.
pub(crate) struct ScreenshotRules {
    all: Workspaces,
    clones: HashMap<String, PathBuf>,
    chosen: HashMap<String, WorkspaceId>,
    orgs: HashMap<String, OrgPolicy>,
}

impl ScreenshotRules {
    /// Whether the workspace of `project`, cloned at `clone`, syncs them,
    /// as [`Core::family_workspace`] places a family new to it.
    pub(crate) fn sync(&self, project: &str, clone: Option<&Path>) -> bool {
        let clone = clone.map(slashed).or_else(|| self.clones.get(project).map(|path| slashed(path)));
        let workspace = self.all.resolve(project, clone.as_deref(), self.chosen.get(project)).to_workspace();
        let rules = Rules { workspace: &workspace.name, local: &workspace.policy, orgs: orgs_of(&workspace, &self.orgs) };
        silt_workspace::ComputerRules::of(&rules.effective()).sync_screenshots
    }
}

impl Core {
    pub(crate) fn screenshot_rules(&self) -> ScreenshotRules {
        ScreenshotRules {
            all: self.workspaces(),
            clones: self.clones.clone(),
            chosen: self.project_workspaces.clone(),
            orgs: self.org_policies.clone(),
        }
    }

    /// Every workspace: those the person made, or the one Default with the
    /// default sign-in.
    pub(crate) fn workspaces(&self) -> Workspaces {
        self.workspaces.clone().unwrap_or_else(|| {
            Workspaces::single(self.default_remote().map(|remote| ServerBinding { url: remote.config.url.clone() }))
        })
    }

    /// The workspace of `repo`, cloned at `clone` if it is here.
    pub(crate) fn project_workspace(&self, repo: &str, clone: Option<&Path>) -> (Workspace, Why) {
        self.project_workspace_in(&self.workspaces(), repo, clone)
    }

    fn project_workspace_in(&self, all: &Workspaces, repo: &str, clone: Option<&Path>) -> (Workspace, Why) {
        let clone = clone.map(slashed).or_else(|| self.clones.get(repo).map(|path| slashed(path)));
        let resolved = all.resolve(repo, clone.as_deref(), self.project_workspaces.get(repo));
        (resolved.to_workspace(), resolved.why)
    }

    /// The workspace a family was made in, or for one from before
    /// workspaces, its project's. A project an org claims is in the org's,
    /// wherever its families were made (ADR 0172).
    pub(crate) fn family_workspace(&self, family: FamilyId) -> Workspace {
        let record = self.threads.values().find(|record| record.family == family);
        self.family_workspace_in(&self.workspaces(), family, record)
    }

    /// [`Self::family_workspace`] of every workspace `all`, `record` being
    /// one of the family's threads.
    pub(crate) fn family_workspace_in(&self, all: &Workspaces, family: FamilyId, record: Option<&ThreadRecord>) -> Workspace {
        if let Some(record) = record {
            let resolved = all.resolve(&record.repo, None, None);
            if matches!(resolved.why, Why::Claim(_)) {
                return resolved.to_workspace();
            }
        }
        if let Some(workspace) = self.family_workspaces.get(&family).and_then(|id| all.get(id)) {
            return workspace.clone();
        }
        match record {
            Some(record) => self.project_workspace_in(all, &record.repo, Some(&record.repo_root)).0,
            None => all.default_workspace().clone(),
        }
    }

    /// The workspace a new family started in `repo` is made in: a chat's
    /// own, else its project's.
    pub(crate) fn new_family_workspace(&self, repo: &silt_git::Repo, project: &str) -> WorkspaceId {
        let all = self.workspaces();
        if repo.is_chat()
            && let Some(id) = repo.chat_workspace().and_then(|id| WorkspaceId::new(id).ok())
            && all.get(&id).is_some()
        {
            return id;
        }
        self.project_workspace(project, Some(repo.root())).0.id
    }

    pub(crate) async fn pin_workspace(&mut self, family: FamilyId, workspace: &WorkspaceId) -> Result<(), CoreError> {
        self.store.set_family_workspace(family, workspace.as_str()).await?;
        self.family_workspaces.insert(family, workspace.clone());
        Ok(())
    }

    /// Where a new family of a project in `workspace` syncs.
    pub(crate) fn workspace_home(&self, workspace: &Workspace) -> Option<Home> {
        if self.workspaces.is_none() {
            // As before workspaces: the default server, or the first signed in to.
            return self.default_remote().map(|remote| Home::Server(remote.config.url.clone()));
        }
        Some(match &workspace.server {
            Some(binding) => Home::Server(binding.url.clone()),
            None => Home::Local,
        })
    }

    /// The org policy of `workspace`'s server: a server is one org
    /// (ADR 0172). `Err` until this machine has fetched it.
    fn org_policy(&self, workspace: &Workspace) -> Option<Result<&OrgPolicy, Source>> {
        let binding = workspace.server.as_ref()?;
        Some(self.org_policies.get(&binding.url).ok_or_else(|| not_fetched(&binding.url)))
    }

    /// The rules of `workspace`: its own and its orgs'.
    pub(crate) fn rules<'a>(&'a self, workspace: &'a Workspace) -> Rules<'a> {
        Rules { workspace: &workspace.name, local: &workspace.policy, orgs: orgs_of(workspace, &self.org_policies) }
    }

    /// The rules in effect for the agent of a thread's family.
    pub(crate) fn effective_policy(&self, workspace: &Workspace) -> Policy {
        self.rules(workspace).effective()
    }

    pub(crate) fn workspaces_view(&self) -> WorkspacesView {
        let all = self.workspaces();
        let leaving = crate::leave::pending(&self.data_dir);
        let mut projects: BTreeSet<String> = self.clones.keys().cloned().collect();
        projects.extend(self.threads.values().map(|record| record.repo.clone()).filter(|repo| !repo.is_empty()));
        let placed: Vec<(String, Workspace, Why)> = projects
            .into_iter()
            .map(|repo| {
                let (workspace, why) = self.project_workspace(&repo, None);
                (repo, workspace, why)
            })
            .collect();
        WorkspacesView {
            default: all.default.clone(),
            saved: self.workspaces.is_some(),
            workspaces: all
                .workspaces
                .iter()
                .map(|workspace| {
                    let rules = self.rules(workspace);
                    WorkspaceView {
                        workspace: workspace.clone(),
                        org_policy: rules.orgs.first().and_then(|org| org.as_ref().ok().map(|org| (*org).clone())),
                        waiting_for_policy: rules.orgs.iter().any(Result::is_err),
                        leave_pending: workspace
                            .left
                            .as_ref()
                            .is_some_and(|left| leaving.iter().any(|leave| leave.config.url == left.server)),
                        effective: rules.effective(),
                        projects: placed
                            .iter()
                            .filter(|(_, placed, _)| placed.id == workspace.id)
                            .map(|(repo, _, why)| WorkspaceProject { repo: repo.clone(), why: why.clone() })
                            .collect(),
                    }
                })
                .collect(),
            backends: silt_workspace::Backend::ALL
                .into_iter()
                .map(|backend| BackendView { backend, unavailable: crate::sandbox::unavailable(backend).map(str::to_owned) })
                .collect(),
        }
    }

    pub(crate) fn credentials_view(&self) -> crate::protocol::CredentialsView {
        let gateway = crate::credentials::load(&self.data_dir)
            .into_iter()
            .filter(|stored| stored.plugin.is_none())
            .map(|stored| crate::protocol::GatewayCredentialView {
                from: crate::handed::source_text(&stored.source),
                name: stored.name,
                workspace: stored.workspace,
                host: stored.host,
                path: stored.path,
                header: stored.header,
                placeholder: stored.placeholder,
            })
            .collect();
        let all = crate::handed::load(&self.data_dir);
        let workspaces = self.workspaces();
        let (mut handed, mut expected) = (Vec::new(), Vec::new());
        for workspace in &workspaces.workspaces {
            let reach = silt_workspace::Reach::of(&self.effective_policy(workspace));
            let (views, missing) = crate::handed::shown(&all, workspace.id.as_str(), &reach);
            handed.extend(views);
            expected.extend(missing);
        }
        handed.extend(
            all.iter()
                .filter(|stored| !workspaces.workspaces.iter().any(|workspace| workspace.id.as_str() == stored.workspace))
                .map(|stored| {
                    let mut view =
                        crate::handed::shown(std::slice::from_ref(stored), &stored.workspace, &silt_workspace::Reach::default())
                            .0
                            .remove(0);
                    view.refused = Some(format!("there's no workspace {}", stored.workspace));
                    view
                }),
        );
        crate::protocol::CredentialsView { gateway, handed, expected }
    }

    /// Replaces the workspaces with `workspaces`, checked first.
    pub(crate) fn set_workspaces(&mut self, workspaces: Workspaces) -> Result<(), CoreError> {
        let workspaces = tidied(workspaces).keeping_org_parts(&self.workspaces()).map_err(invalid)?;
        for workspace in workspaces.workspaces.iter().filter(|workspace| workspace.policy.local_only) {
            let syncing = self.family_workspaces.iter().filter(|(_, id)| **id == workspace.id).find_map(|(family, _)| match self
                .homes
                .get(family)
            {
                Some(Home::Server(url)) => Some(url.clone()),
                _ => None,
            });
            if let Some(url) = syncing {
                return Err(CoreError::Invalid(format!(
                    "{} has threads that sync with {url}; a Local only workspace keeps everything on this machine, so make a new one for them",
                    workspace.name
                )));
            }
        }
        for workspace in &workspaces.workspaces {
            if let Some(binding) = &workspace.server
                && !self.remotes.iter().any(|remote| remote.config.url == binding.url)
            {
                return Err(CoreError::Invalid(format!(
                    "not signed in to {url}; run `silt auth login --server {url}` first",
                    url = binding.url
                )));
            }
        }
        save(&self.data_dir, &workspaces)?;
        self.workspaces = Some(workspaces);
        // The daemon's other side reads them again.
        self.store.records_changed();
        self.share_workspace_homes();
        // Fetches a newly bound org's policy now rather than with the next listing.
        self.last_listings.clear();
        self.drive_sync();
        self.announce(crate::protocol::BusEvent::Threads);
        Ok(())
    }

    /// Puts `repo` in `workspace`, or back under the rules with `None`.
    /// Refused when its threads on a server would end up in a workspace with
    /// another one.
    pub(crate) async fn assign_project(&mut self, repo: &str, workspace: Option<WorkspaceId>) -> Result<String, CoreError> {
        let all = self.workspaces();
        if let Some((claimant, claim)) = all.claimants(repo).next()
            && workspace.as_ref().is_some_and(|id| *id != claimant.id)
        {
            return Err(CoreError::Invalid(format!(
                "{repo} is claimed by {}'s server ({claim}), so it stays in that workspace",
                claimant.name
            )));
        }
        let target = match &workspace {
            Some(id) => all.get(id).cloned().ok_or_else(|| CoreError::Invalid(format!("no workspace {id}")))?,
            None => {
                let rules_only = all.resolve(repo, self.clones.get(repo).map(|path| slashed(path)).as_deref(), None);
                rules_only.workspace.clone()
            }
        };
        let families: BTreeSet<FamilyId> =
            self.threads.values().filter(|record| record.repo == repo).map(|record| record.family).collect();
        let servers: BTreeSet<String> = families
            .iter()
            .filter_map(|family| match self.homes.get(family) {
                Some(Home::Server(url)) => Some(url.clone()),
                Some(Home::Local) => None,
                None => self.default_remote().map(|remote| remote.config.url.clone()),
            })
            .collect();
        let servers: Vec<String> = servers.into_iter().collect();
        silt_workspace::check_move(repo, &servers, &target.name, target.server.as_ref().map(|binding| binding.url.as_str()))
            .map_err(|refusal| CoreError::Invalid(refusal.to_string()))?;
        self.store.set_project_workspace(repo, workspace.as_ref().map(WorkspaceId::as_str)).await?;
        match &workspace {
            Some(id) => self.project_workspaces.insert(repo.to_owned(), id.clone()),
            None => self.project_workspaces.remove(repo),
        };
        let home = self.workspace_home(&target);
        for family in families {
            self.pin_workspace(family, &target.id).await?;
            if let (Some(home @ Home::Server(_)), Some(Home::Local)) = (&home, self.homes.get(&family)) {
                self.set_home(family, home.clone()).await?;
            }
        }
        self.share_workspace_homes();
        self.drive_sync();
        self.announce(crate::protocol::BusEvent::Threads);
        Ok(format!("{repo} is in {}", target.name))
    }

    /// Tells the agent adapters which agent homes each workspace's folders
    /// use, so sessions there are found where their agent keeps them: those
    /// its variables set, and its default accounts' (ADR 0230). Every
    /// account's home is shared too, wherever it's used.
    pub(crate) fn share_workspace_homes(&self) {
        let all = self.workspaces();
        let accounts = self.accounts().unwrap_or_default();
        let account_homes = |workspace: &Workspace| -> Vec<(String, PathBuf)> {
            workspace
                .defaults
                .accounts
                .iter()
                .filter_map(|(key, name)| {
                    let account = accounts.get(&key.agent(), name)?;
                    let agent = crate::accounts::adapter(key)?;
                    Some(agent.account_env(&crate::accounts::home(&self.data_dir, account)))
                })
                .flatten()
                .map(|(variable, home)| (variable.to_owned(), home))
                .collect()
        };
        let homes_of = |workspace: &Workspace| -> Vec<(String, PathBuf)> {
            workspace
                .env
                .iter()
                .filter(|(name, _)| silt_agents::HOME_VARIABLES.contains(&name.as_str()) && name.as_str() != "HOME")
                .map(|(name, value)| (name.clone(), PathBuf::from(value)))
                .chain(account_homes(workspace))
                .collect()
        };
        silt_agents::set_account_homes(
            accounts
                .accounts
                .iter()
                .filter_map(|account| {
                    let agent = crate::accounts::adapter(&account.agent)?;
                    Some(agent.account_env(&crate::accounts::home(&self.data_dir, account)))
                })
                .flatten()
                .map(|(variable, home)| (variable.to_owned(), home))
                .collect(),
        );
        let mut homes = Vec::new();
        for workspace in &all.workspaces {
            for rule in &workspace.rules {
                if let MatchRule::Folder(folder) = rule {
                    homes.extend(homes_of(workspace).into_iter().map(|(name, home)| (PathBuf::from(folder), name, home)));
                }
            }
        }
        for (repo, path) in &self.clones {
            let (workspace, _) = self.project_workspace(repo, Some(path));
            homes.extend(homes_of(&workspace).into_iter().map(|(name, home)| (path.clone(), name, home)));
        }
        silt_agents::set_workspace_homes(homes);
    }

    /// Keeps the org policy and claims `server` answered with, and its
    /// org's workspace, made at the first fetch (ADR 0172).
    pub(crate) async fn org_policy_fetched(
        &mut self,
        server: &str,
        org: String,
        policy: Policy,
        claims: Vec<String>,
        defaults: silt_workspace::Defaults,
    ) {
        self.keep_org_workspace(server, &org, claims, defaults);
        if self.org_policies.get(server).is_some_and(|kept| kept.org == org && kept.policy == policy) {
            return;
        }
        let json = serde_json::to_string(&policy).unwrap_or_else(|_| "{}".into());
        if let Err(error) = self.store.set_org_policy(server, &org, &json, crate::core::now_ms()).await {
            tracing::warn!(%error, "could not keep an org's policy");
            return;
        }
        self.org_policies.insert(server.to_owned(), OrgPolicy { org, server: server.to_owned(), policy });
        // The daemon's other side reads them again from the store.
        self.store.records_changed();
        self.announce(crate::protocol::BusEvent::Threads);
        self.install_org_plugins();
    }

    /// Keeps what `server`'s org takes, for both sides of the daemon and
    /// after a restart (ADR 0172).
    pub(crate) async fn org_sync_fetched(&mut self, server: &str, sync: silt_proto::OrgSync, claims: Vec<String>) {
        let kept = (sync, claims);
        if self.org_syncs.get(server) == Some(&kept) {
            return;
        }
        let json = serde_json::to_string(&kept).unwrap_or_default();
        if let Err(error) = self.store.set_org_sync(server, &json).await {
            tracing::warn!(%error, "could not keep what an org takes");
        }
        self.org_syncs.insert(server.to_owned(), kept);
        self.store.records_changed();
        self.drive_sync();
    }

    /// Makes or updates `server`'s org workspace. Saved workspaces are
    /// made from the ones this machine had until now.
    fn keep_org_workspace(&mut self, server: &str, org: &str, claims: Vec<String>, defaults: silt_workspace::Defaults) {
        if self.workspaces.is_none() && unreadable(&self.data_dir) {
            tracing::warn!("{FILE} doesn't read, so {server}'s org gets no workspace until it's fixed");
            return;
        }
        let mut all = self.workspaces();
        if !all.keep_org(server, org, claims, defaults) {
            return;
        }
        if let Err(error) = save(&self.data_dir, &all) {
            tracing::warn!(%error, "could not keep an org's workspace");
            return;
        }
        self.workspaces = Some(all);
        self.store.records_changed();
        self.share_workspace_homes();
        self.announce(crate::protocol::BusEvent::Threads);
    }

    /// Installs, in the background, the plugins orgs' policies name for
    /// their workspaces and this machine lacks at the commit named, on and
    /// locked in those workspaces (ADR 0104). Built offline in a sandbox,
    /// as any plugin from git is.
    pub(crate) fn install_org_plugins(&self) {
        let mut wanted: Vec<(String, silt_workspace::OrgPlugin, Vec<String>)> = Vec::new();
        for workspace in &self.workspaces().workspaces {
            let Some(Ok(policy)) = self.org_policy(workspace) else { continue };
            let org = policy.org.clone();
            for plugin in &policy.policy.plugins.install {
                match wanted.iter_mut().find(|(by, kept, _)| *by == org && kept == plugin) {
                    Some((_, _, workspaces)) => workspaces.push(workspace.id.as_str().to_owned()),
                    None => wanted.push((org.clone(), plugin.clone(), vec![workspace.id.as_str().to_owned()])),
                }
            }
        }
        let data_dir = self.data_dir.clone();
        wanted.retain(|(org, plugin, _)| {
            !crate::plugins::installed::find(&data_dir, &plugin.id).is_some_and(|installed| {
                installed.source
                    == crate::plugins::installed::PluginSource::Org { org: org.clone(), commit: Some(plugin.commit.clone()) }
            })
        });
        if wanted.is_empty() {
            return;
        }
        tokio::spawn(async move {
            for (org, plugin, workspaces) in wanted {
                if let Err(error) = crate::plugins::install::install_for_org(&data_dir, &org, &plugin, &workspaces).await {
                    tracing::warn!(plugin = %plugin.id, %org, %error, "an org's plugin couldn't be installed");
                }
            }
        });
    }

    pub(crate) async fn load_workspaces(&mut self) -> Result<(), CoreError> {
        if let Err(error) = crate::plugins::installed::ensure_shipped(&self.data_dir) {
            tracing::warn!(%error, "the plugins shipped with Silt couldn't be put in place");
        }
        self.load_workspace_choices().await
    }

    /// The workspaces, which projects and families are in which, and the
    /// org policies last fetched: what a hook capturing on its own reads
    /// before it decides by a workspace's rules.
    pub(crate) async fn load_workspace_choices(&mut self) -> Result<(), CoreError> {
        self.workspaces = load(&self.data_dir);
        let ids = |text: String| WorkspaceId::new(text).ok();
        self.project_workspaces =
            self.store.project_workspaces().await?.into_iter().filter_map(|(repo, id)| Some((repo, ids(id)?))).collect();
        self.family_workspaces =
            self.store.family_workspaces().await?.into_iter().filter_map(|(family, id)| Some((family, ids(id)?))).collect();
        self.project_settings = load_project_settings(&self.data_dir);
        self.org_policies = self
            .store
            .org_policies()
            .await?
            .into_iter()
            .filter_map(|(server, org, policy)| {
                let policy = serde_json::from_str::<Policy>(&policy).ok()?;
                Some((server.clone(), OrgPolicy { org, server, policy }))
            })
            .collect();
        self.org_syncs = self
            .store
            .org_syncs()
            .await?
            .into_iter()
            .filter_map(|(server, sync)| Some((server, serde_json::from_str(&sync).ok()?)))
            .collect();
        self.workspace_choices_loaded = true;
        Ok(())
    }

    /// The record limit capture of `checkout`'s files holds to (ADR 0146):
    /// its project's, else its workspace's. A hook capturing on its own
    /// reads them here, so the limit holds with or without a daemon
    /// (ADR 0018).
    pub(crate) async fn checkout_record_limit(&mut self, checkout: CheckoutId) -> Result<RecordLimit, CoreError> {
        let family = self.checkout(checkout)?.family;
        if !self.workspace_choices_loaded {
            self.load_workspace_choices().await?;
        }
        let workspace = self.family_workspace(family);
        let project = self.threads.values().find(|record| record.family == family).map(|record| record.repo.as_str());
        Ok(record_limit(Some(&workspace), project.and_then(|project| self.project_settings.get(project))))
    }

    /// The record limit of `repo`, or of the default workspace, with what
    /// sets it.
    pub(crate) fn record_limit_view(&self, repo: Option<&str>) -> RecordLimitView {
        let workspace = match repo {
            Some(repo) => self.project_workspace(repo, None).0,
            None => self.workspaces().default_workspace().clone(),
        };
        limit_view(&workspace, repo.and_then(|repo| self.project_settings.get(repo)))
    }

    /// Sets `repo`'s own record limit on this machine, or drops it.
    pub(crate) fn set_project_record_limit(&mut self, repo: &str, mib: Option<u32>) -> Result<RecordLimitView, CoreError> {
        let mib = mib.map(check_record_limit).transpose().map_err(|bad| CoreError::Invalid(bad.to_string()))?;
        let mut settings = load_project_settings(&self.data_dir);
        let project = settings.entry(repo.to_owned()).or_default();
        project.record_limit_mib = mib;
        if project.is_empty() {
            settings.remove(repo);
        }
        save_project_settings(&self.data_dir, &settings)?;
        self.project_settings = settings;
        self.store.records_changed();
        Ok(self.record_limit_view(Some(repo)))
    }

    /// Sets a workspace's record limit, or drops it for the default.
    pub(crate) fn set_workspace_record_limit(&mut self, workspace: &str, mib: Option<u32>) -> Result<RecordLimitView, CoreError> {
        let id = WorkspaceId::new(workspace).map_err(|error| CoreError::Invalid(error.to_string()))?;
        let mut all = self.workspaces();
        let found = all.get_mut(&id).ok_or_else(|| CoreError::Invalid(format!("there's no workspace {id}")))?;
        found.defaults.record_limit_mib = mib;
        let view = limit_view(found, None);
        self.set_workspaces(all)?;
        Ok(view)
    }

    /// Makes a token for an agent's run in `thread`, kept by its hash, for
    /// its history tools to read its workspace only.
    pub(crate) async fn mint_run_token(
        &self,
        thread: silt_types::ThreadId,
        workspace: &WorkspaceId,
        project: Option<&str>,
        sandboxed: bool,
    ) -> Result<String, CoreError> {
        mint_run_token(&self.store, thread, workspace, project, sandboxed).await
    }

    /// What a scoped request's token may read, if it asks only what history
    /// tools ask.
    pub(crate) async fn scope_of(&self, token: &str, asking: &crate::protocol::Request) -> Result<Scope, CoreError> {
        use crate::protocol::Request;
        if !matches!(
            asking,
            Request::HistoryRead { .. }
                | Request::HistorySearch { .. }
                | Request::FileHistory { .. }
                | Request::InFlight { .. }
                | Request::Search { .. }
        ) {
            return Err(CoreError::Invalid("an agent's history tools may only read history".into()));
        }
        let hash = blake3::hash(token.as_bytes());
        let made = self
            .store
            .run_token(hash.as_bytes())
            .await?
            .ok_or_else(|| CoreError::Invalid("this run's token isn't known here".into()))?;
        let workspace = WorkspaceId::new(made.workspace).map_err(|error| CoreError::Invalid(error.to_string()))?;
        let by_project = self.workspaces().get(&workspace).is_some_and(|kept| self.effective_policy(kept).history_by_project());
        // A run whose project wasn't known reads none in a workspace kept by project.
        let project = by_project.then(|| made.project.unwrap_or_default());
        Ok(Scope { workspace, project })
    }

    /// The project a family belongs to, by its threads here.
    fn family_project(&self, family: FamilyId) -> Option<&str> {
        self.threads.values().find(|record| record.family == family).map(|record| record.repo.as_str())
    }

    /// Folders an agent in `workspace` may not show the person files from:
    /// Silt's data, and in an isolated workspace, the others' folders.
    pub(crate) fn artifact_denies(&self, workspace: &str) -> Vec<std::path::PathBuf> {
        let all = self.workspaces();
        let found = WorkspaceId::new(workspace.to_owned()).ok().and_then(|id| all.get(&id).cloned());
        let mut denied = match found {
            Some(workspace) => locks_for(&self.data_dir, &all, &workspace, &self.effective_policy(&workspace)).deny,
            None => Vec::new(),
        };
        denied.push(self.data_dir.clone());
        denied
    }

    /// [`Self::artifact_denies`] for a run in `checkout`, which may show
    /// files from it when it's a chat's folder, kept in Silt's data.
    pub(crate) fn show_denies(&self, workspace: &str, checkout: &Path) -> crate::artifacts::Denies {
        let real = |path: &Path| silt_os::canonicalize(path).ok();
        let own_chat = silt_git::Repo::discover(checkout)
            .is_ok_and(|repo| repo.is_chat() && real(repo.root()) == real(checkout))
            .then(|| checkout.to_owned());
        crate::artifacts::Denies { folders: self.artifact_denies(workspace), own_chat }
    }

    /// The design system a workspace styles artifacts with when the project
    /// names none (ADR 0071).
    pub(crate) fn workspace_design_system(&self, workspace: &str) -> Option<String> {
        let id = WorkspaceId::new(workspace.to_owned()).ok()?;
        self.workspaces().get(&id)?.defaults.design_system.clone()
    }

    /// Whether the request being handled may read a family: always, unless
    /// an agent's token scopes it to a workspace, or a project of one.
    pub(crate) fn in_scope(&self, family: FamilyId) -> bool {
        self.scope.as_ref().is_none_or(|scope| {
            self.family_workspace(family).id == scope.workspace && scope.allows_project(self.family_project(family))
        })
    }

    /// Search results the request may read: threads of its workspace, and
    /// threads known only from a server whose project is in it.
    pub(crate) fn scoped_results(&self, results: Vec<silt_proto::view::SearchResult>) -> Vec<silt_proto::view::SearchResult> {
        let Some(scope) = &self.scope else {
            return results;
        };
        results
            .into_iter()
            .filter(|result| {
                let here = self.threads.iter().find(|(thread, _)| thread.to_string() == result.thread);
                match (here, &result.repo) {
                    (Some((_, record)), _) => {
                        self.family_workspace(record.family).id == scope.workspace && scope.allows_project(Some(&record.repo))
                    }
                    (None, Some(repo)) => {
                        self.project_workspace(repo, None).0.id == scope.workspace && scope.allows_project(Some(repo))
                    }
                    (None, None) => false,
                }
            })
            .collect()
    }

    pub(crate) fn scope_allows_clone(&self, cwd: &Path) -> bool {
        let Some(scope) = &self.scope else {
            return true;
        };
        silt_git::Repo::discover(cwd)
            .ok()
            .and_then(|repo| {
                let project = repo.project().ok()?;
                Some(
                    self.project_workspace(&project, Some(repo.root())).0.id == scope.workspace
                        && scope.allows_project(Some(&project)),
                )
            })
            .unwrap_or(false)
    }

    /// The workspace an agent starts in: the thread's, the clone's project's,
    /// or for a new chat the one named, else the default.
    pub(crate) fn start_workspace(
        &self,
        thread: Option<&str>,
        clone: Option<&Path>,
        chat_workspace: Option<&str>,
    ) -> Result<Workspace, CoreError> {
        if let Some(selector) = thread {
            let thread = self.find_thread(selector)?;
            let family = self
                .threads
                .get(&thread)
                .map(|record| record.family)
                .ok_or_else(|| CoreError::Invalid("no such thread".into()))?;
            return Ok(self.family_workspace(family));
        }
        // A clone that isn't one is refused later, with what's wrong with it.
        if let Some((repo, project)) = clone
            .and_then(|clone| silt_git::Repo::discover(clone).ok())
            .and_then(|repo| Some((repo.project().ok()?, repo)).map(|(project, repo)| (repo, project)))
        {
            return Ok(self.project_workspace(&project, Some(repo.root())).0);
        }
        let all = self.workspaces();
        match chat_workspace {
            Some(id) => {
                let id = WorkspaceId::new(id).map_err(|error| CoreError::Invalid(error.to_string()))?;
                all.get(&id).cloned().ok_or_else(|| CoreError::Invalid(format!("no workspace {id}")))
            }
            None => Ok(all.default_workspace().clone()),
        }
    }

    /// Whether the thread added computer use (ADR 0161).
    pub(crate) fn computer_added(&self, thread: silt_types::ThreadId) -> bool {
        self.agent_runs.get(&thread).is_some_and(|run| run.computer)
    }

    /// The thread's own choice of Silt's sandbox, if it made one (ADR 0140).
    pub(crate) fn sandbox_choice(&self, thread: silt_types::ThreadId) -> Option<SandboxChoice> {
        sandbox_choice_of(self.agent_runs.get(&thread))
    }

    /// Whether the web UI may start `agent` in `workspace` with `preset`
    /// and `mode` (ADR 0065), in Silt's sandbox as `sandbox` chooses, else as
    /// the workspace's rules do. A preset nobody chose that the rules don't
    /// allow comes down to the most they do.
    #[expect(clippy::too_many_arguments, reason = "each is one thing the start asks for")]
    pub(crate) fn check_acp_start(
        &self,
        workspace: &Workspace,
        agent: &silt_acp::registry::AgentInfo,
        preset: Option<Preset>,
        chosen: bool,
        mode: Option<&str>,
        on_local_model: bool,
        sandbox: Option<SandboxChoice>,
        named: Option<&silt_workspace::AccountName>,
    ) -> Result<(Option<Preset>, Option<silt_workspace::Reach>, silt_workspace::AccountName), CoreError> {
        let workspace = &choosing(workspace, sandbox);
        let rules = self.rules(workspace);
        let policy = rules.effective();
        let refused = |refusal: silt_workspace::Refusal| CoreError::Invalid(refusal.to_string());
        rules.check_silt_sandbox(crate::sandbox::unavailable(policy.backend.unwrap_or_default())).map_err(refused)?;
        let ours = policy.silt_sandbox;
        let custom = silt_acp::registry::custom(&self.data_dir).iter().any(|own| own.id == agent.id);
        let key = silt_workspace::agent_key(&agent.id);
        let account = if custom {
            silt_workspace::AccountName::default_account()
        } else {
            crate::workspaces::account_for(&self.data_dir, workspace, &policy, &key, named)?.0
        };
        let choice = if custom {
            silt_workspace::AgentChoice::Custom { name: agent.name.clone() }
        } else {
            silt_workspace::AgentChoice::Known { key, name: agent.name.clone(), account: Some(account.clone()) }
        };
        // Silt's own sandbox holds the agent to every sandbox rule.
        let support = if ours { silt_agents::SandboxSupport::Isolate } else { silt_agents::SandboxSupport::None };
        rules.check_agent(&choice, support).map_err(refused)?;
        rules.check_model(&choice, on_local_model).map_err(refused)?;
        let preset = match (preset, policy.run_cap()) {
            (Some(preset), Some(cap)) if !chosen && !preset.within(cap) => Some(cap),
            (preset, _) => preset,
        };
        if let Some(preset) = preset {
            rules.check_preset(preset).map_err(refused)?;
        }
        if let Some(mode) = mode {
            rules.check_mode(mode, crate::acp::mode_meaning(&agent.id, mode, false, false)).map_err(refused)?;
        }
        Ok((preset, ours.then(|| silt_workspace::Reach::of(&policy)), account))
    }

    /// The preset Silt answers a thread's agent with: its own, held to its
    /// workspace's cap.
    pub(crate) fn capped_preset(&self, thread: silt_types::ThreadId, preset: Preset) -> Preset {
        match self.thread_policy(thread).and_then(|policy| policy.run_cap()) {
            Some(cap) if !preset.within(cap) => cap,
            _ => preset,
        }
    }

    /// The rules in effect for a thread's agent, with its own choice of
    /// Silt's sandbox, which decides which cap holds it (ADR 0172).
    pub(crate) fn thread_policy(&self, thread: silt_types::ThreadId) -> Option<Policy> {
        let family = self.threads.get(&thread)?.family;
        Some(self.effective_policy(&choosing(&self.family_workspace(family), self.sandbox_choice(thread))))
    }

    /// The rules of a thread's workspace, for a change to its running agent.
    pub(crate) fn check_thread_change(
        &self,
        thread: silt_types::ThreadId,
        check: impl FnOnce(&Rules<'_>) -> Result<(), silt_workspace::Refusal>,
    ) -> Result<(), CoreError> {
        let Some(family) = self.threads.get(&thread).map(|record| record.family) else {
            return Ok(());
        };
        let workspace = choosing(&self.family_workspace(family), self.sandbox_choice(thread));
        check(&self.rules(&workspace)).map_err(|refusal| CoreError::Invalid(refusal.to_string()))
    }
}

/// `workspace` with a thread's own choice of Silt's sandbox in place of its
/// rules' (ADR 0140); its org's policy still holds it.
pub(crate) fn choosing(workspace: &Workspace, choice: Option<SandboxChoice>) -> Workspace {
    match choice {
        Some(choice) => Workspace { policy: choice.over(&workspace.policy), ..workspace.clone() },
        None => workspace.clone(),
    }
}

/// The sandbox choice a thread's stored run keeps, if any; one that no
/// longer reads is left for the workspace's.
pub(crate) fn sandbox_choice_of(run: Option<&silt_store::AgentRunRecord>) -> Option<SandboxChoice> {
    serde_json::from_str(run?.sandbox.as_deref()?).ok()
}

/// The folders other workspaces own, which an isolated workspace's sandbox
/// denies: their folder rules and their agent homes, and the homes of the
/// accounts that are another's default or that its own rules refuse
/// (ADR 0230), but for its own defaults'.
fn others_folders(data_dir: &Path, all: &Workspaces, workspace: &Workspace, policy: &Policy) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for other in all.workspaces.iter().filter(|other| other.id != workspace.id) {
        for rule in &other.rules {
            if let MatchRule::Folder(folder) = rule {
                folders.push(PathBuf::from(folder));
            }
        }
        folders.extend(other.env.values().map(PathBuf::from).filter(|value| value.is_absolute()));
    }
    let accounts = crate::accounts::load(data_dir).unwrap_or_default();
    for account in &accounts.accounts {
        let default_of = |of: &Workspace| of.defaults.accounts.get(&account.agent) == Some(&account.name);
        let theirs = all.workspaces.iter().any(|other| other.id != workspace.id && default_of(other));
        let refused = !crate::accounts::allowed(policy, &account.agent, &account.name);
        if (theirs || refused) && !default_of(workspace) {
            folders.push(crate::accounts::home(data_dir, account));
        }
    }
    folders
}

/// The agent's own settings a workspace's rules ask for: no skipping asking
/// under a cap below Full access, its sandbox, and in an isolated workspace
/// Silt's data and other workspaces' folders denied.
fn locks_for(data_dir: &Path, all: &Workspaces, workspace: &Workspace, policy: &Policy) -> silt_agents::Locks {
    let mut deny = Vec::new();
    if policy.isolated {
        deny.push(data_dir.to_owned());
        deny.extend(others_folders(data_dir, all, workspace, policy));
    }
    silt_agents::Locks { no_bypass: !policy.allows_full_access(), sandbox: policy.sandbox_required(), deny }
}

/// What an agent's history tools may read (ADR 0065): its workspace, and
/// in a Local only one its own project only (ADR 0092).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) workspace: WorkspaceId,
    pub(crate) project: Option<String>,
}

impl Scope {
    fn allows_project(&self, project: Option<&str>) -> bool {
        self.project.as_deref().is_none_or(|own| project == Some(own))
    }
}

/// What an agent run from a terminal is held to (ADR 0065).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RunRules {
    pub workspace: Workspace,
    pub locks: silt_agents::Locks,
    pub env: Vec<(String, String)>,
    /// For its history tools, which read its workspace only.
    pub token: String,
    /// What Silt's sandbox lets it reach, when it runs in one (ADR 0093).
    #[serde(default)]
    pub reach: Option<silt_workspace::Reach>,
    /// The arguments to run it with, when they differ from those given: a
    /// local model's flag goes in its environment instead (ADR 0092).
    #[serde(default)]
    pub args: Option<Vec<String>>,
    /// The rules in effect, an org's with the workspace's, which folders
    /// granted to the run are checked against at each start (ADR 0102).
    #[serde(default)]
    pub policy: Option<Policy>,
    /// Whether its thread added computer use, without which it gets none
    /// (ADR 0161).
    #[serde(default)]
    pub computer: bool,
    /// The account it runs on (ADR 0230).
    #[serde(default = "default_account")]
    pub account: String,
}

fn default_account() -> String {
    silt_workspace::DEFAULT_ACCOUNT.to_owned()
}

/// What a run of `agent` started from a terminal with `args` gets for
/// computer use (ADR 0161): nothing unless its thread `added` it, and its
/// CLI's own only where it has one.
pub fn terminal_computer(
    policy: Option<&silt_workspace::Policy>,
    agent: &dyn silt_agents::Agent,
    args: &[String],
    sandboxed: bool,
    added: bool,
) -> silt_workspace::RunComputer {
    let rules = policy.map(silt_workspace::ComputerRules::of).unwrap_or_default().for_thread(added);
    silt_agents::run_computer(&rules, agent, args, None, sandboxed, std::env::consts::OS)
}

/// What an ACP run of `agent`, by its registry id, gets for computer use
/// (ADR 0161): nothing unless its thread `added` it. Never its CLI's own,
/// which only an interactive session has: Claude Code's and Copilot's docs
/// both say so.
pub fn acp_computer(
    policy: Option<&silt_workspace::Policy>,
    agent: &str,
    sandboxed: bool,
    added: bool,
) -> silt_workspace::RunComputer {
    let rules = policy.map(silt_workspace::ComputerRules::of).unwrap_or_default().for_thread(added);
    silt_workspace::ComputerRules { builtin: false, ..rules }.for_run(&silt_workspace::agent_key(agent), None, sandboxed)
}

/// The format of Silt's computer tools, when `run` gets them, and the most
/// it may reach. Only Linux has a virtual desktop so far; macOS and Windows
/// have only the person's own.
pub fn computer_profile(run: silt_workspace::RunComputer) -> Option<(silt_workspace::ComputerProfile, silt_workspace::Desktop)> {
    match run {
        silt_workspace::RunComputer::Silt { profile, most } if cfg!(target_os = "linux") => Some((profile, most)),
        silt_workspace::RunComputer::Silt { profile, most: most @ silt_workspace::Desktop::Host }
            if cfg!(any(target_os = "macos", windows)) =>
        {
            Some((profile, most))
        }
        _ => None,
    }
}

/// `silt mcp`'s arguments for the computer server of the run `token` of
/// `thread` makes calls for; one that may reach the person's desktop is
/// offered the tool that asks for it, which the daemon checks again.
pub fn computer_args(
    thread: &str,
    (profile, most): (silt_workspace::ComputerProfile, silt_workspace::Desktop),
    token: &str,
) -> Vec<String> {
    let mut args: Vec<String> =
        ["mcp", "--thread", thread, "--computer", profile.as_str(), "--token", token].map(str::to_owned).to_vec();
    if most == silt_workspace::Desktop::Host {
        args.push("--host".into());
    }
    args
}

async fn mint_run_token(
    store: &silt_store::Store,
    thread: silt_types::ThreadId,
    workspace: &WorkspaceId,
    project: Option<&str>,
    sandboxed: bool,
) -> Result<String, CoreError> {
    let token = format!("{:032x}{:032x}", uuid::Uuid::new_v4().as_u128(), uuid::Uuid::new_v4().as_u128());
    let hash = blake3::hash(token.as_bytes());
    store.add_run_token(hash.as_bytes(), thread, workspace.as_str(), project, sandboxed, crate::core::now_ms()).await?;
    Ok(token)
}

/// [`Request::BindRunToken`](crate::protocol::Request) without a daemon.
pub async fn bind_run_token(data_dir: &Path, token: &str, thread: &str) -> Result<(), CoreError> {
    let thread: silt_types::ThreadId = thread.parse().map_err(|_| CoreError::Invalid(format!("{thread} isn't a thread id")))?;
    let store = silt_store::Store::open(data_dir).await?;
    store.bind_run_token(blake3::hash(token.as_bytes()).as_bytes(), thread).await?;
    Ok(())
}

/// The rules for running `agent` with `args` in `thread`, from the files
/// and the store, so a terminal's agent is checked whether a daemon runs or
/// not (ADR 0018). A refusal says which rule and whose.
pub async fn run_rules(
    data_dir: &Path,
    thread: Option<&str>,
    cwd: Option<&Path>,
    agent: &dyn silt_agents::Agent,
    args: &[String],
    account: Option<&str>,
) -> Result<RunRules, CoreError> {
    let named = crate::accounts::named(account)?;
    let store = silt_store::Store::open(data_dir).await?;
    let all = load(data_dir).unwrap_or_else(|| {
        Workspaces::single(
            crate::remote::load_sign_ins(data_dir).into_iter().next().map(|sign_in| ServerBinding { url: sign_in.url }),
        )
    });
    let record = match thread {
        Some(thread) => store.threads().await?.into_iter().find(|record| record.id.to_string() == thread),
        None => None,
    };
    let here = cwd.and_then(|cwd| silt_git::Repo::discover(cwd).ok());
    let pinned: Vec<(FamilyId, String)> = store.family_workspaces().await?;
    let chosen: Vec<(String, String)> = store.project_workspaces().await?;
    let workspace = record
        .as_ref()
        .and_then(|record| pinned.iter().find(|(family, _)| *family == record.family))
        .and_then(|(_, id)| WorkspaceId::new(id.clone()).ok())
        .and_then(|id| all.get(&id).cloned())
        .unwrap_or_else(|| match &record {
            Some(record) => {
                let chosen =
                    chosen.iter().find(|(repo, _)| *repo == record.repo).and_then(|(_, id)| WorkspaceId::new(id.clone()).ok());
                let root = slashed(&record.repo_root);
                all.resolve(&record.repo, Some(&root), chosen.as_ref()).to_workspace()
            }
            None => match &here {
                Some(repo) => {
                    let project = repo.project().unwrap_or_default();
                    let chat = repo.is_chat().then(|| repo.chat_workspace()).flatten().and_then(|id| WorkspaceId::new(id).ok());
                    let chosen = chat.or_else(|| {
                        chosen.iter().find(|(repo, _)| *repo == project).and_then(|(_, id)| WorkspaceId::new(id.clone()).ok())
                    });
                    all.resolve(&project, Some(&slashed(repo.root())), chosen.as_ref()).to_workspace()
                }
                None => all.default_workspace().clone(),
            },
        });
    let project =
        record.as_ref().map(|record| record.repo.clone()).or_else(|| here.as_ref().and_then(|repo| repo.project().ok()));
    // A project an org claims is in the org's workspace, wherever its family
    // was made (ADR 0172).
    let workspace = match project.as_deref().map(|project| all.resolve(project, None, None)) {
        Some(resolved) if matches!(resolved.why, Why::Claim(_)) => resolved.to_workspace(),
        _ => workspace,
    };
    let runs = match &record {
        Some(_) => store.agent_runs().await?,
        None => std::collections::HashMap::new(),
    };
    let run = record.as_ref().and_then(|record| runs.get(&record.id));
    let choice = sandbox_choice_of(run);
    let computer = run.is_some_and(|run| run.computer);
    let workspace = choosing(&workspace, choice);
    let kept: HashMap<String, OrgPolicy> = store
        .org_policies()
        .await?
        .into_iter()
        .filter_map(|(server, org, policy)| {
            let policy = serde_json::from_str::<Policy>(&policy).ok()?;
            Some((server.clone(), OrgPolicy { org, server, policy }))
        })
        .collect();
    let rules = Rules { workspace: &workspace.name, local: &workspace.policy, orgs: orgs_of(&workspace, &kept) };
    if silt_workspace::agent_key(agent.id()).as_str() == "claude" && silt_llm::local_model_in_args(args).is_some() {
        return Err(CoreError::Invalid("a local model runs through Silt's daemon; start it with `silt daemon start`".into()));
    }
    let ((locks, env, reach), account) = check_run(data_dir, &all, &workspace, &rules, agent, args, named.as_ref())?;
    let policy = Some(rules.effective());
    let thread = record.as_ref().map_or(silt_types::ThreadId(0), |record| record.id);
    let token = mint_run_token(&store, thread, &workspace.id, project.as_deref(), reach.is_some()).await?;
    Ok(RunRules { workspace, locks, env, token, reach, args: None, policy, computer, account: account.to_string() })
}

/// What a run is held to: the agent's own locks, the workspace's
/// variables, and Silt's sandbox's reach when it runs in one.
type Held = (silt_agents::Locks, Vec<(String, String)>, Option<silt_workspace::Reach>);

/// Whether `agent` may run with `args` under `rules`, and if so the locks
/// and variables it runs with, and the account it runs on: `named`, else
/// the one the rules and the workspace's defaults pick (ADR 0230).
fn check_run(
    data_dir: &Path,
    all: &Workspaces,
    workspace: &Workspace,
    rules: &Rules<'_>,
    agent: &dyn silt_agents::Agent,
    args: &[String],
    named: Option<&silt_workspace::AccountName>,
) -> Result<(Held, silt_workspace::AccountName), CoreError> {
    let refused = |refusal: silt_workspace::Refusal| CoreError::Invalid(refusal.to_string());
    let policy = rules.effective();
    let key = silt_workspace::agent_key(agent.id());
    let choice = silt_workspace::AgentChoice::Known { key: key.clone(), name: agent.display_name().to_owned(), account: None };
    rules.check_silt_sandbox(crate::sandbox::unavailable(policy.backend.unwrap_or_default())).map_err(refused)?;
    let ours = policy.silt_sandbox;
    // Silt's own sandbox holds the agent to every sandbox rule.
    let support = if ours { silt_agents::SandboxSupport::Isolate } else { agent.sandbox_support() };
    rules.check_agent(&choice, support).map_err(refused)?;
    rules.check_model(&choice, silt_llm::local_model_in_args(args).is_some()).map_err(refused)?;
    if let Some(flag) = agent.bypass_flag(args) {
        rules.check_flag(&flag, agent.display_name()).map_err(refused)?;
    }
    let (account, account_env) = account_for(data_dir, workspace, &policy, &key, named)?;
    let own_homes: Vec<PathBuf> = account_env.iter().map(|(_, value)| PathBuf::from(value)).collect();
    let env = workspace.env.iter().map(|(name, value)| (name.clone(), value.clone())).chain(account_env).collect();
    if ours {
        // Silt's sandbox is the wall, and keeps out what the denies named;
        // the agent's own may run inside it as it pleases.
        let locks =
            silt_agents::Locks { no_bypass: locks_for(data_dir, all, workspace, &policy).no_bypass, ..Default::default() };
        return Ok(((locks, env, Some(silt_workspace::Reach::of(&policy))), account));
    }
    let mut locks = locks_for(data_dir, all, workspace, &policy);
    // The run's own account's home is never one it's denied.
    locks.deny.retain(|denied| !own_homes.contains(denied));
    Ok(((locks, env, None), account))
}

/// The account `key` runs on in `workspace` and the variables putting it
/// there. Without a readable `accounts.json` an agent runs on its
/// `default`, but not where the workspace's rules or defaults name an
/// account, which it can't know is there.
pub(crate) fn account_for(
    data_dir: &Path,
    workspace: &Workspace,
    policy: &Policy,
    key: &silt_workspace::AgentKey,
    named: Option<&silt_workspace::AccountName>,
) -> Result<(silt_workspace::AccountName, Vec<(String, String)>), CoreError> {
    let accounts = match crate::accounts::load(data_dir) {
        Ok(accounts) => accounts,
        Err(why) => {
            let names_one = policy.agents.iter().flatten().any(|entry| entry.account().is_some())
                || !workspace.defaults.accounts.is_empty()
                || named.is_some_and(|name| !name.is_default());
            if names_one {
                return Err(CoreError::Invalid(format!("{why}; {} names an agent account", workspace.name)));
            }
            silt_workspace::Accounts::default()
        }
    };
    let account = crate::accounts::pick(&accounts, key, policy, workspace.defaults.accounts.get(&key.agent()), named, None)?;
    crate::accounts::check_signed_in(data_dir, &accounts, key, &account)?;
    let env = crate::accounts::env_for(data_dir, &accounts, key, &account)?;
    Ok((account, env))
}

impl Core {
    /// [`run_rules`] as the daemon answers it, from what it holds, so a
    /// terminal's agent doesn't open the store beside it.
    pub(crate) async fn run_rules_here(
        &self,
        thread: Option<&str>,
        cwd: Option<&Path>,
        agent: &str,
        args: &[String],
        account: Option<&str>,
    ) -> Result<RunRules, CoreError> {
        let agent = silt_agents::AGENTS
            .iter()
            .copied()
            .find(|candidate| candidate.id() == agent)
            .ok_or_else(|| CoreError::Invalid(format!("no agent {agent}")))?;
        let all = self.workspaces();
        let (thread, workspace, project) = match (thread, cwd) {
            (Some(selector), _) => {
                let thread = self.find_thread(selector)?;
                let record = self.threads.get(&thread).ok_or_else(|| CoreError::Invalid("no such thread".into()))?;
                (thread, choosing(&self.family_workspace(record.family), self.sandbox_choice(thread)), record.repo.clone())
            }
            (None, Some(cwd)) => {
                let repo = silt_git::Repo::discover(cwd)?;
                let project = repo.project()?;
                let id = self.new_family_workspace(&repo, &project);
                (silt_types::ThreadId(0), all.get(&id).cloned().unwrap_or_else(|| all.default_workspace().clone()), project)
            }
            (None, None) => return Err(CoreError::Invalid("name the thread or the folder the agent runs in".into())),
        };
        let named = match crate::accounts::named(account)? {
            Some(name) => Some(name),
            None if thread.0 != 0 => self.thread_account(thread),
            None => None,
        };
        let ((locks, mut env, reach), account) =
            check_run(&self.data_dir, &all, &workspace, &self.rules(&workspace), agent, args, named.as_ref())?;
        let policy = Some(self.effective_policy(&workspace));
        let local =
            match silt_llm::local_model_in_args(args).filter(|_| silt_workspace::agent_key(agent.id()).as_str() == "claude") {
                Some((model, rest)) => Some((self.models.installed(&model).await?, rest)),
                None => None,
            };
        let token = self.mint_run_token(thread, &workspace.id, Some(&project), reach.is_some()).await?;
        let args = match local {
            Some((model, rest)) => {
                env.extend(crate::models::claude_env(&self.models.gateway().await?, &token, &model));
                Some(rest)
            }
            None => None,
        };
        Ok(RunRules {
            workspace,
            locks,
            env,
            token,
            reach,
            args,
            policy,
            computer: self.computer_added(thread),
            account: account.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_expand_the_home() {
        let home = silt_os::home_dir().expect("a home");
        let home = home.to_string_lossy().replace('\\', "/");
        assert_eq!(folder_rule("~/work/").unwrap(), MatchRule::Folder(format!("{}/work", home.trim_end_matches('/'))));
        assert_eq!(folder_rule("/srv/code").unwrap(), MatchRule::Folder("/srv/code".into()));
        assert!(folder_rule("work").is_err());
        assert!(folder_rule("~other/work").is_err());
    }

    #[test]
    fn a_broken_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), None);
        std::fs::write(dir.path().join(FILE), "{not json").unwrap();
        assert_eq!(load(dir.path()), None);
        let all = Workspaces::single(None);
        save(dir.path(), &all).unwrap();
        assert_eq!(load(dir.path()), Some(all));
    }
}
