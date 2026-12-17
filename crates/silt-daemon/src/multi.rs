//! Multi-repo projects on this machine: making one, changing its members,
//! and keeping the server's copy (ADR 0225).

use std::future::Future;
use std::path::{Path, PathBuf};

use silt_proto::project::{Member, MemberSource, SetMembers, check_change, check_members};
use silt_proto::view::Project;
use silt_store::{MemberRecord, MultiProjectRecord};
use silt_types::{ProjectId, multi_project};
use tracing::warn;

use crate::core::{Core, CoreError};

/// A member as the store keeps it.
pub(crate) fn record_of(member: &Member) -> MemberRecord {
    let (kind, source, subfolder) = match &member.source {
        MemberSource::Repository { project } => ("repository", project.clone(), None),
        MemberSource::Folder { path } => ("folder", path.clone(), None),
        MemberSource::Subfolder { project, subfolder } => ("subfolder", project.clone(), Some(subfolder.clone())),
    };
    MemberRecord { path: member.path.clone(), kind: kind.into(), source, subfolder, fixed: member.fixed }
}

/// A member as kept, if the store's row is one.
pub(crate) fn member_of(record: &MemberRecord) -> Option<Member> {
    let source = match (record.kind.as_str(), &record.subfolder) {
        ("repository", None) => MemberSource::Repository { project: record.source.clone() },
        ("folder", None) => MemberSource::Folder { path: record.source.clone() },
        ("subfolder", Some(subfolder)) => {
            MemberSource::Subfolder { project: record.source.clone(), subfolder: subfolder.clone() }
        }
        _ => return None,
    };
    Some(Member { path: record.path.clone(), source, fixed: record.fixed })
}

pub(crate) fn members_of(record: &MultiProjectRecord) -> Vec<Member> {
    record.members.iter().filter_map(member_of).collect()
}

impl Core {
    /// Where the member's files are on this machine: its clone, the
    /// subfolder in it, or the folder itself.
    pub(crate) fn member_folder(&self, source: &MemberSource) -> Result<PathBuf, CoreError> {
        let folder = match source {
            MemberSource::Repository { project } => self.member_clone(project)?,
            MemberSource::Subfolder { project, subfolder } => self.member_clone(project)?.join(subfolder),
            MemberSource::Folder { path } => PathBuf::from(path),
        };
        if !folder.is_dir() {
            return Err(CoreError::Invalid(format!("there's no folder at {}", folder.display())));
        }
        Ok(folder)
    }

    fn member_clone(&self, project: &str) -> Result<PathBuf, CoreError> {
        self.clones
            .get(project)
            .cloned()
            .ok_or_else(|| CoreError::Invalid(format!("{project} has no clone on this machine; add it as a project first")))
    }

