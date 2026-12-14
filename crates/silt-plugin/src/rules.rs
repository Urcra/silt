//! What decides a call: allowed, asked or never, from the person's rules,
//! an org's and the manifest's defaults, with one precedence for every
//! plugin (ADR 0104):
//!
//! 1. Silt's built-in refusals, which nothing lifts;
//! 2. a never from any scope;
//! 3. an ask from a pattern, or from an org;
//! 4. an allow from one of the person's patterns;
//! 5. the person's rule for the action;
//! 6. the action's default, once its publisher is trusted;
//! 7. otherwise, ask.
//!
//! An org's rules only tighten: an allow from one is ignored. A rule for one
//! environment counts as a pattern.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::api::FieldValue;
use crate::glob::{Glob, specificity};
use crate::manifest::ActionSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Allow,
    Ask,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case", tag = "from", content = "name")]
pub enum RuleSource {
    /// Silt's own, which nothing lifts.
    BuiltIn,
    /// An org's policy, locked.
    Org(String),
    Yours,
    /// The manifest's default, its publisher trusted.
    Default,
    /// Asked because its publisher isn't trusted yet.
    Untrusted,
}

/// A rule someone set: for one action or every one (`*`), for calls to one
/// environment or any, and for calls whose `field` matches `pattern`, or all
/// of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ScopedRule {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<Glob>,
    /// Only calls to this environment, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    pub rule: Rule,
    /// Each call approved on its own; no grant covers it.
    #[serde(default)]
    pub once: bool,
    pub source: RuleSource,
}

impl ScopedRule {
    fn covers(&self, action: &str, environment: Option<&str>, fields: &BTreeMap<&str, &str>) -> bool {
        if self.action != "*" && self.action != action {
            return false;
        }
        if self.environment.as_deref().is_some_and(|wanted| Some(wanted) != environment) {
            return false;
        }
        match (&self.field, &self.pattern) {
            (Some(field), Some(pattern)) => fields.get(field.as_str()).is_some_and(|value| pattern.matches(value)),
            (None, None) => true,
            // Half a pattern matches nothing rather than everything.
            _ => false,
        }
    }

    fn patterned(&self) -> bool {
        self.pattern.is_some() || self.environment.is_some()
    }

    fn by_org(&self) -> bool {
        matches!(self.source, RuleSource::Org(_))
    }
}

/// Every rule in force for one plugin: the person's and the orgs'.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Rules(pub Vec<ScopedRule>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Decision {
    pub rule: Rule,
    /// No grant may cover it.
    pub once: bool,
    pub source: RuleSource,
    /// What decided it, in words, for the card and the Access tab.
    pub why: String,
}

/// More calls than this, from fields with sets of values, are asked rather
/// than decided one by one.
const MOST_SPLIT: usize = 4096;

/// How `action` is decided for a call to `environment` with `fields`.
/// `refusal` is Silt's own reason to refuse it whatever the rules say, such
/// as a folder that holds credentials.
///
/// A field with a set of values is decided as one call per value, and the
/// strictest of them holds: a never or an ask on any value covers the call,
/// and it's allowed only when every value is.
pub fn decide(
    action: &ActionSpec,
    trusted: bool,
    rules: &Rules,
    refusal: Option<&str>,
    environment: Option<&str>,
    fields: &BTreeMap<String, FieldValue>,
) -> Decision {
    let Some(calls) = split(fields) else {
        return Decision {
            rule: if refusal.is_some() { Rule::Never } else { Rule::Ask },
            once: action.once,
            source: RuleSource::BuiltIn,
            why: refusal.map_or_else(|| "it names too many values to decide one by one".to_owned(), str::to_owned),
        };
    };
    let mut strictest: Option<Decision> = None;
    let mut once = false;
    for (call, from_sets) in &calls {
        let mut decision = decide_one(action, trusted, rules, refusal, environment, call);
        once |= decision.once;
        if !from_sets.is_empty() && refusal.is_none() {
            let named: Vec<String> = from_sets.iter().map(|(field, value)| format!("{field} {value}")).collect();
            decision.why = format!("{} ({})", decision.why, named.join(", "));
        }
        if strictest.as_ref().is_none_or(|kept| decision.rule > kept.rule) {
            strictest = Some(decision);
        }
    }
    let mut decision = strictest.unwrap_or_else(|| decide_one(action, trusted, rules, refusal, environment, &BTreeMap::new()));
    decision.once |= once;
    decision
}

