use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::policy::Policy;
use crate::{Preset, WorkspaceDictation};

/// A workspace's id: a slug, as it's used in file and URL paths.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(type = "string"))]
pub struct WorkspaceId(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} isn't a workspace id: lower-case letters, digits and dashes, starting with a letter or digit, at most 40")]
pub struct BadWorkspaceId(String);

impl WorkspaceId {
    pub fn new(id: impl Into<String>) -> Result<Self, BadWorkspaceId> {
        let id = id.into();
        let mut chars = id.chars();
        let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if first_ok && rest_ok && id.len() <= 40 { Ok(Self(id)) } else { Err(BadWorkspaceId(id)) }
    }

    /// The id a name suggests: "Work stuff" is `work-stuff`.
    pub fn from_name(name: &str) -> Result<Self, BadWorkspaceId> {
        let mut slug = String::new();
        for c in name.trim().chars().flat_map(char::to_lowercase) {
            if c.is_ascii_alphanumeric() {
                slug.push(c);
            } else if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
        }
        let slug = slug.trim_end_matches('-');
        Self::new(slug.chars().take(40).collect::<String>().trim_end_matches('-'))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Serialize for WorkspaceId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for WorkspaceId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The server a workspace's threads sync with. A server is one org, whose
/// policy applies in the workspace (ADR 0172).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ServerBinding {
    pub url: String,
}

/// What puts a project in a workspace without the person choosing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case", tag = "kind", content = "pattern")]
pub enum MatchRule {
    /// A project's normalized remote, `/`-separated: `*` is one segment and
    /// a trailing `**` is any number of them (`github.com/acme/*`).
    Remote(String),
    /// A clone at or under this folder, absolute and `/`-separated.
    Folder(String),
}

/// How well a rule matched; the higher, the more specific.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Specificity {
    remote: bool,
    literal_segments: usize,
    exact: bool,
}

impl MatchRule {
    /// A folder rule for `folder`, which already covers everything under
    /// it: a trailing `/*` or `/**`, as one written like a remote pattern
    /// has, means the folder itself.
    pub fn folder(folder: &str) -> Self {
        let mut folder = folder.trim_end_matches('/');
        while let Some(parent) = folder.strip_suffix("/**").or_else(|| folder.strip_suffix("/*")) {
            folder = parent.trim_end_matches('/');
        }
        Self::Folder(folder.to_owned())
    }

    fn matches(&self, project: &str, clone: Option<&str>) -> Option<Specificity> {
        match self {
            Self::Remote(pattern) => remote_matches(pattern, project),
            Self::Folder(folder) => clone.and_then(|clone| folder_matches(folder, clone)),
        }
    }
}

fn remote_matches(pattern: &str, project: &str) -> Option<Specificity> {
    if project.starts_with('/') || (project.contains(':') && !project.contains('/')) {
        return None;
    }
    let pattern: Vec<&str> = pattern.trim_matches('/').split('/').collect();
    let project: Vec<&str> = project.split('/').collect();
    let (last, fixed) = pattern.split_last()?;
    let open = *last == "**";
    let fixed = if open { fixed } else { &pattern[..] };
    if (open && project.len() <= fixed.len()) || (!open && project.len() != fixed.len()) {
        return None;
    }
    let mut literal_segments = 0;
    for (want, have) in fixed.iter().zip(&project) {
        match *want {
            "*" => {}
            "**" => return None,
            want if want.eq_ignore_ascii_case(have) => literal_segments += 1,
            _ => return None,
        }
    }
    Some(Specificity { remote: true, literal_segments, exact: !open && literal_segments == fixed.len() })
}

/// Whether `path`, `/`-separated, is absolute: from the root, or from a
/// Windows drive (`C:/work`).
pub fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/') || (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/')
}

/// Why a folder can't be handed to sandboxes, as far as its name says;
/// the sandbox checks again where it really is when a run starts.
pub fn sandbox_folder_refusal(folder: &str) -> Option<&'static str> {
    let trimmed = folder.trim_end_matches('/');
    if !is_absolute(folder) && !folder.starts_with("~/") {
        return Some("isn't a full path or under `~/`");
    }
    if trimmed.is_empty() || trimmed == "~" || folder.contains("/../") || folder.ends_with("/..") {
        return Some("is the whole machine, your home folder or a path through `..`");
    }
    None
}

fn folder_matches(folder: &str, clone: &str) -> Option<Specificity> {
    let folder = folder.trim_end_matches('/');
    // A drive's paths don't tell case apart.
    let rest = if folder.starts_with('/') {
        clone.strip_prefix(folder)?
    } else {
        let head = clone.get(..folder.len()).filter(|head| head.eq_ignore_ascii_case(folder))?;
        &clone[head.len()..]
    };
    if !(rest.is_empty() || rest.starts_with('/')) || folder.is_empty() {
        return None;
    }
    let literal_segments = folder.split('/').filter(|segment| !segment.is_empty()).count();
    Some(Specificity { remote: false, literal_segments, exact: rest.is_empty() })
}

