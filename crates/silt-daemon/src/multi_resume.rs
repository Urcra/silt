//! Continuing a multi-repo project's thread on this machine: resumed,
//! forked, or checked out for an agent the web UI starts (ADR 0225).

use std::path::{Path, PathBuf};

use silt_log::{GitOp, Op};
use silt_types::{FamilyId, GitOid, MemberPath, ThreadId};
use tracing::warn;

use crate::core::{Core, CoreError};

/// A member as the thread holds it: what it is, and its last commit.
#[derive(Debug, Clone)]
pub(crate) struct HeldMember {
    pub(crate) path: MemberPath,
    /// A repository project's key, or a folder's path.
    pub(crate) source: String,
    pub(crate) subfolder: Option<String>,
    pub(crate) commit: GitOid,
}

/// A multi-repo thread ready to check out here: its project's folder, and
/// each member with where its repository is on this machine.
pub(crate) struct Prepared {
    pub(crate) folder: PathBuf,
    pub(crate) members: Vec<(HeldMember, PathBuf)>,
}

impl Core {
    /// The members `thread` holds, from their geneses in its log: what each
    /// is comes from the thread, so whatever the project's members are now,
    /// it continues with its own.
    pub(crate) fn held_members(&self, family_id: FamilyId, thread: ThreadId) -> Vec<HeldMember> {
        // Before the family is projected, its thread's own commits are read
        // from the log as it was stored.
        let viewed = self.viewed(family_id);
        let seen = viewed.map(|family| family.graph().version_vector(&family.thread_head(thread)));
        let held_by = |delta: &silt_log::Delta| match &seen {
            Some(seen) => seen.contains(delta.span.first()),
            None => true,
        };
        let mut held: Vec<HeldMember> = Vec::new();
        for delta in self.local_log(family_id).iter().filter(|delta| held_by(delta)) {
            match &delta.op {
                Op::Git(GitOp::MemberGenesis { member, source, subfolder, commit, .. })
                    if !held.iter().any(|known| &known.path == member) =>
                {
                    held.push(HeldMember {
                        path: member.clone(),
                        source: source.clone(),
                        subfolder: subfolder.clone(),
                        commit: *commit,
                    });
                }
                Op::Git(GitOp::MemberCommitted { member, commit, .. }) if seen.is_some() || delta.thread == thread => {
                    if let Some(known) = held.iter_mut().find(|known| &known.path == member) {
                        known.commit = *commit;
                    }
                }
                _ => {}
            }
        }
        held
    }

    /// Gets a multi-repo thread ready here: everything from the server,
    /// each member's last commit in its repository, and a projection. Every
    /// member needs its repository here: the ones missing are named
    /// together, for the person to clone.
    pub(crate) async fn prepare_multi(&mut self, thread: ThreadId) -> Result<Prepared, CoreError> {
        let record = self.threads[&thread].clone();
        let project =
            self.multi_projects.get(&record.repo).cloned().ok_or_else(|| {
                CoreError::Invalid(format!("this machine doesn't know the multi-repo project {} yet", record.repo))
            })?;
        let folder = project.folder.clone().ok_or_else(|| {
            CoreError::Invalid(format!("{} has no folder on this machine yet; choose one for it first", project.name))
        })?;
        self.catch_up(record.family).await?;
        self.fetch_text_bases(record.family).await?;
        let held = self.held_members(record.family, thread);
        let mut missing = Vec::new();
        let mut members = Vec::new();
        for member in held {
            let root = match self.clones.get(&member.source) {
                Some(clone) => clone.clone(),
                None if silt_git::is_folder_project(&member.source) && Path::new(&member.source).is_dir() => {
                    PathBuf::from(&member.source)
                }
                None => {
                    missing.push(format!("{} ({})", member.path, member.source));
                    continue;
                }
            };
            members.push((member, root));
        }
        if !missing.is_empty() {
            return Err(CoreError::Invalid(format!(
                "to continue here, every member needs a clone on this machine; missing: {}",
                missing.join(", ")
            )));
        }
        let repo = silt_git::Repo::discover(&folder)?;
        self.project_family(record.family, &repo)?;
        // Projected, the thread's commits are those it holds, inherited too.
        let held = self.held_members(record.family, thread);
        for (member, root) in &mut members {
            if let Some(found) = held.iter().find(|found| found.path == member.path) {
                member.commit = found.commit;
            }
            let repo = match silt_git::Repo::discover(root) {
                Ok(repo) => repo,
                Err(_) => self.record_folder(root)?,
            };
            self.ensure_member_commit(&repo, record.family, thread, &member.path, member.commit).await?;
        }
        Ok(Prepared { folder, members })
    }