    /// Refuses members that don't all fit one workspace (ADR 0225, ADR 0065).
    fn check_one_workspace(&self, members: &[Member]) -> Result<(), CoreError> {
        let mut first: Option<(String, &Member)> = None;
        for member in members {
            let project = match &member.source {
                MemberSource::Folder { path } => path.as_str(),
                source => source.project().unwrap_or_default(),
            };
            let (workspace, _) = self.project_workspace(project, None);
            match &first {
                None => first = Some((workspace.id.to_string(), member)),
                Some((id, other)) if *id != workspace.id.to_string() => {
                    return Err(CoreError::Invalid(format!(
                        "{} is in the {} workspace and {} isn't; every member must be in one workspace",
                        other.path, id, member.path
                    )));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// Makes a multi-repo project in `folder`, recorded as a folder without
    /// git (ADR 0147), from members already on this machine. Kept here at
    /// once; the future then keeps it on the members' server too.
    pub(crate) async fn make_multi_project(
        &mut self,
        name: &str,
        folder: &Path,
        members: Vec<Member>,
    ) -> Result<impl Future<Output = Result<String, CoreError>> + Send + 'static, CoreError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(CoreError::Invalid("name the project".into()));
        }
        let members: Vec<Member> = members.into_iter().map(|member| Member { fixed: false, ..member }).collect();
        check_members(&members).map_err(|error| CoreError::Invalid(error.to_string()))?;
        for member in &members {
            self.member_folder(&member.source)?;
        }
        self.check_one_workspace(&members)?;
        crate::projects::check_new_folder(folder)?;
        std::fs::create_dir_all(folder)?;
        let repo = self.record_folder(folder)?;
        let project = multi_project(ProjectId(uuid::Uuid::now_v7().as_u128()));
        repo.git(&["config", "silt.project", &project], None)?;
        let record = MultiProjectRecord {
            project: project.clone(),
            name: name.to_owned(),
            folder: Some(repo.root().to_owned()),
            members: members.iter().map(record_of).collect(),
        };
        self.store.set_multi_project(&record).await?;
        self.lay_out_multi(&record)?;
        self.hold_multi(record).await;
        Ok(self.push_members(SetMembers { repo: project.clone(), name: name.to_owned(), members }, project))
    }

    /// Changes a multi-repo project's name and members, here and on its
    /// server. A member a thread holds keeps its folder and what it is.
    pub(crate) async fn set_multi_members(
        &mut self,
        set: SetMembers,
    ) -> Result<impl Future<Output = Result<String, CoreError>> + Send + 'static, CoreError> {
        let Some(known) = self.multi_projects.get(&set.repo).cloned() else {
            return Err(CoreError::Invalid(format!("this machine doesn't know the project {}", set.repo)));
        };
        let members: Vec<Member> = set.members.iter().cloned().map(|member| Member { fixed: false, ..member }).collect();
        check_members(&members).map_err(|error| CoreError::Invalid(error.to_string()))?;
        check_change(&members_of(&known), &members).map_err(|error| CoreError::Invalid(error.to_string()))?;
        self.check_one_workspace(&members)?;
        let record =
            MultiProjectRecord { name: set.name.trim().to_owned(), members: members.iter().map(record_of).collect(), ..known };
        self.store.set_multi_project(&record).await?;
        self.lay_out_multi(&record)?;
        self.hold_multi(record).await;
        let repo = set.repo.clone();
        Ok(self.push_members(SetMembers { members, ..set }, repo))
    }

    /// Holds `record`, kept in the store already, on this side and the
    /// other: the files' side starts the project's threads (ADR 0169).
    async fn hold_multi(&mut self, record: MultiProjectRecord) {
        self.multi_projects.insert(record.project.clone(), record.clone());
        if self.side == Some(crate::log_hub::Side::Agent) {
            self.send_files("multi-repo project", move |files| {
                Box::pin(async move {
                    files.multi_projects.insert(record.project.clone(), record);
                })
            })
            .await;
        }
    }

    /// Gives a multi-repo project made elsewhere its folder here: a new or
    /// empty one, recorded without git, with each member whose clone is here
    /// linked in it.
    pub(crate) async fn set_multi_folder(&mut self, project: &str, folder: &Path) -> Result<String, CoreError> {
        let mut record = self
            .multi_projects
            .get(project)
            .cloned()
            .ok_or_else(|| CoreError::Invalid(format!("this machine doesn't know the multi-repo project {project}")))?;
        if record.folder.as_deref().is_some_and(Path::is_dir) {
            return Err(CoreError::Invalid(format!("{} already has its folder here", record.name)));
        }
        crate::projects::check_new_folder(folder)?;
        std::fs::create_dir_all(folder)?;
        let repo = self.record_folder(folder)?;
        repo.git(&["config", "silt.project", project], None)?;
        record.folder = Some(repo.root().to_owned());
        self.store.set_multi_project(&record).await?;
        self.lay_out_multi(&record)?;
        self.hold_multi(record).await;
        Ok(project.to_owned())
    }

    /// Keeps the members on the server the project's members sync with, if
    /// any: a project of members kept on this machine stays here.
    fn push_members(&self, set: SetMembers, project: String) -> impl Future<Output = Result<String, CoreError>> + Send + 'static {
        let server =
            set.members.iter().find_map(|member| member.source.project()).and_then(|member| self.server_for_project(member).ok());
        async move {
            if let Some(server) = server {
                server.set_members(&set).await.map_err(|error| CoreError::Invalid(error.to_string()))?;
            }
            Ok(project)
        }
    }