/// What a new thread starts with in a workspace; the person can change
/// each, within the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Defaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chats_preset: Option<Preset>,
    /// By agent id, as each agent's models and modes are its own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, AgentDefaults>,
    /// The account each agent starts on here, by the agent's rules key
    /// (ADR 0230); the steps of [`crate::Accounts::pick`] decide without one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accounts: BTreeMap<crate::AgentKey, crate::AccountName>,
    /// The design system artifacts are styled with when the project names
    /// none (ADR 0071).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_system: Option<String>,
    /// Who checks commands on Auto for an agent without an auto mode; the
    /// thread's own agent when unset (ADR 0132).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_judge: Option<crate::Judge>,
    /// Files over this many MiB are recorded by path and size, never read;
    /// 100 when unset (ADR 0146).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_limit_mib: Option<u32>,
    /// Deep research defaults for this workspace (ADR 0164).
    #[serde(default, skip_serializing_if = "crate::ResearchDefaults::is_empty")]
    pub research: crate::ResearchDefaults,
}

/// An agent's mode and settings (its model, effort, …) by the ids the
/// agent lists them with; those it no longer lists are left as it says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    /// `None` keeps its threads on this machine.
    #[serde(default)]
    pub server: Option<ServerBinding>,
    #[serde(default)]
    pub rules: Vec<MatchRule>,
    #[serde(default)]
    pub defaults: Defaults,
    /// Given to every agent started in it, such as its own
    /// `CLAUDE_CONFIG_DIR`.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub policy: Policy,
    /// Its own dictation, where it doesn't take the machine's (ADR 0168).
    #[serde(default, skip_serializing_if = "WorkspaceDictation::is_empty")]
    pub dictation: WorkspaceDictation,
    /// Set when its server made it for its org: what the server sets here,
    /// read-only on this machine (ADR 0172).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<OrgPart>,
    /// The org whose workspace this was, once the person left it or was
    /// removed from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<LeftOrg>,
    /// The other servers that claim the project this was resolved for, whose
    /// policies apply too. Never saved.
    #[serde(skip)]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub also_claimed_by: Vec<String>,
}

/// An org a workspace was made for, which the person no longer belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LeftOrg {
    pub server: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub at_ms: i64,
    /// An admin removed them, rather than they left.
    #[serde(default)]
    pub removed: bool,
}

/// The part of an org's workspace its server sets: its name and server, and
/// the remote patterns it claims, which are match rules no choice overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OrgPart {
    #[serde(default)]
    pub claims: Vec<String>,
    /// What the org's admins preselect for new threads, as last fetched: a
    /// default the member hasn't changed follows it (ADR 0172).
    #[serde(default, skip_serializing_if = "Defaults::is_unset")]
    pub defaults: Defaults,
}

impl Defaults {
    /// Whether it sets nothing.
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Takes `now` for each default still as `was` had it, keeping those
    /// the person changed since.
    pub fn follow(&mut self, was: &Self, now: &Self) {
        fn one<T: Clone + PartialEq>(mine: &mut T, was: &T, now: &T) {
            if mine == was {
                mine.clone_from(now);
            }
        }
        one(&mut self.agent, &was.agent, &now.agent);
        one(&mut self.preset, &was.preset, &now.preset);
        one(&mut self.chats_preset, &was.chats_preset, &now.chats_preset);
        one(&mut self.agents, &was.agents, &now.agents);
        one(&mut self.design_system, &was.design_system, &now.design_system);
        one(&mut self.auto_judge, &was.auto_judge, &now.auto_judge);
        one(&mut self.record_limit_mib, &was.record_limit_mib, &now.record_limit_mib);
    }
}

impl Workspace {
    pub fn new(id: WorkspaceId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            server: None,
            rules: Vec::new(),
            defaults: Defaults::default(),
            env: BTreeMap::new(),
            policy: Policy::default(),
            dictation: WorkspaceDictation::default(),
            org: None,
            left: None,
            also_claimed_by: Vec::new(),
        }
    }

    /// The server whose org made this workspace, if one did.
    pub fn org_server(&self) -> Option<&str> {
        self.org.as_ref().and(self.server.as_ref()).map(|binding| binding.url.as_str())
    }

    fn claim_of(&self, project: &str) -> Option<&str> {
        claim_matching(&self.org.as_ref()?.claims, project)
    }
}

/// The first of `claims` that matches `project`'s remote, if one does.
pub fn claim_matching<'a>(claims: &'a [String], project: &str) -> Option<&'a str> {
    claims.iter().find(|claim| remote_matches(claim, project).is_some()).map(String::as_str)
}

/// Why a server can't claim a pattern.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BadClaim {
    #[error("a claim names a remote, such as github.com/acme/*")]
    Empty,
    #[error("{0}: a claim starts with the remote's host, not a wildcard")]
    WildcardHost(String),
    #[error("{0}: `**` goes last, for any number of segments")]
    InnerDoubleStar(String),
    #[error("{0} has an empty segment")]
    EmptySegment(String),
    #[error("{0} and {1} overlap; one server's claims can't")]
    Overlap(String, String),
}

