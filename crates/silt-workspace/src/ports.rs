//! The ports on this machine's `localhost` an agent may ask to reach
//! (ADR 0234), answered as folders are (ADR 0102): rules naming a port or
//! local servers, each allowed, asked or never. Sets combined from more
//! than one policy are each judged alone, and the strictest answer holds,
//! so an org's rules only tighten the person's.

use serde::{Deserialize, Serialize};

use crate::Policy;
use crate::folders::{FolderAnswer, FolderVerdict};
use crate::reach::Extra;

/// What `local-servers` names in a rule: every port but those already
/// listening, well-known services' and Silt's own.
pub const LOCAL_SERVERS: &str = "local-servers";

/// A port, or local servers, and how asking for it is answered.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PortRule {
    /// The port; local servers when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub answer: FolderAnswer,
}

impl PortRule {
    /// A rule as `silt workspace policy --ask-ports` takes it:
    /// `port:allow|ask|never`, or `local-servers:allow|ask|never`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (target, answer) = text.split_once(':').ok_or_else(|| format!("{text}: give a port rule as port:allow|ask|never"))?;
        let answer = FolderAnswer::parse(answer).ok_or_else(|| format!("{text}: allow, ask or never, not {answer}"))?;
        let port = match target {
            LOCAL_SERVERS => None,
            port => Some(
                port.parse::<u16>()
                    .ok()
                    .filter(|port| *port != 0)
                    .ok_or_else(|| format!("{text}: a port from 1 to 65535, or {LOCAL_SERVERS}"))?,
            ),
        };
        Ok(Self { port, answer })
    }

    pub fn shown(&self) -> String {
        let target = self.port.map_or_else(|| LOCAL_SERVERS.to_owned(), |port| port.to_string());
        format!("{target}:{}", self.answer.as_str())
    }
}

impl Policy {
    /// Every set of port rules in force, each judged on its own.
    pub fn port_rule_sets(&self) -> impl Iterator<Item = &[PortRule]> {
        std::iter::once(self.port_rules.as_slice())
            .chain(self.port_layers.iter().map(Vec::as_slice))
            .filter(|set| !set.is_empty())
    }

    /// How asking to reach `port` on localhost, or local servers for `None`,
    /// is answered.
    pub fn port_verdict(&self, port: Option<u16>) -> FolderVerdict {
        if self.refuse.contains(&Extra::Ports) {
            return FolderVerdict { answer: FolderAnswer::Never, why: "a rule in force refuses more ports".to_owned() };
        }
        let unnamed = || FolderVerdict { answer: FolderAnswer::Ask, why: "no port rule names it".to_owned() };
        let mut strictest: Option<FolderVerdict> = None;
        for set in self.port_rule_sets() {
            let this = set.iter().find(|rule| rule.port == port).map_or_else(unnamed, |rule| FolderVerdict {
                answer: rule.answer,
                why: format!("the port rule {}", rule.shown()),
            });
            if strictest.as_ref().is_none_or(|kept| this.answer > kept.answer) {
                strictest = Some(this);
            }
        }
        strictest.unwrap_or_else(unnamed)
    }

    /// The port rules of both policies, as [`Policy::stricter`] keeps them:
    /// each policy's own set apart, in an order that doesn't depend on which
    /// is which.
    pub(crate) fn both_port_rules(&self, other: &Self) -> (Vec<PortRule>, Vec<Vec<PortRule>>) {
        let mut sets: Vec<Vec<PortRule>> = self.port_rule_sets().chain(other.port_rule_sets()).map(<[_]>::to_vec).collect();
        sets.sort();
        sets.dedup();
        match sets.len() {
            0 => (Vec::new(), Vec::new()),
            1 => (sets.pop().expect("one"), Vec::new()),
            _ => (Vec::new(), sets),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(text: &str) -> PortRule {
        PortRule::parse(text).unwrap()
    }

    #[test]
    fn a_rule_names_a_port_or_local_servers() {
        assert_eq!(rule("5432:ask"), PortRule { port: Some(5432), answer: FolderAnswer::Ask });
        assert_eq!(rule("local-servers:never"), PortRule { port: None, answer: FolderAnswer::Never });
        assert_eq!(rule("6379:never").shown(), "6379:never");
        assert_eq!(rule("local-servers:allow").shown(), "local-servers:allow");
        for bad in ["5432", "0:allow", "70000:allow", "db:allow", "5432:maybe"] {
            assert!(PortRule::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_port_is_answered_by_its_rule_and_the_strictest_set_holds() {
        let mine =
            Policy { port_rules: vec![rule("3000:allow"), rule("5432:allow"), rule("local-servers:ask")], ..Policy::default() };
        assert_eq!(mine.port_verdict(Some(3000)).answer, FolderAnswer::Allow);
        assert_eq!(mine.port_verdict(Some(8080)).answer, FolderAnswer::Ask, "unnamed is asked");
        assert_eq!(mine.port_verdict(None).answer, FolderAnswer::Ask);
        let org = Policy { port_rules: vec![rule("5432:never"), rule("local-servers:never")], ..Policy::default() };
        let both = mine.stricter(&org);
        assert_eq!(both.port_verdict(Some(5432)).answer, FolderAnswer::Never, "an org's rule tightens the person's");
        assert_eq!(both.port_verdict(None).answer, FolderAnswer::Never);
        assert_eq!(both.port_verdict(Some(3000)).answer, FolderAnswer::Ask, "the org's set doesn't name it");
        let refusing = Policy { refuse: [Extra::Ports].into(), ..Policy::default() };
        assert_eq!(mine.stricter(&refusing).port_verdict(Some(3000)).answer, FolderAnswer::Never);
    }
}