    /// Takes in the multi-repo projects a server lists, keeping this
    /// machine's folder for each.
    pub(crate) async fn keep_listed_multi(&mut self, projects: &[silt_proto::ProjectInfo]) {
        for info in projects.iter().filter(|info| silt_types::is_multi(&info.repo) && !info.members.is_empty()) {
            let folder = self.multi_projects.get(&info.repo).and_then(|known| known.folder.clone());
            let record = MultiProjectRecord {
                project: info.repo.clone(),
                name: info.name.clone(),
                folder,
                members: info.members.iter().map(record_of).collect(),
            };
            if self.multi_projects.get(&info.repo) == Some(&record) {
                continue;
            }
            if let Err(error) = self.store.set_multi_project(&record).await {
                warn!(%error, project = info.repo, "could not keep a server's multi-repo project");
                continue;
            }
            self.hold_multi(record).await;
        }
    }

    /// The multi-repo projects this machine knows, as the web UI lists them.
    pub(crate) fn local_multi_projects(&self) -> Vec<Project> {
        self.multi_projects
            .values()
            .map(|record| Project {
                name: record.name.clone(),
                clone: record.folder.clone(),
                members: members_of(record),
                threads: u32::try_from(
                    self.threads
                        .values()
                        .filter(|thread| thread.repo == record.project && !self.deleted.contains(&thread.id))
                        .count(),
                )
                .unwrap_or(u32::MAX),
                ..crate::projects::project(&record.project)
            })
            .collect()
    }
}

/// A member as a new thread starts it: where its repository and its
/// folder are, the commit it starts from, and its files there.
struct Starting {
    member: Member,
    /// The repository's worktree, or the folder that is the member.
    repo_root: PathBuf,
    /// The folder in the repository the member shows, for a subfolder.
    within: Option<String>,
    commit: silt_types::GitOid,
    branch: Option<String>,
    files: Vec<silt_checkout::ImportFile>,
}

impl Core {
    /// The multi-repo project whose folder holds `cwd`, as given or as its
    /// links resolve: a session started in a member's folder there is the
    /// project's (ADR 0225).
    pub(crate) fn multi_project_at(&self, cwd: &Path) -> Option<MultiProjectRecord> {
        let canonical = silt_os::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
        self.multi_projects
            .values()
            .find(|record| {
                record.folder.as_deref().is_some_and(|folder| {
                    let folder = silt_os::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
                    let inside = |path: &Path| path.starts_with(&folder) && !path.starts_with(folder.join(".silt"));
                    inside(cwd) || inside(&canonical)
                })
            })
            .cloned()
    }

    /// Where a member's repository is here, and the folder of it the
    /// member shows, for a subfolder.
    fn member_place(&self, member: &Member) -> Result<(PathBuf, Option<String>), CoreError> {
        Ok(match &member.source {
            MemberSource::Repository { project } => (self.member_clone(project)?, None),
            MemberSource::Subfolder { project, subfolder } => (self.member_clone(project)?, Some(subfolder.clone())),
            MemberSource::Folder { path } => (PathBuf::from(path), None),
        })
    }

    /// Lays out the project's folder as a Local thread works in it: each
    /// member linked at its folder, and listed for whoever discovers it.
    /// A member whose clone isn't here is left out until it is.
    pub(crate) fn lay_out_multi(&self, record: &MultiProjectRecord) -> Result<(), CoreError> {
        let Some(folder) = &record.folder else {
            return Ok(());
        };
        let mut places = Vec::new();
        for member in members_of(record) {
            let Ok((repo_root, within)) = self.member_place(&member) else {
                continue;
            };
            let repo_root = silt_os::canonicalize(&repo_root).unwrap_or(repo_root);
            let shown = within.as_ref().map_or_else(|| repo_root.clone(), |within| repo_root.join(within));
            link_member(&shown, &folder.join(member.path.as_str()))?;
            places.push(silt_git::MemberPlace { path: member.path, dir: repo_root, within });
        }
        silt_git::write_members(folder, &places)?;
        Ok(())
    }