/// `pattern` as a server keeps it, or why it can't be claimed.
pub fn check_claim(pattern: &str) -> Result<String, BadClaim> {
    let pattern = pattern.trim().trim_matches('/').to_ascii_lowercase();
    if pattern.is_empty() {
        return Err(BadClaim::Empty);
    }
    let segments: Vec<&str> = pattern.split('/').collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return Err(BadClaim::EmptySegment(pattern));
    }
    if segments[0].contains('*') {
        return Err(BadClaim::WildcardHost(pattern));
    }
    if segments[..segments.len() - 1].contains(&"**") {
        return Err(BadClaim::InnerDoubleStar(pattern));
    }
    Ok(pattern)
}

/// `claims` checked, kept as a server keeps them, with none overlapping.
pub fn check_claims(claims: &[String]) -> Result<Vec<String>, BadClaim> {
    let mut kept: Vec<String> = Vec::new();
    for claim in claims {
        let claim = check_claim(claim)?;
        if kept.contains(&claim) {
            continue;
        }
        if let Some(other) = kept.iter().find(|other| claims_overlap(other, &claim)) {
            return Err(BadClaim::Overlap(other.clone(), claim));
        }
        kept.push(claim);
    }
    Ok(kept)
}

/// Whether some project's remote would match both patterns.
pub fn claims_overlap(a: &str, b: &str) -> bool {
    fn split(pattern: &str) -> (Vec<&str>, bool) {
        let mut segments: Vec<&str> = pattern.trim_matches('/').split('/').collect();
        let open = segments.last() == Some(&"**");
        if open {
            segments.pop();
        }
        (segments, open)
    }
    let ((a, a_open), (b, b_open)) = (split(a), split(b));
    let lengths_meet = match (a_open, b_open) {
        (true, true) => true,
        (true, false) => b.len() > a.len(),
        (false, true) => a.len() > b.len(),
        (false, false) => a.len() == b.len(),
    };
    lengths_meet && a.iter().zip(&b).all(|(a, b)| *a == "*" || *b == "*" || a.eq_ignore_ascii_case(b))
}

/// Every workspace on a machine, as `workspaces.json` keeps them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Workspaces {
    /// Where projects no rule matches go.
    pub default: WorkspaceId,
    pub workspaces: Vec<Workspace>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidWorkspaces {
    #[error("there's no workspace")]
    Empty,
    #[error("two workspaces have the id {0}")]
    Duplicate(WorkspaceId),
    #[error("the default workspace {0} doesn't exist")]
    NoDefault(WorkspaceId),
    #[error("{0} has an empty match rule")]
    EmptyRule(WorkspaceId),
    #[error("{workspace}'s folder {folder:?} isn't absolute")]
    RelativeFolder { workspace: WorkspaceId, folder: String },
    #[error("{0} is local only, so it has no server")]
    LocalOnlyServer(WorkspaceId),
    #[error("{workspace}'s folder {folder:?} has a wildcard; a folder rule takes one folder and covers everything under it")]
    WildcardFolder { workspace: WorkspaceId, folder: String },
    #[error("{0}'s record limit: {1}")]
    RecordLimit(WorkspaceId, crate::BadRecordLimit),
    #[error("{workspace} hands its sandboxes {folder:?}, which {why}")]
    SandboxFolder { workspace: WorkspaceId, folder: String, why: &'static str },
    #[error("{0} is an org's workspace, so it has its server")]
    OrgWithoutServer(WorkspaceId),
    #[error("{0} and {1} are both the workspace of {2}'s org")]
    TwoOrgWorkspaces(WorkspaceId, WorkspaceId, String),
    #[error(
        "{name} is the workspace of {server}'s org, which sets its name, server and claims; it can be removed once you leave the org"
    )]
    OrgPartChanged { name: String, server: String },
}

/// Why a project is in its workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case", tag = "kind", content = "rule")]
pub enum Why {
    /// The person put it there.
    Chosen,
    /// Its server claims it (ADR 0172).
    Claim(String),
    Rule(MatchRule),
    /// Nothing matched it.
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved<'a> {
    pub workspace: &'a Workspace,
    pub why: Why,
    /// The servers of other orgs' workspaces that claim the project too.
    pub also_claimed_by: Vec<String>,
}

impl Resolved<'_> {
    /// The workspace, with the other servers that claim the project noted.
    pub fn to_workspace(&self) -> Workspace {
        Workspace { also_claimed_by: self.also_claimed_by.clone(), ..self.workspace.clone() }
    }
}

impl Workspaces {
    /// One workspace, the default, with the given server: what a machine
    /// had before workspaces.
    pub fn single(server: Option<ServerBinding>) -> Self {
        let id = WorkspaceId::new("default").expect("a valid id");
        let mut workspace = Workspace::new(id.clone(), "Default");
        workspace.server = server;
        Self { default: id, workspaces: vec![workspace] }
    }

