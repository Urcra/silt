//! A multi-repo project's checkout: a folder holding its members, each a
//! repository of its own or a folder in one (ADR 0225). The checkout says
//! where each member is in `.silt/members`, so whoever discovers it routes
//! each path to the member that has it.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use silt_types::MemberPath;

use crate::{GitError, Repo};

/// Where a checkout lists its members, relative to its root.
pub const MEMBERS_FILE: &str = ".silt/members";

/// Where a thread's own checkout keeps the managed checkouts of members that
/// are folders in a repository, whose folder links into one (ADR 0225).
pub const MEMBER_CHECKOUTS: &str = ".silt/member-checkouts";

/// Where `root` lists its members, joined a part at a time, so the path
/// reads the same as others the system gives on Windows too.
pub fn members_file(root: &Path) -> PathBuf {
    root.join(".silt").join("members")
}

/// Where `root` keeps [`MEMBER_CHECKOUTS`], as [`members_file`].
pub fn member_checkouts(root: &Path) -> PathBuf {
    root.join(".silt").join("member-checkouts")
}

/// Where a member's files are: `dir` is the worktree of its repository,
/// or the folder it is, and `within` the folder in that repository its
/// folder in the checkout shows, for a member that is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberPlace {
    pub path: MemberPath,
    pub dir: PathBuf,
    pub within: Option<String>,
}

/// Writes the checkout's list of members: a line each, its folder, the
/// folder within its repository or nothing, and where it is, by tabs.
pub fn write_members(root: &Path, places: &[MemberPlace]) -> std::io::Result<()> {
    let file = members_file(root);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut text = String::new();
    for place in places {
        let within = place.within.as_deref().unwrap_or_default();
        text.push_str(&format!("{}\t{within}\t{}\n", place.path, place.dir.display()));
    }
    std::fs::write(file, text)
}

/// The checkout's members, if it lists any. A line that doesn't read as
/// one is left out: the file is Silt's own, but a person may edit it.
pub fn read_members(root: &Path) -> Option<Vec<MemberPlace>> {
    let text = std::fs::read_to_string(members_file(root)).ok()?;
    let places: Vec<MemberPlace> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let path = MemberPath::new(parts.next()?).ok()?;
            let within = Some(parts.next()?).filter(|within| !within.is_empty()).map(str::to_owned);
            if within.as_deref().is_some_and(|within| !is_inside(within)) {
                return None;
            }
            let dir = PathBuf::from(parts.next()?);
            dir.is_absolute().then_some(MemberPlace { path, dir, within })
        })
        .collect();
    (!places.is_empty()).then_some(places)
}

/// Whether `within` names a folder inside a repository: relative, with no
/// empty, `.` or `..` part.
fn is_inside(within: &str) -> bool {
    within.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

/// A member of a multi-repo project's checkout, opened.
pub struct MemberRepo {
    pub path: MemberPath,
    pub repo: Repo,
    pub within: Option<String>,
}

impl MemberRepo {
    /// The path in the member's repository of `rest`, a path in its folder.
    pub fn repo_path<'a>(&self, rest: &'a str) -> Cow<'a, str> {
        match (&self.within, rest.is_empty()) {
            (Some(within), true) => Cow::Owned(within.clone()),
            (Some(within), false) => Cow::Owned(format!("{within}/{rest}")),
            (None, _) => Cow::Borrowed(rest),
        }
    }

    /// The checkout's path of `path`, a path in the member's repository, if
    /// it's in the member's folder.
    pub fn checkout_path(&self, path: &str) -> Option<String> {
        let rest = match &self.within {
            Some(within) => path.strip_prefix(within.as_str())?.strip_prefix('/')?,
            None => path,
        };
        Some(format!("{}/{rest}", self.path))
    }
}

impl Repo {
    /// Opens the members `root` lists, each as its own repository: a member
    /// that can't be opened is an error, so a checkout is never read with
    /// a member missing.
    pub(crate) fn open_members(root: &Path, folders: &Path) -> Result<Vec<MemberRepo>, GitError> {
        let Some(places) = read_members(root) else {
            return Ok(Vec::new());
        };
        places
            .into_iter()
            .map(|place| {
                let repo = Repo::discover_alone(&place.dir, folders)?;
                Ok(MemberRepo { path: place.path, repo, within: place.within })
            })
            .collect()
    }

    /// The members of a multi-repo project's checkout; none otherwise.
    pub fn members(&self) -> &[MemberRepo] {
        &self.members
    }

    /// The member that has `path`, a path in the checkout, and the path in
    /// its repository.
    pub fn member_of<'a>(&self, path: &'a str) -> Option<(&MemberRepo, Cow<'a, str>)> {
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        let member = self.members.iter().find(|member| member.path.as_str() == first)?;
        Some((member, member.repo_path(rest)))
    }

    /// Whether `path` is the checkout's own, in no member's folder.
    /// The list of members and the threads' checkouts are Silt's, not the
    /// project's.
    pub(crate) fn is_own(&self, path: &str) -> bool {
        let first = path.split('/').next().unwrap_or(path);
        let under = |dir: &str| path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'));
        let silts = path == MEMBERS_FILE || under(".silt/checkouts") || under(MEMBER_CHECKOUTS);
        !silts && !self.members.iter().any(|member| member.path.as_str() == first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_members_file_reads_back_and_skips_what_isnt_a_member() {
        let dir = tempfile::tempdir().expect("temp dir");
        let places = vec![
            MemberPlace { path: MemberPath::new("api").expect("valid"), dir: dir.path().join("api"), within: None },
            MemberPlace {
                path: MemberPath::new("sdk").expect("valid"),
                dir: dir.path().join("libs with\ttab"),
                within: Some("packages/js-sdk".into()),
            },
        ];
        write_members(dir.path(), &places).expect("writes");
        assert_eq!(read_members(dir.path()), Some(places.clone()));

        let mut text = std::fs::read_to_string(members_file(dir.path())).expect("reads");
        text.push_str("../up\t\t/x\nweb\t../etc\t/x\nrel\t\trelative/dir\n");
        std::fs::write(members_file(dir.path()), text).expect("writes");
        assert_eq!(read_members(dir.path()), Some(places), "escapes and relative folders are left out");
    }

    #[test]
    fn paths_move_between_a_members_folder_and_its_repository() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::process::Command::new("git").args(["init", "-q"]).current_dir(dir.path()).status().expect("git");
        let repo = Repo::discover_alone(dir.path(), &dir.path().join("folders")).expect("opens");
        let sdk = MemberRepo { path: MemberPath::new("sdk").expect("valid"), repo, within: Some("packages/js-sdk".into()) };
        assert_eq!(sdk.repo_path("src/index.ts"), "packages/js-sdk/src/index.ts");
        assert_eq!(sdk.repo_path(""), "packages/js-sdk");
        assert_eq!(sdk.checkout_path("packages/js-sdk/src/index.ts").as_deref(), Some("sdk/src/index.ts"));
        assert_eq!(sdk.checkout_path("packages/js-sdkx/a"), None);
        assert_eq!(sdk.checkout_path("README.md"), None);
    }
}