    fn member_start(&mut self, member: &Member) -> Result<Starting, CoreError> {
        let (repo_root, within) = self.member_place(member)?;
        let repo = match &member.source {
            MemberSource::Folder { .. } => match silt_git::Repo::discover(&repo_root) {
                Ok(repo) if repo.root() == silt_os::canonicalize(&repo_root).unwrap_or_else(|_| repo_root.clone()) => repo,
                _ => self.record_folder(&repo_root)?,
            },
            _ => silt_git::Repo::discover(&repo_root)?,
        };
        let commit = repo.head_commit()?.ok_or_else(|| {
            CoreError::Invalid(format!("{} has no commit to start {} from", repo.root().display(), member.path))
        })?;
        let branch = repo.head_branch()?;
        let prefix = within.as_ref().map(|within| format!("{within}/"));
        let files = repo
            .files_at(commit)?
            .into_iter()
            .filter(|file| file.mode != silt_git::FileMode::Symlink)
            .filter_map(|file| {
                let path = match &prefix {
                    Some(prefix) => file.path.strip_prefix(prefix.as_str())?.to_owned(),
                    None => file.path,
                };
                let executable = file.mode == silt_git::FileMode::Executable;
                Some(silt_checkout::ImportFile { path, oid: file.oid, executable })
            })
            .collect();
        Ok(Starting { member: member.clone(), repo_root: repo.root().to_owned(), within, commit, branch, files })
    }