/// One call's fields, and the values it took from sets.
type Split<'a> = (BTreeMap<&'a str, &'a str>, Vec<(&'a str, &'a str)>);

/// One call per combination of the values of `fields`' sets, each with the
/// set's values it took; an empty set leaves its field out. `None` past
/// `MOST_SPLIT`.
fn split(fields: &BTreeMap<String, FieldValue>) -> Option<Vec<Split<'_>>> {
    let mut calls = vec![(BTreeMap::new(), Vec::new())];
    for (field, value) in fields {
        match value {
            FieldValue::One(value) => {
                for (call, _) in &mut calls {
                    call.insert(field.as_str(), value.as_str());
                }
            }
            FieldValue::Many(values) if values.is_empty() => {}
            FieldValue::Many(values) => {
                if calls.len().saturating_mul(values.len()) > MOST_SPLIT {
                    return None;
                }
                calls = calls
                    .into_iter()
                    .flat_map(|(call, from_sets)| {
                        values.iter().map(move |value| {
                            let mut call = call.clone();
                            call.insert(field.as_str(), value.as_str());
                            let mut from_sets = from_sets.clone();
                            from_sets.push((field.as_str(), value.as_str()));
                            (call, from_sets)
                        })
                    })
                    .collect();
            }
        }
    }
    Some(calls)
}

fn decide_one(
    action: &ActionSpec,
    trusted: bool,
    rules: &Rules,
    refusal: Option<&str>,
    environment: Option<&str>,
    fields: &BTreeMap<&str, &str>,
) -> Decision {
    let covering: Vec<&ScopedRule> = rules.0.iter().filter(|rule| rule.covers(&action.id, environment, fields)).collect();
    let once = action.once || covering.iter().any(|rule| rule.once && rule.rule != Rule::Allow);
    let decided = |rule: Rule, source: RuleSource, why: String| Decision { rule, once, source, why };
    if let Some(reason) = refusal {
        return decided(Rule::Never, RuleSource::BuiltIn, reason.to_owned());
    }
    let pick = |wanted: Rule, keep: &dyn Fn(&ScopedRule) -> bool| -> Option<&ScopedRule> {
        covering
            .iter()
            .copied()
            .filter(|rule| rule.rule == wanted && keep(rule))
            // An org's first, then the most specific.
            .max_by_key(|rule| {
                (rule.by_org(), rule.pattern.as_ref().map(|glob| specificity(&glob.0)), rule.environment.is_some())
            })
    };
    let described = |rule: &ScopedRule| -> String {
        let who = match &rule.source {
            RuleSource::Org(org) => format!("{org}'s policy"),
            _ => "your rule".to_owned(),
        };
        let mut said = format!("{who} for {}", action.label);
        if let Some(environment) = &rule.environment {
            said.push_str(&format!(" in {environment}"));
        }
        if let (Some(field), Some(pattern)) = (&rule.field, &rule.pattern) {
            said.push_str(&format!(" where {field} is {}", pattern.0));
        }
        said
    };
    if let Some(rule) = pick(Rule::Never, &|_| true) {
        return decided(Rule::Never, rule.source.clone(), described(rule));
    }
    if let Some(rule) = pick(Rule::Ask, &|rule| rule.patterned() || rule.by_org()) {
        return decided(Rule::Ask, rule.source.clone(), described(rule));
    }
    if let Some(rule) = pick(Rule::Allow, &|rule| rule.patterned() && !rule.by_org()) {
        return decided(Rule::Allow, rule.source.clone(), described(rule));
    }
    let yours = covering.iter().find(|rule| rule.source == RuleSource::Yours && !rule.patterned() && rule.action == action.id);
    if let Some(rule) = yours {
        return decided(rule.rule, RuleSource::Yours, described(rule));
    }
    if trusted {
        return decided(action.default, RuleSource::Default, format!("the default for {}", action.label));
    }
    decided(Rule::Ask, RuleSource::Untrusted, "its publisher isn't trusted yet, so every action asks".to_owned())
}

