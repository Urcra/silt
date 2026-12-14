//! Rules for agents starting and steering cloud sessions in a vendor's own
//! cloud (ADR 0217).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::AgentKey;

/// Cloud sessions a thread's agent may have running at once when no rule
/// says.
pub const CLOUD_AT_ONCE: u8 = 2;
/// Calls an hour, starts and follow-ups, when no rule says.
pub const CLOUD_PER_HOUR: u16 = 10;

/// Whose agents and clouds these are, for the rule on callers from another
/// vendor than the cloud's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Vendor {
    Anthropic,
    OpenAi,
    Google,
    GitHub,
}

impl Vendor {
    /// The vendor whose agent `agent` is; none for an agent of no vendor's,
    /// such as Silt's own on a local model, which counts as another vendor
    /// for every cloud.
    pub fn of(agent: &AgentKey) -> Option<Self> {
        match agent.as_str() {
            "claude" => Some(Self::Anthropic),
            "codex" => Some(Self::OpenAi),
            "agy" | "gemini" => Some(Self::Google),
            "copilot" => Some(Self::GitHub),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic",
            Self::OpenAi => "OpenAI",
            Self::Google => "Google",
            Self::GitHub => "GitHub",
        }
    }
}

/// What a workspace or an org lets agents do with cloud sessions. Every
/// rule is unset by default: agents may start them, in any cloud, each call
/// approved by the person, only from the cloud's own vendor's agents, never
/// from an asked agent, [`CLOUD_AT_ONCE`] at once per thread and
/// [`CLOUD_PER_HOUR`] calls an hour.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CloudPolicy {
    /// Agents may start cloud sessions; they may when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed: Option<bool>,
    /// The clouds they may start, by their agent's key; any when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<BTreeSet<AgentKey>>,
    /// Calls go through without the person; they don't when unset. Only a
    /// workspace opts in: an org's rule can only say no.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unattended: Option<bool>,
    /// Agents of another vendor than the cloud's may call; they may not
    /// when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_vendors: Option<bool>,
    /// An agent another asked (ADR 0120) may call; it may not when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<bool>,
    /// Sessions running at once per thread; [`CLOUD_AT_ONCE`] when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_once: Option<u8>,
    /// Calls an hour across the workspace's agents on a machine;
    /// [`CLOUD_PER_HOUR`] when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_hour: Option<u16>,
}

/// Who is calling, and what it asks for, as the rules see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudCaller<'a> {
    /// The calling agent's key.
    pub agent: &'a AgentKey,
    /// The cloud's agent key.
    pub cloud: &'a AgentKey,
    pub cloud_vendor: Vendor,
    /// The caller was itself asked by another agent.
    pub asked: bool,
    /// Its thread's sessions still running.
    pub running: usize,
    /// Calls the workspace's agents made here in the last hour.
    pub last_hour: usize,
    /// It starts a session, rather than sending one a follow-up.
    pub starts: bool,
}

/// Why a call isn't allowed, in words the calling agent can act on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CloudRefusal {
    #[error("this workspace's rules don't let agents start cloud sessions")]
    Never,
    #[error("this workspace's rules let agents start cloud sessions only in {0}")]
    NotThisCloud(String),
    #[error(
        "this workspace's rules let only {0}'s agents start its cloud sessions; the person can allow other vendors' agents in its settings"
    )]
    OtherVendor(&'static str),
    #[error("an agent asked by another agent may not start cloud sessions in this workspace")]
    Asked,
    #[error(
        "this thread already has {0} cloud sessions running, the most its workspace allows at once; wait for one to end its turn"
    )]
    TooMany(u8),
    #[error("this workspace's agents made {0} cloud calls in the last hour, the most it allows; try again later")]
    TooOften(u16),
}

/// Both at once, false winning; else whichever is set.
fn no_wins(one: Option<bool>, other: Option<bool>) -> Option<bool> {
    match (one, other) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (one, other) => one.or(other),
    }
}

fn least<T: Ord>(one: Option<T>, other: Option<T>) -> Option<T> {
    match (one, other) {
        (Some(mine), Some(theirs)) => Some(mine.min(theirs)),
        (one, other) => one.or(other),
    }
}

/// Only a refusal: what the person alone opts into stays theirs.
fn only_no(rule: Option<bool>) -> Option<bool> {
    rule.filter(|allowed| !allowed)
}

impl CloudPolicy {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Both at once, each rule the stricter.
    pub fn stricter(&self, other: &Self) -> Self {
        Self {
            allowed: no_wins(self.allowed, other.allowed),
            agents: match (&self.agents, &other.agents) {
                (Some(mine), Some(theirs)) => Some(mine.intersection(theirs).cloned().collect()),
                (one, other) => one.clone().or_else(|| other.clone()),
            },
            unattended: no_wins(self.unattended, other.unattended),
            other_vendors: no_wins(self.other_vendors, other.other_vendors),
            asked: no_wins(self.asked, other.asked),
            at_once: least(self.at_once, other.at_once),
            per_hour: least(self.per_hour, other.per_hour),
        }
    }

    /// An org's rules as they apply to its members: it can turn calls off,
    /// narrow and cap them, but never opt its members into unattended
    /// calls, other vendors' agents or asked agents' calls.
    pub fn as_org(&self) -> Self {
        Self {
            unattended: only_no(self.unattended),
            other_vendors: only_no(self.other_vendors),
            asked: only_no(self.asked),
            ..self.clone()
        }
    }

    pub fn at_once(&self) -> u8 {
        self.at_once.unwrap_or(CLOUD_AT_ONCE)
    }

