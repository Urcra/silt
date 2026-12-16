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
        self.multi_projects.insert(project.clone(), record);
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
        self.multi_projects.insert(set.repo.clone(), record);
        let repo = set.repo.clone();
        Ok(self.push_members(SetMembers { members, ..set }, repo))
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
            self.multi_projects.insert(info.repo.clone(), record);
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
                ..crate::projects::project(&record.project)
            })
            .collect()
    }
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
