//! Multi-repo projects' members, as the server keeps them, the daemon makes
//! them and the web UI shows them (ADR 0225).

use serde::{Deserialize, Serialize};
use silt_types::MemberPath;

/// The most members a multi-repo project holds: each one is a checkout, a
/// watched tree and a git directory mounted in the sandbox.
pub const MAX_MEMBERS: usize = 16;

/// What a member of a multi-repo project is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemberSource {
    /// A project that is a repository, by its key: its normalized remote,
    /// or its folder without one (ADR 0053).
    Repository { project: String },
    /// A folder without git, by its normalized path (ADR 0147).
    Folder { path: String },
    /// A folder inside a repository project, such as a package of a monorepo.
    Subfolder { project: String, subfolder: String },
}

impl MemberSource {
    /// The project whose clone holds the member, for a repository or a
    /// subfolder of one.
    pub fn project(&self) -> Option<&str> {
        match self {
            Self::Repository { project } | Self::Subfolder { project, .. } => Some(project),
            Self::Folder { .. } => None,
        }
    }

    /// The folder inside its repository, for a subfolder.
    pub fn subfolder(&self) -> Option<&str> {
        match self {
            Self::Subfolder { subfolder, .. } => Some(subfolder),
            _ => None,
        }
    }
}

/// A member of a multi-repo project: its folder in the project, and what it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Member {
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub path: MemberPath,
    pub source: MemberSource,
    /// Whether a thread already holds the member under its folder, which
    /// then can't change: set by whoever lists the members, never read
    /// from whoever sends them.
    #[serde(default)]
    pub fixed: bool,
}

/// Makes a multi-repo project, or changes its name and members.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SetMembers {
    /// The project's key, `silt:multi/<id>`.
    pub repo: String,
    pub name: String,
    pub members: Vec<Member>,
}

/// Why `next` can't replace the members `now`: a member a thread holds
/// keeps its folder and what it is, though it can be removed. A removed
/// member stays in the threads that have it (ADR 0225).
pub fn check_change(now: &[Member], next: &[Member]) -> Result<(), MembersError> {
    for held in now.iter().filter(|member| member.fixed) {
        if let Some(same) = next.iter().find(|member| member.path == held.path)
            && same.source != held.source
        {
            return Err(MembersError::Fixed(held.path.clone()));
        }
        if let Some(moved) = next.iter().find(|member| member.source == held.source)
            && moved.path != held.path
        {
            return Err(MembersError::Fixed(held.path.clone()));
        }
    }
    Ok(())
}

/// Why a set of members can't be a multi-repo project's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MembersError {
    #[error("a multi-repo project needs at least one member")]
    Empty,
    #[error("a multi-repo project holds at most {MAX_MEMBERS} members")]
    TooMany,
    #[error("two members can't share the folder {0}, whatever its letters' case")]
    SamePath(MemberPath),
    #[error("{0} is a member twice")]
    SameSource(String),
    #[error("{0:?} is not a folder inside a repository")]
    Subfolder(String),
    #[error("a member can't be another multi-repo project or chats: {0}")]
    NotARepository(String),
    #[error("{0} is in a thread already, so its folder and what it is stay as they are; it can still be removed")]
    Fixed(MemberPath),
}

/// Checks a multi-repo project's members: what the server and the daemon
/// both hold them to, whoever sent them.
pub fn check_members(members: &[Member]) -> Result<(), MembersError> {
    if members.is_empty() {
        return Err(MembersError::Empty);
    }
    if members.len() > MAX_MEMBERS {
        return Err(MembersError::TooMany);
    }
    for (index, member) in members.iter().enumerate() {
        if members[..index].iter().any(|other| other.path.clashes(&member.path)) {
            return Err(MembersError::SamePath(member.path.clone()));
        }
        if members[..index].iter().any(|other| other.source == member.source) {
            return Err(MembersError::SameSource(source_name(&member.source)));
        }
        if let Some(project) = member.source.project()
            && (silt_types::is_multi(project) || silt_types::is_personal(project) || project.is_empty())
        {
            return Err(MembersError::NotARepository(project.to_owned()));
        }
        if let Some(subfolder) = member.source.subfolder()
            && !silt_log::is_subfolder(subfolder)
        {
            return Err(MembersError::Subfolder(subfolder.to_owned()));
        }
    }
    Ok(())
}