    /// A new thread of the multi-repo project `record`: its family starts
    /// with the project folder's own genesis and then each member's, and its
    /// checkout holds every member at its folder. In the project's folder
    /// itself, each member linked there, or with `isolated`, in a checkout of
    /// its own, where each repository gets a managed checkout (ADR 0225).
    pub(crate) async fn create_multi_thread(
        &mut self,
        record: &MultiProjectRecord,
        isolated: bool,
        already_ran: bool,
    ) -> Result<crate::sessions::CreatedThread, CoreError> {
        let folder = record
            .folder
            .clone()
            .ok_or_else(|| CoreError::Invalid(format!("{} has no folder on this machine yet", record.name)))?;
        let members = members_of(record);
        let starting: Vec<Starting> = members.iter().map(|member| self.member_start(member)).collect::<Result<_, _>>()?;
        let project_repo = silt_git::Repo::discover(&folder)?;
        let thread = silt_types::ThreadId(uuid::Uuid::now_v7().as_u128());
        let family_id = silt_types::FamilyId(uuid::Uuid::now_v7().as_u128());
        // Its members share one workspace and server, whose home it takes.
        if let Some(first) = starting.first() {
            let clone = silt_git::Repo::discover(&first.repo_root)?;
            let member_project = match &first.member.source {
                MemberSource::Folder { path } => path.clone(),
                source => source.project().unwrap_or_default().to_owned(),
            };
            if let Some(home) = self.new_home_in(&clone, &member_project)? {
                self.set_home(family_id, home).await?;
            }
            let workspace = self.new_family_workspace(&clone, &member_project);
            self.pin_workspace(family_id, &workspace).await?;
        }
        let thread_record = silt_store::ThreadRecord {
            id: thread,
            family: family_id,
            repo_root: folder.clone(),
            repo: record.project.clone(),
            created_ms: crate::core::now_ms(),
            owner: self.own_user_in(family_id),
        };
        self.store.create_thread(&thread_record).await?;
        self.register_thread(&thread_record);
        self.threads.insert(thread, thread_record);

        let mut family = silt_log::Family::new();
        let actor = self.thread_actor(thread);
        let now = crate::core::now_ms();
        let root = project_repo.head_commit()?.map(|commit| (commit, None));
        let mut deltas = silt_checkout::import(&mut family, actor, thread, root, &[], now)?;
        let mut listed_files = Vec::new();
        for start in &starting {
            let source = match &start.member.source {
                MemberSource::Folder { path } => path.clone(),
                source => source.project().unwrap_or_default().to_owned(),
            };
            let member_start = silt_checkout::MemberStart {
                member: start.member.path.clone(),
                source,
                commit: start.commit,
                branch: start.branch.clone(),
                subfolder: start.within.clone(),
            };
            deltas.extend(
                silt_checkout::import_member(&mut family, actor, thread, member_start, &start.files, now)
                    .map_err(|error| CoreError::Invalid(error.to_string()))?,
            );
            listed_files.extend(
                start.files.iter().map(|file| silt_checkout::ImportFile {
                    path: format!("{}/{}", start.member.path, file.path),
                    ..file.clone()
                }),
            );
        }
        let by = crate::log_hub::By { side: self.side, projected: true };
        self.log.commit(by, family_id, &deltas, self.store.append_deltas(family_id, &deltas)).await?;
        self.families.insert(family_id, family);
        self.announce_family(family_id, &deltas);

        let checkout_path = if isolated {
            let checkout = folder.join(".silt").join("checkouts").join(thread.to_string());
            std::fs::create_dir_all(&checkout)?;
            self.record_folder(&checkout)?;
            checkout
        } else {
            folder.clone()
        };
        let placing: Vec<Placing> = starting
            .iter()
            .map(|start| Placing {
                path: start.member.path.clone(),
                is_folder: matches!(start.member.source, MemberSource::Folder { .. }),
                repo_root: start.repo_root.clone(),
                within: start.within.clone(),
                commit: start.commit,
            })
            .collect();
        let places = place_members(&checkout_path, &thread.to_string(), &placing, isolated)?;
        silt_git::write_members(&checkout_path, &places)?;
        let checkout = self.bind_checkout(thread, &checkout_path, isolated).await?;
        let checkout_id = checkout.id;
        self.start_checkout(checkout, std::collections::BTreeMap::new())?;
        let listed = self.list_first(checkout_id, &listed_files).await?;
        self.importing = !already_ran;
        let scanned = match (already_ran, self.resident) {
            (true, true) => {
                self.found_by.insert(checkout_id, self.author_for(checkout_id));
                self.defer_first_capture(checkout_id, &listed).await
            }
            (true, false) => self.rescan(checkout_id).await,
            (false, true) => self.defer_first_capture(checkout_id, &listed).await,
            (false, false) => self.capture_first_here(checkout_id, &listed).await,
        };
        self.importing = false;
        scanned?;
        let repo = silt_git::Repo::discover(&checkout_path)?;
        Ok(crate::sessions::CreatedThread {
            thread,
            family: family_id,
            checkout_id,
            checkout: checkout_path.clone(),
            agent_cwd: checkout_path,
            repo,
            head: None,
        })
    }
}

impl Core {
    /// Records each member's new commit in a multi-repo project's checkout:
    /// its `MemberCommitted`, the commit kept from git's collection in the
    /// member's repository, and a bundle of what its origin lacks.
    pub(crate) async fn check_member_commits(&mut self, id: silt_store::CheckoutId) -> Result<(), CoreError> {
        let Some(checkout) = self.checkouts.get(&id) else {
            return Ok(());
        };
        if checkout.repo.members().is_empty() {
            return Ok(());
        }
        let (family_id, thread) = (checkout.family, checkout.record.thread);
        if self.unheld(family_id) {
            return Ok(());
        }
        let heads: Vec<_> = checkout
            .repo
            .members()
            .iter()
            .filter_map(|member| {
                let head = member.repo.head_commit().ok()??;
                Some((member.path.clone(), head, member.repo.head_branch().ok().flatten(), member.repo.root().to_owned()))
            })
            .collect();
        for (member, head, branch, root) in heads {
            let key = (id, member.clone());
            if self.member_heads.get(&key) == Some(&head) {
                continue;
            }
            let known = self.member_heads.get(&key).copied().or_else(|| self.recorded_member_commit(family_id, thread, &member));
            if known != Some(head) {
                let actor = self.files_actor(thread);
                let family = self.families.get_mut(&family_id).ok_or(CoreError::NotProjected(family_id))?;
                let op = silt_log::Op::Git(silt_log::GitOp::MemberCommitted { member: member.clone(), commit: head, branch });
                let delta =
                    family.delta(actor, thread, silt_log::Author::User, crate::core::now_ms(), family.thread_head(thread), op);
                family.apply(delta.clone(), &mut std::collections::HashMap::new())?;
                self.persist(family_id, &[delta]).await?;
                silt_git::Repo::discover(&root)?.protect(&format!("{thread}-{member}"), head)?;
                self.record_member_bundle(family_id, thread, &member, root, head, known).await?;
            }
            self.member_heads.insert(key, head);
        }
        Ok(())
    }