    pub fn per_hour(&self) -> u16 {
        self.per_hour.unwrap_or(CLOUD_PER_HOUR)
    }

    pub fn allows_cloud(&self, cloud: &AgentKey) -> bool {
        self.allowed != Some(false) && self.agents.as_ref().is_none_or(|agents| agents.contains(cloud))
    }

    /// Whether calls go through without the person.
    pub fn unattended(&self) -> bool {
        self.unattended == Some(true)
    }

    /// Whether `caller` may make its call.
    pub fn check(&self, caller: &CloudCaller<'_>) -> Result<(), CloudRefusal> {
        if self.allowed == Some(false) {
            return Err(CloudRefusal::Never);
        }
        if !self.allows_cloud(caller.cloud) {
            let named: Vec<&str> = self.agents.iter().flatten().map(AgentKey::as_str).collect();
            return Err(CloudRefusal::NotThisCloud(if named.is_empty() { "none".to_owned() } else { named.join(", ") }));
        }
        if Vendor::of(caller.agent) != Some(caller.cloud_vendor) && self.other_vendors != Some(true) {
            return Err(CloudRefusal::OtherVendor(caller.cloud_vendor.name()));
        }
        if caller.asked && self.asked != Some(true) {
            return Err(CloudRefusal::Asked);
        }
        if caller.starts && caller.running >= usize::from(self.at_once()) {
            return Err(CloudRefusal::TooMany(self.at_once()));
        }
        if caller.last_hour >= usize::from(self.per_hour()) {
            return Err(CloudRefusal::TooOften(self.per_hour()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller<'a>(agent: &'a AgentKey, cloud: &'a AgentKey) -> CloudCaller<'a> {
        CloudCaller {
            agent,
            cloud,
            cloud_vendor: Vendor::Anthropic,
            asked: false,
            running: 0,
            last_hour: 0,
            starts: true,
        }
    }

    #[test]
    fn by_default_the_clouds_own_vendors_agents_may_call_with_approval() {
        let (claude, codex, local) = (AgentKey::new("claude"), AgentKey::new("codex"), AgentKey::new("local"));
        let rules = CloudPolicy::default();
        assert_eq!(rules.check(&caller(&claude, &claude)), Ok(()));
        assert!(!rules.unattended(), "each call waits for the person unless the workspace opts in");
        assert_eq!(rules.check(&caller(&codex, &claude)), Err(CloudRefusal::OtherVendor("Anthropic")));
        assert_eq!(
            rules.check(&caller(&local, &claude)),
            Err(CloudRefusal::OtherVendor("Anthropic")),
            "an agent of no vendor's is another vendor's"
        );
        let open = CloudPolicy { other_vendors: Some(true), ..CloudPolicy::default() };
        assert_eq!(open.check(&caller(&codex, &claude)), Ok(()));
    }

    #[test]
    fn asked_agents_caps_and_clouds_refuse() {
        let claude = AgentKey::new("claude");
        let rules = CloudPolicy::default();
        assert_eq!(rules.check(&CloudCaller { asked: true, ..caller(&claude, &claude) }), Err(CloudRefusal::Asked));
        assert_eq!(rules.check(&CloudCaller { running: 2, ..caller(&claude, &claude) }), Err(CloudRefusal::TooMany(2)));
        assert_eq!(
            rules.check(&CloudCaller { running: 2, starts: false, ..caller(&claude, &claude) }),
            Ok(()),
            "a follow-up starts nothing more"
        );
        assert_eq!(rules.check(&CloudCaller { last_hour: 10, ..caller(&claude, &claude) }), Err(CloudRefusal::TooOften(10)));
        let codex_only = CloudPolicy { agents: Some(BTreeSet::from([AgentKey::new("codex")])), ..CloudPolicy::default() };
        assert_eq!(codex_only.check(&caller(&claude, &claude)), Err(CloudRefusal::NotThisCloud("codex".into())));
        let never = CloudPolicy { allowed: Some(false), ..CloudPolicy::default() };
        assert_eq!(never.check(&caller(&claude, &claude)), Err(CloudRefusal::Never));
    }

    #[test]
    fn an_org_turns_calls_off_and_caps_them_but_never_opts_members_in() {
        let mine = CloudPolicy { unattended: Some(true), at_once: Some(4), ..CloudPolicy::default() };
        let org = CloudPolicy { unattended: Some(false), per_hour: Some(3), ..CloudPolicy::default() };
        let both = mine.stricter(&org.as_org());
        assert!(!both.unattended());
        assert_eq!((both.at_once(), both.per_hour()), (4, 3));

        let pushy = CloudPolicy { unattended: Some(true), other_vendors: Some(true), asked: Some(true), ..CloudPolicy::default() };
        let members = CloudPolicy::default().stricter(&pushy.as_org());
        assert!(!members.unattended());
        assert_eq!((members.other_vendors, members.asked), (None, None));

        let off = CloudPolicy { allowed: Some(false), ..CloudPolicy::default() };
        assert_eq!(mine.stricter(&off.as_org()).allowed, Some(false));
    }

    #[test]
    fn vendors_by_agent() {
        assert_eq!(Vendor::of(&AgentKey::new("claude")), Some(Vendor::Anthropic));
        assert_eq!(Vendor::of(&AgentKey::new("codex")), Some(Vendor::OpenAi));
        assert_eq!(Vendor::of(&AgentKey::new("agy")), Some(Vendor::Google));
        assert_eq!(Vendor::of(&AgentKey::new("opencode")), None);
    }
}