    pub fn validate(&self) -> Result<(), InvalidWorkspaces> {
        if self.workspaces.is_empty() {
            return Err(InvalidWorkspaces::Empty);
        }
        for (index, workspace) in self.workspaces.iter().enumerate() {
            if self.workspaces[..index].iter().any(|other| other.id == workspace.id) {
                return Err(InvalidWorkspaces::Duplicate(workspace.id.clone()));
            }
            if let Some(mib) = workspace.defaults.record_limit_mib {
                crate::check_record_limit(mib).map_err(|bad| InvalidWorkspaces::RecordLimit(workspace.id.clone(), bad))?;
            }
            if workspace.policy.local_only && workspace.server.is_some() {
                return Err(InvalidWorkspaces::LocalOnlyServer(workspace.id.clone()));
            }
            if workspace.org.is_some() && workspace.server.is_none() {
                return Err(InvalidWorkspaces::OrgWithoutServer(workspace.id.clone()));
            }
            if let Some(server) = workspace.org_server()
                && let Some(other) = self.workspaces[..index].iter().find(|other| other.org_server() == Some(server))
            {
                return Err(InvalidWorkspaces::TwoOrgWorkspaces(other.id.clone(), workspace.id.clone(), server.to_owned()));
            }
            for folder in workspace.policy.paths.keys() {
                if let Some(why) = sandbox_folder_refusal(folder) {
                    return Err(InvalidWorkspaces::SandboxFolder {
                        workspace: workspace.id.clone(),
                        folder: folder.clone(),
                        why,
                    });
                }
            }
            for rule in &workspace.rules {
                match rule {
                    MatchRule::Remote(pattern) if pattern.trim_matches('/').is_empty() => {
                        return Err(InvalidWorkspaces::EmptyRule(workspace.id.clone()));
                    }
                    MatchRule::Folder(folder) if !is_absolute(folder) => {
                        return Err(InvalidWorkspaces::RelativeFolder {
                            workspace: workspace.id.clone(),
                            folder: folder.clone(),
                        });
                    }
                    MatchRule::Folder(folder) if folder.contains('*') => {
                        return Err(InvalidWorkspaces::WildcardFolder {
                            workspace: workspace.id.clone(),
                            folder: folder.clone(),
                        });
                    }
                    _ => {}
                }
            }
        }
        if self.get(&self.default).is_none() {
            return Err(InvalidWorkspaces::NoDefault(self.default.clone()));
        }
        Ok(())
    }

    /// Takes out the folders handed to sandboxes that validation refuses,
    /// as saved before it did, saying which.
    pub fn drop_refused_folders(&mut self) -> Vec<InvalidWorkspaces> {
        let mut dropped = Vec::new();
        for workspace in &mut self.workspaces {
            let id = workspace.id.clone();
            workspace.policy.paths.retain(|folder, _| match sandbox_folder_refusal(folder) {
                Some(why) => {
                    dropped.push(InvalidWorkspaces::SandboxFolder { workspace: id.clone(), folder: folder.clone(), why });
                    false
                }
                None => true,
            });
        }
        dropped
    }

    /// Writes each folder rule as [`MatchRule::folder`] would.
    pub fn tidy(&mut self) {
        for rule in self.workspaces.iter_mut().flat_map(|workspace| &mut workspace.rules) {
            if let MatchRule::Folder(folder) = rule {
                *rule = MatchRule::folder(folder);
            }
        }
    }