    /// The member's last commit the thread has recorded: its genesis, or a
    /// commit since.
    fn recorded_member_commit(
        &self,
        family_id: silt_types::FamilyId,
        thread: silt_types::ThreadId,
        member: &silt_types::MemberPath,
    ) -> Option<silt_types::GitOid> {
        let family = self.viewed(family_id)?;
        let seen = family.graph().version_vector(&family.thread_head(thread));
        family
            .commit_marks()
            .iter()
            .rev()
            .find(|mark| mark.member.as_ref() == Some(member) && seen.contains(mark.delta))
            .map(|mark| mark.commit)
    }

    /// [`Core::record_bundle`] for a member, in its own repository.
    async fn record_member_bundle(
        &mut self,
        family_id: silt_types::FamilyId,
        thread: silt_types::ThreadId,
        member: &silt_types::MemberPath,
        root: PathBuf,
        commit: silt_types::GitOid,
        known: Option<silt_types::GitOid>,
    ) -> Result<(), CoreError> {
        let known: Vec<_> = known.into_iter().collect();
        let bundled = tokio::task::spawn_blocking(move || silt_git::Repo::discover(&root)?.bundle(commit, &known)).await?;
        let Some(bytes) = bundled? else {
            return Ok(());
        };
        let blob = self.store.blobs().put(&bytes).await?;
        let actor = self.files_actor(thread);
        let family = self.families.get_mut(&family_id).ok_or(CoreError::NotProjected(family_id))?;
        let op = silt_log::Op::Git(silt_log::GitOp::MemberBundle { member: member.clone(), commits: vec![commit], blob });
        let delta = family.delta(actor, thread, silt_log::Author::Import, crate::core::now_ms(), family.thread_head(thread), op);
        family.apply(delta.clone(), &mut std::collections::HashMap::new())?;
        self.persist(family_id, &[delta]).await?;
        Ok(())
    }
}

/// A member as it's put in a checkout.
pub(crate) struct Placing {
    pub(crate) path: silt_types::MemberPath,
    /// A folder without git, worked in where it is (ADR 0147).
    pub(crate) is_folder: bool,
    /// The repository's worktree, or the folder.
    pub(crate) repo_root: PathBuf,
    pub(crate) within: Option<String>,
    pub(crate) commit: silt_types::GitOid,
}

/// Puts each member at its folder in `checkout`: with `isolated`, a
/// repository's own managed checkout there, else a link to its clone; a
/// subfolder's link goes to the folder in its repository, and a folder's
/// to the folder itself, as a folder is worked in where it is (ADR 0147).
pub(crate) fn place_members(
    checkout: &Path,
    thread: &str,
    members: &[Placing],
    isolated: bool,
) -> Result<Vec<silt_git::MemberPlace>, CoreError> {
    let mut places = Vec::new();
    for member in members {
        let at = checkout.join(member.path.as_str());
        let dir = if isolated && !member.is_folder {
            let clone = silt_git::Repo::discover(&member.repo_root)?;
            let id = format!("{thread}-{}", member.path);
            let place = match &member.within {
                None => at.clone(),
                Some(_) => silt_git::member_checkouts(checkout).join(member.path.as_str()),
            };
            clone.create_managed_checkout(&id, member.commit, Some(place))?.path
        } else {
            member.repo_root.clone()
        };
        let shown = match &member.within {
            Some(within) => dir.join(within),
            None => dir.clone(),
        };
        if shown != at {
            link_member(&shown, &at)?;
        }
        places.push(silt_git::MemberPlace { path: member.path.clone(), dir, within: member.within.clone() });
    }
    Ok(places)
}