    /// [`Core::ensure_commit`] for a member, from its own bundles.
    async fn ensure_member_commit(
        &self,
        repo: &silt_git::Repo,
        family: FamilyId,
        thread: ThreadId,
        member: &MemberPath,
        commit: GitOid,
    ) -> Result<(), CoreError> {
        if repo.has_commit(commit) {
            return Ok(());
        }
        repo.fetch_origin();
        if repo.has_commit(commit) {
            return Ok(());
        }
        let bundles: Vec<_> = self
            .local_log(family)
            .iter()
            .filter_map(|delta| match &delta.op {
                Op::Git(GitOp::MemberBundle { member: of, commits, blob }) if of == member => Some((commits.clone(), *blob)),
                _ => None,
            })
            .collect();
        let name = format!("{thread}-{member}");
        for (commits, blob) in bundles {
            let bytes = self.blob(family, blob).await?;
            if let Err(error) = repo.fetch_bundle(&bytes, &name) {
                warn!(%error, %member, "could not fetch a member's bundle");
            }
            if commits.contains(&commit) && repo.has_commit(commit) {
                return Ok(());
            }
        }
        if repo.has_commit(commit) {
            Ok(())
        } else {
            Err(CoreError::Invalid(format!("{member}'s commit {commit} is neither on its origin nor in the thread's bundles")))
        }
    }

    /// Makes the place `thread` is checked out in: with `here`, the
    /// project's folder, each member's clone moved to the thread's commit
    /// when it's clean; else a checkout of its own, with a managed checkout
    /// of each repository at its commit.
    pub(crate) fn place_multi(&mut self, thread: ThreadId, prepared: &Prepared, here: bool) -> Result<PathBuf, CoreError> {
        let checkout = if here {
            for (member, root) in &prepared.members {
                let repo = silt_git::Repo::discover(root)?;
                if repo.is_folder() || repo.head_commit()? == Some(member.commit) {
                    continue;
                }
                if !repo.git(&["status", "--porcelain"], None)?.is_empty() {
                    return Err(CoreError::Invalid(format!("--here needs {}'s clone clean, at {}", member.path, root.display())));
                }
                repo.git(&["checkout", "-q", "--detach", &member.commit.to_string()], None)?;
            }
            prepared.folder.clone()
        } else {
            let checkout = prepared.folder.join(".silt").join("checkouts").join(thread.to_string());
            std::fs::create_dir_all(&checkout)?;
            self.record_folder(&checkout)?;
            checkout
        };
        let starting: Vec<crate::multi::Placing> = prepared
            .members
            .iter()
            .map(|(member, root)| crate::multi::Placing {
                path: member.path.clone(),
                is_folder: silt_git::is_folder_project(&member.source) && !self.clones.contains_key(&member.source),
                repo_root: silt_os::canonicalize(root).unwrap_or_else(|_| root.clone()),
                within: member.subfolder.clone(),
                commit: member.commit,
            })
            .collect();
        let places = crate::multi::place_members(&checkout, &thread.to_string(), &starting, !here)?;
        silt_git::write_members(&checkout, &places)?;
        Ok(checkout)
    }
}
