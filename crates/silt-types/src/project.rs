use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ProjectId;

/// What starts the key of a multi-repo project (ADR 0225). Like [`crate::CHATS`],
/// it has `:` before its first `/`, which no remote or folder normalizes to.
const MULTI: &str = "silt:multi/";

/// The key of the multi-repo project `id`, where a repository's project would
/// have its normalized remote.
pub fn multi_project(id: ProjectId) -> String {
    format!("{MULTI}{id}")
}

/// The multi-repo project `project` names, if it names one.
pub fn multi_of(project: &str) -> Option<ProjectId> {
    project.strip_prefix(MULTI)?.parse().ok()
}

/// Whether `project` is a multi-repo project's key.
pub fn is_multi(project: &str) -> bool {
    multi_of(project).is_some()
}

/// A member's folder in a multi-repo project: one plain path segment, so it
/// can become a file name and a git argument as it is (ADR 0016, ADR 0225).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MemberPath(String);

/// Why a string can't be a member's path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a member's folder is 1 to 64 letters, digits, `.`, `_` or `-`, not starting with `.` or `-`: {0:?}")]
pub struct BadMemberPath(pub String);

impl MemberPath {
    pub const MAX: usize = 64;

    pub fn new(path: impl Into<String>) -> Result<Self, BadMemberPath> {
        let path = path.into();
        let plain = path.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        let leads = path.starts_with(['.', '-']);
        if path.is_empty() || path.len() > Self::MAX || !plain || leads {
            return Err(BadMemberPath(path));
        }
        Ok(Self(path))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the two would be one folder on a filesystem that ignores case.
    pub fn clashes(&self, other: &MemberPath) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }

    /// The member and the rest of `path`, if `path` is in a member's folder.
    pub fn split(path: &str) -> Option<(MemberPath, &str)> {
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        Some((MemberPath::new(first).ok()?, rest))
    }
}

impl fmt::Display for MemberPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for MemberPath {
    type Err = BadMemberPath;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl AsRef<str> for MemberPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Serialize for MemberPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for MemberPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let path = String::deserialize(deserializer)?;
        Self::new(path).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_project_keys_round_trip_and_name_no_repository() {
        let id = ProjectId(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let key = multi_project(id);
        assert_eq!(key, "silt:multi/0123456789abcdef0123456789abcdef");
        assert_eq!(multi_of(&key), Some(id));
        for other in [
            "github.com/acme/api",
            "/home/me/code/app",
            "silt:chats",
            "silt:multi/",
            "silt:multi/xyz",
            "multi/0123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(multi_of(other), None, "{other}");
        }
    }

    #[test]
    fn member_paths_are_one_plain_segment() {
        for good in ["api", "web", "js-sdk", "v2.api", "a_b", "A"] {
            assert!(MemberPath::new(good).is_ok(), "{good}");
        }
        let long = "a".repeat(MemberPath::MAX + 1);
        for bad in ["", ".", "..", ".git", ".silt", "-rf", "a/b", "a\\b", "a b", "é", "a\nb", long.as_str()] {
            assert!(MemberPath::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_member_path_is_checked_when_read_from_a_peer() {
        let bytes = postcard::to_allocvec(&"..".to_owned()).expect("encodes");
        assert!(postcard::from_bytes::<MemberPath>(&bytes).is_err());
        let api = MemberPath::new("api").expect("valid");
        let bytes = postcard::to_allocvec(&api).expect("encodes");
        assert_eq!(postcard::from_bytes::<MemberPath>(&bytes).expect("decodes"), api);
    }

    #[test]
    fn paths_split_at_their_member() {
        let (member, rest) = MemberPath::split("api/src/main.rs").expect("in a member");
        assert_eq!((member.as_str(), rest), ("api", "src/main.rs"));
        assert_eq!(MemberPath::split("api").map(|(m, r)| (m.0, r)), Some(("api".into(), "")));
        assert!(MemberPath::split(".plan.md").is_none());
        assert!(MemberPath::new("API").expect("valid").clashes(&MemberPath::new("api").expect("valid")));
    }
}
