use std::collections::BTreeMap;

use silt_crdt::{InodeId, InodeKind, Parent};
use silt_log::{Author, Content, Delta, Family, GitOp, LogError, Op};
use silt_types::{ActorId, GitOid, MemberPath, ThreadId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportFile {
    pub path: String,
    pub oid: GitOid,
    pub executable: bool,
}

/// Starts a family's files as `commit`'s tree: a genesis marker, then one
/// create per directory and file. Files stay lazy git blobs until edited.
pub fn import(
    family: &mut Family,
    actor: ActorId,
    thread: ThreadId,
    commit: Option<(GitOid, Option<String>)>,
    files: &[ImportFile],
    time_ms: i64,
) -> Result<Vec<Delta>, LogError> {
    let genesis = commit.map(|(commit, branch)| GitOp::Genesis { commit, branch });
    import_under(family, actor, thread, genesis, None, files, time_ms)
}

/// A member of a multi-repo project, as it starts in a thread (ADR 0225).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberStart {
    pub member: MemberPath,
    /// The repository project's key, or the folder's normalized path.
    pub source: String,
    pub commit: GitOid,
    pub branch: Option<String>,
    /// The folder of the repository the member is, if it isn't all of it.
    pub subfolder: Option<String>,
}

/// Starts a member's files in its folder at the family's root: its genesis,
/// the folder, then `files`, which are relative to the member's folder.
/// Refused when a file or folder of that name is already at the root.
pub fn import_member(
    family: &mut Family,
    actor: ActorId,
    thread: ThreadId,
    start: MemberStart,
    files: &[ImportFile],
    time_ms: i64,
) -> Result<Vec<Delta>, ImportError> {
    let name = start.member.as_str();
    // Any thread's file there would meet the folder when merged, so the
    // whole family's tree is asked rather than this thread's.
    let taken = family.tree().paths().keys().any(|path| path.split('/').next().is_some_and(|top| top.eq_ignore_ascii_case(name)));
    if taken {
        return Err(ImportError::Taken(start.member));
    }
    let genesis = GitOp::MemberGenesis {
        member: start.member.clone(),
        source: start.source,
        commit: start.commit,
        branch: start.branch,
        subfolder: start.subfolder,
    };
    Ok(import_under(family, actor, thread, Some(genesis), Some(name), files, time_ms)?)
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("the thread already has a file or folder named {0} at its root")]
    Taken(MemberPath),
    #[error(transparent)]
    Log(#[from] LogError),
}

fn import_under(
    family: &mut Family,
    actor: ActorId,
    thread: ThreadId,
    genesis: Option<GitOp>,
    folder: Option<&str>,
    files: &[ImportFile],
    time_ms: i64,
) -> Result<Vec<Delta>, LogError> {
    let mut deltas = Vec::new();
    let mut push = |family: &mut Family, op: Op| -> Result<InodeId, LogError> {
        let delta = family.delta(actor, thread, Author::Import, time_ms, family.thread_head(thread), op);
        let id = delta.span.first();
        family.apply(delta.clone(), &mut std::collections::HashMap::new())?;
        deltas.push(delta);
        Ok(InodeId(id))
    };
    if let Some(genesis) = genesis {
        push(family, Op::Git(genesis))?;
    }
    let root = match folder {
        Some(name) => Parent::Dir(push(
            family,
            Op::Create {
                kind: InodeKind::Dir,
                parent: Parent::Root,
                name: name.to_owned(),
                content: Content::Empty,
                executable: false,
            },
        )?),
        None => Parent::Root,
    };
    let mut dirs: BTreeMap<String, InodeId> = BTreeMap::new();
    for file in files {
        let mut parent = root;
        let mut components: Vec<&str> = file.path.split('/').collect();
        let name = components.pop().expect("split yields at least one component");
        let mut prefix = String::new();
        for component in components {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            let dir = match dirs.get(&prefix) {
                Some(dir) => *dir,
                None => {
                    let dir = push(
                        family,
                        Op::Create {
                            kind: InodeKind::Dir,
                            parent,
                            name: component.to_owned(),
                            content: Content::Empty,
                            executable: false,
                        },
                    )?;
                    dirs.insert(prefix.clone(), dir);
                    dir
                }
            };
            parent = Parent::Dir(dir);
        }
        push(
            family,
            Op::Create {
                kind: InodeKind::File,
                parent,
                name: name.to_owned(),
                content: Content::GitText(file.oid),
                executable: file.executable,
            },
        )?;
    }
    Ok(deltas)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> ImportFile {
        ImportFile { path: path.into(), oid: GitOid([9; 20]), executable: false }
    }

    #[test]
    fn a_member_starts_in_its_folder_at_the_root() {
        let (actor, thread) = (ActorId(1), ThreadId(1));
        let mut family = Family::new();
        import(&mut family, actor, thread, Some((GitOid([1; 20]), None)), &[file("PLAN.md")], 0).expect("imports");
        let api = MemberPath::new("api").expect("valid");
        let start = MemberStart {
            member: api.clone(),
            source: "github.com/acme/api".into(),
            commit: GitOid([2; 20]),
            branch: Some("main".into()),
            subfolder: None,
        };
        import_member(&mut family, actor, thread, start, &[file("src/main.rs"), file("Cargo.toml")], 0).expect("imports");
        let paths: Vec<String> = family.tree().paths().into_keys().collect();
        assert_eq!(paths, ["PLAN.md", "api", "api/Cargo.toml", "api/src", "api/src/main.rs"]);
        let genesis: Vec<_> = family.commit_marks().iter().filter(|mark| mark.genesis).map(|mark| mark.member.clone()).collect();
        assert_eq!(genesis, [None, Some(api)]);
    }

    #[test]
    fn a_member_never_takes_a_folder_already_there() {
        let (actor, thread) = (ActorId(1), ThreadId(1));
        let mut family = Family::new();
        import(&mut family, actor, thread, None, &[file("Web/index.html")], 0).expect("imports");
        let start = MemberStart {
            source: "github.com/acme/web".into(),
            member: MemberPath::new("web").expect("valid"),
            commit: GitOid([2; 20]),
            branch: None,
            subfolder: None,
        };
        assert!(matches!(import_member(&mut family, actor, thread, start, &[file("a")], 0), Err(ImportError::Taken(_))));
    }
}