/// The environment whose patterns match `value` most closely, if any.
pub fn environment_for<'a>(value: &str, environments: &'a [(String, Vec<Glob>)]) -> Option<&'a str> {
    environments
        .iter()
        .filter_map(|(name, patterns)| {
            patterns
                .iter()
                .filter(|pattern| pattern.matches(value))
                .map(|pattern| specificity(&pattern.0))
                .max()
                .map(|best| (best, name))
        })
        .max_by(|one, other| one.0.cmp(&other.0))
        .map(|(_, name)| name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ActionKind;

    fn push() -> ActionSpec {
        ActionSpec {
            id: "push".into(),
            label: "Push a branch".into(),
            description: "d".into(),
            kind: ActionKind::Change,
            default: Rule::Ask,
            once: false,
            fields: vec!["repo".into(), "branch".into()],
        }
    }

    fn rule(rule: Rule, source: RuleSource, pattern: Option<(&str, &str)>) -> ScopedRule {
        ScopedRule {
            action: "push".into(),
            field: pattern.map(|(field, _)| field.to_owned()),
            pattern: pattern.map(|(_, glob)| Glob::new(glob)),
            environment: None,
            rule,
            once: false,
            source,
        }
    }

    fn call(branch: &str) -> BTreeMap<String, FieldValue> {
        BTreeMap::from([("repo".into(), "acme/api".into()), ("branch".into(), branch.into())])
    }

    #[test]
    fn the_precedence_holds() {
        let acme = || RuleSource::Org("acme".into());
        let cases: Vec<(&str, Vec<ScopedRule>, bool, Rule, RuleSource)> = vec![
            ("untrusted asks", vec![], false, Rule::Ask, RuleSource::Untrusted),
            ("trusted takes the default", vec![], true, Rule::Ask, RuleSource::Default),
            (
                "your action rule over the default",
                vec![rule(Rule::Allow, RuleSource::Yours, None)],
                false,
                Rule::Allow,
                RuleSource::Yours,
            ),
            (
                "your pattern allow over your action ask",
                vec![rule(Rule::Ask, RuleSource::Yours, None), rule(Rule::Allow, RuleSource::Yours, Some(("branch", "ada/*")))],
                true,
                Rule::Allow,
                RuleSource::Yours,
            ),
            (
                "an org's ask over your pattern allow",
                vec![rule(Rule::Ask, acme(), None), rule(Rule::Allow, RuleSource::Yours, Some(("branch", "ada/*")))],
                true,
                Rule::Ask,
                acme(),
            ),
            ("an org's allow is ignored", vec![rule(Rule::Allow, acme(), None)], false, Rule::Ask, RuleSource::Untrusted),
            (
                "your never over an org's ask",
                vec![rule(Rule::Ask, acme(), None), rule(Rule::Never, RuleSource::Yours, None)],
                true,
                Rule::Never,
                RuleSource::Yours,
            ),
            (
                "an org's never over everything you allow",
                vec![rule(Rule::Allow, RuleSource::Yours, None), rule(Rule::Never, acme(), Some(("branch", "main")))],
                true,
                Rule::Never,
                acme(),
            ),
        ];
        for (name, rules, trusted, expected, source) in cases {
            let branch = if name.contains("everything") { "main" } else { "ada/retry" };
            let decision = decide(&push(), trusted, &Rules(rules), None, None, &call(branch));
            assert_eq!((decision.rule, decision.source), (expected, source), "{name}: {}", decision.why);
        }
    }

    #[test]
    fn a_pattern_covers_only_what_it_matches() {
        let rules = Rules(vec![rule(Rule::Allow, RuleSource::Yours, Some(("branch", "ada/*")))]);
        assert_eq!(decide(&push(), true, &rules, None, None, &call("ada/x")).rule, Rule::Allow);
        assert_eq!(decide(&push(), true, &rules, None, None, &call("main")).rule, Rule::Ask);
        assert_eq!(decide(&push(), true, &rules, None, None, &BTreeMap::new()).rule, Rule::Ask, "no field, no match");
        let decision = decide(&push(), true, &rules, None, None, &call("ada/x"));
        assert_eq!(decision.why, "your rule for Push a branch where branch is ada/*");
    }

    #[test]
    fn built_in_refusals_beat_everything_and_once_sticks() {
        let rules = Rules(vec![rule(Rule::Allow, RuleSource::Yours, None)]);
        let refused = decide(&push(), true, &rules, Some("~/.ssh holds credentials"), None, &call("x"));
        assert_eq!((refused.rule, refused.source), (Rule::Never, RuleSource::BuiltIn));
        let once = ScopedRule { once: true, ..rule(Rule::Ask, RuleSource::Org("acme".into()), None) };
        assert!(decide(&push(), true, &Rules(vec![once]), None, None, &call("x")).once);
        assert!(decide(&ActionSpec { once: true, ..push() }, true, &Rules::default(), None, None, &call("x")).once);
    }

    fn mutate() -> ActionSpec {
        ActionSpec {
            id: "mutate".into(),
            label: "Mutate".into(),
            fields: vec!["environment".into(), "root_field".into()],
            ..push()
        }
    }

    fn allow_root(name: &str, environment: Option<&str>) -> ScopedRule {
        ScopedRule {
            action: "mutate".into(),
            environment: environment.map(str::to_owned),
            ..rule(Rule::Allow, RuleSource::Yours, Some(("root_field", name)))
        }
    }

    fn changing(environment: &str, roots: &[&str]) -> BTreeMap<String, FieldValue> {
        BTreeMap::from([
            ("environment".into(), environment.into()),
            ("root_field".into(), roots.iter().map(|root| (*root).to_owned()).collect()),
        ])
    }

    #[test]
    fn a_set_is_allowed_only_when_every_value_is() {
        let rules = Rules(vec![allow_root("createUnit", None), allow_root("renameUnit", None)]);
        let decide = |roots: &[&str]| decide(&mutate(), true, &rules, None, Some("staging"), &changing("staging", roots));
        assert_eq!(decide(&["createUnit"]).rule, Rule::Allow);
        assert_eq!(decide(&["createUnit", "renameUnit"]).rule, Rule::Allow, "each by a rule of its own");
        let one_not = decide(&["createUnit", "deleteUnit"]);
        assert_eq!(one_not.rule, Rule::Ask);
        assert_eq!(one_not.why, "the default for Mutate (root_field deleteUnit)");
        assert_eq!(decide(&[]).rule, Rule::Ask, "an empty set matches no pattern");
        let never = Rules(vec![
            ScopedRule { action: "mutate".into(), ..rule(Rule::Allow, RuleSource::Yours, None) },
            ScopedRule { action: "mutate".into(), ..rule(Rule::Never, RuleSource::Yours, Some(("root_field", "delete*"))) },
        ]);
        let refused = super::decide(&mutate(), true, &never, None, None, &changing("prod", &["createUnit", "deleteUnit"]));
        assert_eq!(refused.rule, Rule::Never, "a never on any value covers the call: {}", refused.why);
    }

    #[test]
    fn a_rule_for_one_environment_covers_only_its_calls() {
        let rules = Rules(vec![allow_root("createUnit", Some("staging"))]);
        let staging = decide(&mutate(), true, &rules, None, Some("staging"), &changing("staging", &["createUnit"]));
        assert_eq!(staging.rule, Rule::Allow);
        assert_eq!(staging.why, "your rule for Mutate in staging where root_field is createUnit (root_field createUnit)");
        assert_eq!(decide(&mutate(), true, &rules, None, Some("prod"), &changing("prod", &["createUnit"])).rule, Rule::Ask);
        assert_eq!(decide(&mutate(), true, &rules, None, None, &changing("staging", &["createUnit"])).rule, Rule::Ask);
    }

    #[test]
    fn the_most_specific_environment_wins() {
        let environments = vec![
            ("acme".to_owned(), vec![Glob::new("acme/*"), Glob::new("acme-labs/*")]),
            ("billing".to_owned(), vec![Glob::new("acme/billing-*")]),
            ("personal".to_owned(), vec![Glob::new("ada/*")]),
        ];
        assert_eq!(environment_for("acme/api", &environments), Some("acme"));
        assert_eq!(environment_for("acme/billing-api", &environments), Some("billing"));
        assert_eq!(environment_for("ada/dotfiles", &environments), Some("personal"));
        assert_eq!(environment_for("other/repo", &environments), None);
    }
}