/// Links `at` to `target`, unless it already is that link; anything else
/// there is the person's, and left alone.
fn link_member(target: &Path, at: &Path) -> Result<(), CoreError> {
    match std::fs::read_link(at) {
        Ok(existing) if existing == target => return Ok(()),
        Ok(_) | Err(_) if at.symlink_metadata().is_ok() => {
            return Err(CoreError::Invalid(format!("{} is already there; move it to make room for the member", at.display())));
        }
        _ => {}
    }
    silt_os::link(target, at).map_err(CoreError::from)
}

#[cfg(test)]
mod tests {
    use silt_types::MemberPath;

    use super::*;

    #[test]
    fn members_are_kept_as_they_were_made() {
        for source in [
            MemberSource::Repository { project: "github.com/acme/api".into() },
            MemberSource::Folder { path: "/home/me/designs".into() },
            MemberSource::Subfolder { project: "github.com/acme/libs".into(), subfolder: "packages/js-sdk".into() },
        ] {
            let member = Member { path: MemberPath::new("m").expect("valid"), source, fixed: true };
            assert_eq!(member_of(&record_of(&member)), Some(member));
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git").args(args).current_dir(dir).status().expect("runs git");
        assert!(status.success(), "git {args:?}");
    }

    fn clone_of(remote: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(dir.path(), &["remote", "add", "origin", &format!("https://example.invalid/{remote}.git")]);
        dir
    }

    #[tokio::test]
    async fn a_multi_repo_project_is_made_from_clones_here_and_kept() {
        let data = tempfile::tempdir().expect("temp dir");
        let (api, web, code) = (clone_of("api"), clone_of("web"), tempfile::tempdir().expect("temp dir"));
        let store = silt_store::Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = tokio::sync::mpsc::unbounded_channel();
        let mut core = Core::load(store, silt_types::ActorId(1), data.path(), events).await.expect("loads");
        core.add_clone(api.path()).await.expect("adds");
        core.add_clone(web.path()).await.expect("adds");
        let member = |path: &str, project: &str| Member {
            path: MemberPath::new(path).expect("valid"),
            source: MemberSource::Repository { project: project.into() },
            fixed: true,
        };
        let members = vec![member("api", "example.invalid/api"), member("web", "example.invalid/web")];

        let missing = vec![member("api", "example.invalid/api"), member("docs", "example.invalid/docs")];
        let refused = core.make_multi_project("checkout", &code.path().join("refused"), missing).await.err();
        assert!(refused.is_some_and(|error| error.to_string().contains("no clone")), "a member must be here");
        assert!(!code.path().join("refused").exists(), "and nothing is made");

        let folder = code.path().join("checkout");
        let made = core.make_multi_project("checkout", &folder, members).await.expect("makes");
        let project = made.await.expect("no server to keep it on");
        assert!(silt_types::is_multi(&project));
        assert!(folder.is_dir() && !folder.join(".git").exists(), "recorded without git (ADR 0147)");
        let listed = core.local_multi_projects();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].name.as_str(), listed[0].members.len()), ("checkout", 2));
        assert!(listed[0].members.iter().all(|member| !member.fixed), "a member's fixed mark is the server's to say");

        drop(core);
        let store = silt_store::Store::open(data.path()).await.expect("opens");
        let (events, _inbox) = tokio::sync::mpsc::unbounded_channel();
        let core = Core::load(store, silt_types::ActorId(1), data.path(), events).await.expect("loads");
        assert_eq!(core.local_multi_projects(), listed, "kept across a restart");
    }
}