    pub fn get(&self, id: &WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.id == *id)
    }

    pub fn get_mut(&mut self, id: &WorkspaceId) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|workspace| workspace.id == *id)
    }

    pub fn default_workspace(&self) -> &Workspace {
        self.get(&self.default).unwrap_or(&self.workspaces[0])
    }

    /// The org workspace of `server`, if its org made one here.
    pub fn org_workspace(&self, server: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.org_server() == Some(server))
    }

    /// The org workspaces claiming `project`, first signed in to first, with
    /// the claim that matched.
    pub fn claimants<'a>(&'a self, project: &str) -> impl Iterator<Item = (&'a Workspace, &'a str)> {
        let project = project.to_owned();
        self.workspaces.iter().filter_map(move |workspace| workspace.claim_of(&project).map(|claim| (workspace, claim)))
    }

    /// Makes or updates `server`'s org workspace, as its server says it is;
    /// whether anything changed. A new one goes last, so overlapping claims
    /// stay with the server signed in to first. The org's defaults replace
    /// those the member hasn't changed.
    pub fn keep_org(&mut self, server: &str, name: &str, claims: Vec<String>, defaults: Defaults) -> bool {
        let part = OrgPart { claims, defaults };
        if let Some(workspace) = self.workspaces.iter_mut().find(|workspace| workspace.org_server() == Some(server)) {
            let changed = workspace.name != name || workspace.org.as_ref() != Some(&part);
            let was = workspace.org.as_ref().map(|org| org.defaults.clone()).unwrap_or_default();
            workspace.defaults.follow(&was, &part.defaults);
            workspace.name = name.to_owned();
            workspace.org = Some(part);
            return changed;
        }
        let base = WorkspaceId::from_name(name).unwrap_or_else(|_| WorkspaceId::new("org").expect("a valid id"));
        let id =
            (1..)
                .map(|n| {
                    if n == 1 { base.clone() } else { WorkspaceId::new(format!("{}-{n}", base.as_str())).unwrap_or(base.clone()) }
                })
                .find(|id| self.get(id).is_none())
                .expect("a free id");
        let mut workspace = Workspace::new(id, name);
        workspace.server = Some(ServerBinding { url: server.to_owned() });
        workspace.defaults = part.defaults.clone();
        workspace.org = Some(part);
        self.workspaces.push(workspace);
        true
    }

    /// Frees `server`'s org workspace once the person left the org or was
    /// removed from it (ADR 0172): it stays, with its threads, as the
    /// person's own, the server's claims becoming their rules; and no
    /// workspace syncs with that server any more. Whether there was one.
    pub fn leave_org(&mut self, server: &str, at_ms: i64, removed: bool) -> bool {
        let mut freed = false;
        for workspace in &mut self.workspaces {
            if workspace.org_server() == Some(server) {
                let claims = workspace.org.take().map(|org| org.claims).unwrap_or_default();
                for claim in claims {
                    let rule = MatchRule::Remote(claim);
                    if !workspace.rules.contains(&rule) {
                        workspace.rules.push(rule);
                    }
                }
                workspace.left = Some(LeftOrg { server: server.to_owned(), at_ms, removed });
                freed = true;
            }
            if workspace.server.as_ref().is_some_and(|binding| binding.url == server) {
                workspace.server = None;
            }
        }
        freed
    }

    /// `self`, replacing `before`, with what servers set in their org
    /// workspaces as `before` has it: a copy read before a fetch renamed one
    /// still saves. Refused when it drops an org's workspace, or sets an
    /// org's part where `before` has none.
    pub fn keeping_org_parts(mut self, before: &Workspaces) -> Result<Self, InvalidWorkspaces> {
        for kept in before.workspaces.iter().filter(|workspace| workspace.org.is_some()) {
            let Some(workspace) = self.get_mut(&kept.id) else {
                return Err(InvalidWorkspaces::OrgPartChanged {
                    name: kept.name.clone(),
                    server: kept.org_server().unwrap_or_default().to_owned(),
                });
            };
            workspace.name = kept.name.clone();
            workspace.server = kept.server.clone();
            workspace.org = kept.org.clone();
        }
        if let Some(made) = self
            .workspaces
            .iter()
            .find(|workspace| workspace.org.is_some() && before.get(&workspace.id).is_none_or(|was| was.org.is_none()))
        {
            return Err(InvalidWorkspaces::OrgPartChanged {
                name: made.name.clone(),
                server: made.org_server().unwrap_or_default().to_owned(),
            });
        }
        Ok(self)
    }

    /// The workspace of a project: the first org's that claims it, else the
    /// one the person chose for it, else the most specific rule's, else the
    /// default. `clone` is where the project is cloned on this machine, if
    /// it is.
    pub fn resolve(&self, project: &str, clone: Option<&str>, chosen: Option<&WorkspaceId>) -> Resolved<'_> {
        let mut claimants = self.claimants(project);
        if let Some((workspace, claim)) = claimants.next() {
            let also_claimed_by = claimants.filter_map(|(other, _)| other.org_server().map(str::to_owned)).collect();
            return Resolved { workspace, why: Why::Claim(claim.to_owned()), also_claimed_by };
        }
        if let Some(workspace) = chosen.and_then(|id| self.get(id)) {
            return Resolved { workspace, why: Why::Chosen, also_claimed_by: Vec::new() };
        }
        let best = self
            .workspaces
            .iter()
            .flat_map(|workspace| workspace.rules.iter().map(move |rule| (workspace, rule)))
            .filter_map(|(workspace, rule)| rule.matches(project, clone).map(|fit| (fit, workspace, rule)))
            .max_by_key(|(fit, _, _)| *fit);
        match best {
            Some((_, workspace, rule)) => Resolved { workspace, why: Why::Rule(rule.clone()), also_claimed_by: Vec::new() },
            None => Resolved { workspace: self.default_workspace(), why: Why::Default, also_claimed_by: Vec::new() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(id: &str) -> WorkspaceId {
        WorkspaceId::new(id).unwrap()
    }

    fn sample() -> Workspaces {
        let mut personal = Workspace::new(id("personal"), "Personal");
        personal.rules = vec![MatchRule::Remote("github.com/me/*".into()), MatchRule::Folder("/home/me/code".into())];
        let mut work = Workspace::new(id("work"), "Work");
        work.rules = vec![
            MatchRule::Remote("github.com/acme/*".into()),
            MatchRule::Remote("gitlab.acme.dev/**".into()),
            MatchRule::Folder("/home/me/work".into()),
            MatchRule::Folder("C:/Users/me/work".into()),
        ];
        let mut billing = Workspace::new(id("billing"), "Billing");
        billing.rules = vec![MatchRule::Remote("github.com/acme/billing".into())];
        Workspaces { default: id("personal"), workspaces: vec![personal, work, billing] }
    }

    #[test]
    fn the_most_specific_rule_decides() {
        let all = sample();
        let cases: &[(&str, Option<&str>, &str, Why)] = &[
            ("github.com/acme/web", None, "work", Why::Rule(MatchRule::Remote("github.com/acme/*".into()))),
            ("github.com/acme/billing", None, "billing", Why::Rule(MatchRule::Remote("github.com/acme/billing".into()))),
            ("GitHub.com/Acme/web", None, "work", Why::Rule(MatchRule::Remote("github.com/acme/*".into()))),
            ("gitlab.acme.dev/platform/infra", None, "work", Why::Rule(MatchRule::Remote("gitlab.acme.dev/**".into()))),
            ("gitlab.acme.dev", None, "personal", Why::Default),
            ("github.com/acme/web/extra", None, "personal", Why::Default),
            // A remote beats a folder, whichever is longer.
            (
                "github.com/acme/web",
                Some("/home/me/code/acme-web"),
                "work",
                Why::Rule(MatchRule::Remote("github.com/acme/*".into())),
            ),
            ("github.com/other/thing", Some("/home/me/work/thing"), "work", Why::Rule(MatchRule::Folder("/home/me/work".into()))),
            ("github.com/other/thing", Some("/home/me/workshop/thing"), "personal", Why::Default),
            // A project named by its folder (ADR 0053) matches folders only.
            (
                "/home/me/work/scratch",
                Some("/home/me/work/scratch"),
                "work",
                Why::Rule(MatchRule::Folder("/home/me/work".into())),
            ),
            ("silt:chats", None, "personal", Why::Default),
            (
                "github.com/other/thing",
                Some("c:/Users/me/Work/thing"),
                "work",
                Why::Rule(MatchRule::Folder("C:/Users/me/work".into())),
            ),
        ];
        for (project, clone, want, why) in cases {
            let resolved = all.resolve(project, *clone, None);
            assert_eq!(resolved.workspace.id.as_str(), *want, "{project} at {clone:?}");
            assert_eq!(&resolved.why, why, "{project} at {clone:?}");
        }
    }

    #[test]
    fn the_persons_choice_beats_rules() {
        let all = sample();
        let resolved = all.resolve("github.com/acme/web", None, Some(&id("personal")));
        assert_eq!(resolved.workspace.id.as_str(), "personal");
        assert_eq!(resolved.why, Why::Chosen);
        // A choice naming a workspace that's gone falls back to the rules.
        assert_eq!(all.resolve("github.com/acme/web", None, Some(&id("gone"))).workspace.id.as_str(), "work");
    }

    #[test]
    fn ids_are_slugs() {
        assert!(WorkspaceId::new("work-2").is_ok());
        for bad in ["", "-work", "Work", "work stuff", "wörk", &"a".repeat(41)] {
            assert!(WorkspaceId::new(bad).is_err(), "{bad:?}");
        }
        assert_eq!(WorkspaceId::from_name("  Work stuff (Acme) ").unwrap().as_str(), "work-stuff-acme");
        assert!(WorkspaceId::from_name("!!!").is_err());
        assert!(serde_json::from_str::<WorkspaceId>("\"Not OK\"").is_err());
    }

    #[test]
    fn validation_names_what_is_wrong() {
        let mut all = sample();
        assert_eq!(all.validate(), Ok(()));
        all.default = id("gone");
        assert_eq!(all.validate(), Err(InvalidWorkspaces::NoDefault(id("gone"))));
        let mut all = sample();
        all.workspaces.push(Workspace::new(id("work"), "Again"));
        assert_eq!(all.validate(), Err(InvalidWorkspaces::Duplicate(id("work"))));
        let mut all = sample();
        all.workspaces[1].rules.push(MatchRule::Folder("~/work".into()));
        assert!(matches!(all.validate(), Err(InvalidWorkspaces::RelativeFolder { .. })));
        let mut all = sample();
        all.workspaces[1].rules.push(MatchRule::Folder("/home/*/work".into()));
        assert!(matches!(all.validate(), Err(InvalidWorkspaces::WildcardFolder { .. })));
        for folder in ["datasets", "/", "~", "~/", "~/code/../.."] {
            let mut all = sample();
            all.workspaces[1].policy.paths.insert(folder.into(), false);
            assert!(matches!(all.validate(), Err(InvalidWorkspaces::SandboxFolder { .. })), "{folder}");
        }
        let mut all = sample();
        all.workspaces[1].policy.paths.extend([("~/datasets".into(), false), ("/srv/data".into(), true), ("x".into(), true)]);
        assert_eq!(all.drop_refused_folders().len(), 1, "saved before validation looked");
        assert_eq!(all.validate(), Ok(()));
        assert_eq!(Workspaces { default: id("x"), workspaces: vec![] }.validate(), Err(InvalidWorkspaces::Empty));
    }

    #[test]
    fn a_folder_written_like_a_remote_pattern_means_the_folder() {
        for written in ["/home/me/work/*", "/home/me/work/**", "/home/me/work/*/", "/home/me/work//**/*", "/home/me/work/"] {
            assert_eq!(MatchRule::folder(written), MatchRule::Folder("/home/me/work".into()), "{written}");
        }
        assert_eq!(MatchRule::folder("C:/Users/me/work/*"), MatchRule::Folder("C:/Users/me/work".into()));
        let mut all = sample();
        all.workspaces[1].rules = vec![MatchRule::Folder("/home/me/work/*".into())];
        all.tidy();
        assert_eq!(all.validate(), Ok(()));
        let resolved = all.resolve("github.com/other/app", Some("/home/me/work/app"), None);
        assert_eq!(resolved.workspace.id, id("work"));
    }

    #[test]
    fn the_file_reads_back() {
        let mut all = sample();
        all.workspaces[1].server = Some(ServerBinding { url: "https://silt.acme.dev".into() });
        all.workspaces[1].env.insert("CLAUDE_CONFIG_DIR".into(), "/home/me/.config/silt/work/claude".into());
        let json = serde_json::to_string_pretty(&all).unwrap();
        assert!(json.contains(r#""kind": "remote""#), "{json}");
        assert_eq!(serde_json::from_str::<Workspaces>(&json).unwrap(), all);
        let minimal: Workspaces =
            serde_json::from_str(r#"{"default":"default","workspaces":[{"id":"default","name":"Default"}]}"#).unwrap();
        assert_eq!(minimal, Workspaces::single(None));
    }

    #[test]
    fn claims_overlap_when_one_remote_could_match_both() {
        let cases = [
            ("github.com/acme/*", "github.com/acme/web", true),
            ("github.com/acme/*", "github.com/other/web", false),
            ("github.com/acme/**", "github.com/acme/web/sub", true),
            ("github.com/acme/*", "github.com/acme/web/sub", false),
            ("github.com/acme/**", "github.com/acme", false),
            ("github.com/*/web", "github.com/acme/*", true),
            ("gitlab.acme.dev/**", "gitlab.acme.dev/a/**", true),
            ("GitHub.com/Acme/*", "github.com/acme/web", true),
            ("github.com/acme/*", "gitlab.com/acme/*", false),
        ];
        for (a, b, want) in cases {
            assert_eq!(claims_overlap(a, b), want, "{a} and {b}");
            assert_eq!(claims_overlap(b, a), want, "{b} and {a}");
        }
    }

    #[test]
    fn a_servers_claims_are_checked() {
        let claims = |claims: &[&str]| check_claims(&claims.iter().map(|claim| (*claim).to_owned()).collect::<Vec<_>>());
        assert_eq!(
            claims(&[" GitHub.com/Acme/* ", "/gitlab.acme.dev/**/", "github.com/acme/*"]),
            Ok(vec!["github.com/acme/*".to_owned(), "gitlab.acme.dev/**".to_owned()])
        );
        assert_eq!(
            claims(&["github.com/acme/*", "github.com/acme/web"]),
            Err(BadClaim::Overlap("github.com/acme/*".into(), "github.com/acme/web".into()))
        );
        assert!(matches!(claims(&["*/acme"]), Err(BadClaim::WildcardHost(_))));
        assert!(matches!(claims(&["github.com/**/web"]), Err(BadClaim::InnerDoubleStar(_))));
        assert!(matches!(claims(&["github.com//web"]), Err(BadClaim::EmptySegment(_))));
        assert!(matches!(claims(&[" / "]), Err(BadClaim::Empty)));
    }

    fn with_orgs() -> Workspaces {
        let mut all = sample();
        assert!(all.keep_org("https://silt.acme.dev", "Acme", vec!["github.com/acme/*".into()], Defaults::default()));
        assert!(all.keep_org(
            "https://silt.partner.dev",
            "Partner",
            vec!["github.com/acme/web".into(), "github.com/partner/*".into()],
            Defaults::default()
        ));
        all
    }

    #[test]
    fn a_claim_beats_choices_and_rules_and_the_first_server_keeps_an_overlap() {
        let all = with_orgs();
        assert_eq!(all.validate(), Ok(()));
        let resolved = all.resolve("github.com/acme/billing", None, Some(&id("personal")));
        assert_eq!(resolved.workspace.id, id("acme"));
        assert_eq!(resolved.why, Why::Claim("github.com/acme/*".into()));
        assert!(resolved.also_claimed_by.is_empty());
        let resolved = all.resolve("github.com/acme/web", Some("/home/me/code/web"), None);
        assert_eq!(resolved.workspace.id, id("acme"));
        assert_eq!(resolved.also_claimed_by, vec!["https://silt.partner.dev".to_owned()]);
        assert_eq!(resolved.to_workspace().also_claimed_by, vec!["https://silt.partner.dev".to_owned()]);
        assert_eq!(all.resolve("github.com/partner/app", None, None).workspace.id, id("partner"));
        // A project named by its folder is claimed by no remote pattern.
        assert_eq!(all.resolve("/home/me/work/x", Some("/home/me/work/x"), None).workspace.id, id("work"));
    }

    #[test]
    fn a_servers_part_of_its_workspace_is_its_own() {
        let mut all = with_orgs();
        assert!(
            !all.keep_org("https://silt.acme.dev", "Acme", vec!["github.com/acme/*".into()], Defaults::default()),
            "nothing changed"
        );
        assert!(all.keep_org("https://silt.acme.dev", "Acme Corp", vec!["github.com/acme/**".into()], Defaults::default()));
        let acme = all.org_workspace("https://silt.acme.dev").unwrap();
        assert_eq!((acme.id.as_str(), acme.name.as_str()), ("acme", "Acme Corp"));
        let before = all.clone();
        let mut mine = all.clone();
        mine.get_mut(&id("acme")).unwrap().env.insert("CLAUDE_CONFIG_DIR".into(), "/home/me/.claude-acme".into());
        mine.get_mut(&id("acme")).unwrap().rules.push(MatchRule::Folder("/home/me/acme".into()));
        assert_eq!(mine.clone().keeping_org_parts(&before), Ok(mine));
        let mut stale = all.clone();
        let acme = stale.get_mut(&id("acme")).unwrap();
        acme.name = "Acme".into();
        acme.org.as_mut().unwrap().claims.clear();
        acme.server = None;
        assert_eq!(stale.keeping_org_parts(&before), Ok(before.clone()), "the server's parts are its own");
        for change in [
            (|all: &mut Workspaces| all.workspaces.retain(|workspace| workspace.id != id("acme"))) as fn(&mut Workspaces),
            |all| {
                all.get_mut(&id("work")).unwrap().org =
                    Some(OrgPart { claims: vec!["github.com/x/*".into()], defaults: Defaults::default() })
            },
        ] {
            let mut changed = all.clone();
            change(&mut changed);
            assert!(matches!(changed.keeping_org_parts(&before), Err(InvalidWorkspaces::OrgPartChanged { .. })));
        }
        let mut two = all.clone();
        two.workspaces.push(Workspace { id: id("acme-2"), ..all.get(&id("acme")).unwrap().clone() });
        assert!(matches!(two.validate(), Err(InvalidWorkspaces::TwoOrgWorkspaces(..))));
        let mut serverless = all.clone();
        serverless.get_mut(&id("acme")).unwrap().server = None;
        assert_eq!(serverless.validate(), Err(InvalidWorkspaces::OrgWithoutServer(id("acme"))));
        let json = serde_json::to_string(&all).unwrap();
        assert_eq!(serde_json::from_str::<Workspaces>(&json).unwrap(), all);
    }

    #[test]
    fn leaving_an_org_frees_its_workspace() {
        let mut all = with_orgs();
        all.get_mut(&id("personal")).unwrap().server = Some(ServerBinding { url: "https://silt.acme.dev".into() });
        assert!(all.leave_org("https://silt.acme.dev", 1_700_000_000_000, false));
        let acme = all.get(&id("acme")).unwrap();
        assert_eq!((acme.org.clone(), acme.server.clone()), (None, None), "the person's own, on this machine only");
        assert_eq!(acme.rules, vec![MatchRule::Remote("github.com/acme/*".into())], "its claims are their rules");
        assert_eq!(acme.left, Some(LeftOrg { server: "https://silt.acme.dev".into(), at_ms: 1_700_000_000_000, removed: false }));
        assert_eq!(all.get(&id("personal")).unwrap().server, None, "nothing syncs with the server left");
        assert_eq!(all.resolve("github.com/acme/billing", None, Some(&id("work"))).workspace.id, id("work"), "no claim holds it");
        assert_eq!(all.validate(), Ok(()));
        assert!(!all.leave_org("https://silt.acme.dev", 0, false), "nothing more to free");
        let mut removable = all.clone();
        removable.workspaces.retain(|workspace| workspace.id != id("acme"));
        assert_eq!(removable.keeping_org_parts(&all).map(|_| ()), Ok(()), "and it can be removed");
    }

    #[test]
    fn the_orgs_defaults_preselect_and_the_member_may_change_them() {
        let mut all = sample();
        let claude =
            Defaults { agent: Some("claude-acp".into()), preset: Some(Preset::AskBeforeCommands), ..Defaults::default() };
        assert!(all.keep_org("https://silt.acme.dev", "Acme", vec![], claude.clone()));
        assert_eq!(all.get(&id("acme")).unwrap().defaults, claude, "a new org workspace starts with them");
        all.get_mut(&id("acme")).unwrap().defaults.preset = Some(Preset::Plan);
        let codex = Defaults { agent: Some("codex-acp".into()), preset: Some(Preset::Auto), ..Defaults::default() };
        assert!(all.keep_org("https://silt.acme.dev", "Acme", vec![], codex));
        let defaults = &all.get(&id("acme")).unwrap().defaults;
        assert_eq!(defaults.agent.as_deref(), Some("codex-acp"), "one the member left follows the org");
        assert_eq!(defaults.preset, Some(Preset::Plan), "one they changed stays theirs");
        let json = serde_json::to_string(&all).unwrap();
        assert_eq!(serde_json::from_str::<Workspaces>(&json).unwrap(), all);
    }
}