fn source_name(source: &MemberSource) -> String {
    match source {
        MemberSource::Repository { project } => project.clone(),
        MemberSource::Folder { path } => path.clone(),
        MemberSource::Subfolder { project, subfolder } => format!("{project} › {subfolder}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(path: &str, source: MemberSource) -> Member {
        Member { path: MemberPath::new(path).expect("valid"), source, fixed: false }
    }

    fn repo(project: &str) -> MemberSource {
        MemberSource::Repository { project: project.into() }
    }

    #[test]
    fn members_need_their_own_folders_and_sources() {
        let sdk = MemberSource::Subfolder { project: "github.com/acme/libs".into(), subfolder: "packages/js-sdk".into() };
        let good =
            [member("api", repo("github.com/acme/api")), member("web", repo("github.com/acme/web")), member("sdk", sdk.clone())];
        assert_eq!(check_members(&good), Ok(()));
        assert_eq!(check_members(&[]), Err(MembersError::Empty));
        let same_path = [member("api", repo("github.com/acme/api")), member("API", repo("github.com/acme/web"))];
        assert!(matches!(check_members(&same_path), Err(MembersError::SamePath(_))));
        let same_source = [member("a", sdk.clone()), member("b", sdk)];
        assert!(matches!(check_members(&same_source), Err(MembersError::SameSource(_))));
        let escape =
            [member("a", MemberSource::Subfolder { project: "github.com/acme/libs".into(), subfolder: "../etc".into() })];
        assert!(matches!(check_members(&escape), Err(MembersError::Subfolder(_))));
        for project in ["silt:chats", "silt:multi/0123456789abcdef0123456789abcdef", ""] {
            assert!(matches!(check_members(&[member("a", repo(project))]), Err(MembersError::NotARepository(_))), "{project}");
        }
        let many: Vec<_> = (0..=MAX_MEMBERS).map(|n| member(&format!("m{n}"), repo(&format!("github.com/acme/{n}")))).collect();
        assert_eq!(check_members(&many), Err(MembersError::TooMany));
    }

    #[test]
    fn members_read_as_the_web_ui_sends_them() {
        let json =
            r#"{"path":"sdk","source":{"kind":"subfolder","project":"github.com/acme/libs","subfolder":"packages/js-sdk"}}"#;
        let read: Member = serde_json::from_str(json).expect("reads");
        assert_eq!(read.source.subfolder(), Some("packages/js-sdk"));
        assert!(serde_json::from_str::<Member>(r#"{"path":"../x","source":{"kind":"folder","path":"/x"}}"#).is_err());
    }

    #[test]
    fn a_member_a_thread_holds_keeps_its_folder_and_source() {
        let api = repo("github.com/acme/api");
        let held = Member { fixed: true, ..member("api", api.clone()) };
        let fresh = member("web", repo("github.com/acme/web"));
        let now = [held.clone(), fresh.clone()];
        assert_eq!(
            check_change(&now, &[held.clone(), member("site", repo("github.com/acme/web"))]),
            Ok(()),
            "a fresh one renames"
        );
        assert_eq!(check_change(&now, std::slice::from_ref(&fresh)), Ok(()), "a held one is removed");
        assert!(matches!(check_change(&now, &[member("backend", api)]), Err(MembersError::Fixed(_))));
        assert!(matches!(check_change(&now, &[member("api", repo("github.com/acme/other"))]), Err(MembersError::Fixed(_))));
    }
}
