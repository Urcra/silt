//! What crosses the `silt:plugin@1` world as JSON: the tools a plugin
//! offers, the call it prepares, the context it's given, and what it
//! returns. The world's capability interfaces are typed WIT; these are the
//! plugin's own descriptions, which the host checks before drawing or
//! running anything.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::card::Card;
use crate::effect::Effect;

/// A tool the plugin offers agents, mapped to one of its actions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Tool {
    /// Unique within the plugin; agents see it prefixed with the plugin's.
    pub name: String,
    pub description: String,
    /// A JSON Schema for its input.
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub input_schema: Value,
    /// The action its calls are, unless `prepare` says which.
    pub action: String,
}

/// A call as the plugin prepared it. The host adds what the plugin can't
/// choose: the plugin, its version, the tool and the agent's input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Call {
    pub action: String,
    /// The fields its action's rules may match on.
    #[serde(default)]
    pub fields: BTreeMap<String, FieldValue>,
    pub card: Card,
    #[serde(default)]
    pub effects: Vec<Effect>,
}

/// A field's value: one, or a set, such as every root field a GraphQL
/// document runs. A call with a set is decided as one call per value, and
/// is allowed only when each would be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(untagged)]
pub enum FieldValue {
    One(String),
    Many(BTreeSet<String>),
}

impl FieldValue {
    /// The value, when there's exactly one.
    pub fn as_one(&self) -> Option<&str> {
        match self {
            Self::One(value) => Some(value),
            Self::Many(_) => None,
        }
    }

    pub fn values(&self) -> Vec<&str> {
        match self {
            Self::One(value) => vec![value],
            Self::Many(values) => values.iter().map(String::as_str).collect(),
        }
    }
}

impl From<String> for FieldValue {
    fn from(value: String) -> Self {
        Self::One(value)
    }
}

impl From<&str> for FieldValue {
    fn from(value: &str) -> Self {
        Self::One(value.to_owned())
    }
}

impl From<&String> for FieldValue {
    fn from(value: &String) -> Self {
        Self::One(value.clone())
    }
}

impl From<BTreeSet<String>> for FieldValue {
    fn from(values: BTreeSet<String>) -> Self {
        Self::Many(values)
    }
}

impl FromIterator<String> for FieldValue {
    fn from_iter<T: IntoIterator<Item = String>>(values: T) -> Self {
        Self::Many(values.into_iter().collect())
    }
}

/// What a plugin is told about the call it's handling.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Context {
    pub thread: String,
    pub workspace: String,
    /// The environment the host picked from the call's fields, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// The environments configured, with their patterns, so `prepare` can
    /// say which one a call goes to.
    #[serde(default)]
    pub environments: BTreeMap<String, Vec<String>>,
}

/// What a call returns to the agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Output {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub data: Option<Value>,
}

impl Output {
    pub fn text(text: impl Into<String>) -> Self {
        Self { text: text.into(), data: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_a_string_or_a_list_of_them() {
        let call: Call = serde_json::from_value(serde_json::json!({
            "action": "mutate",
            "fields": {"environment": "prod", "root_field": ["setOta", "addUnit", "setOta"]},
            "card": {"title": "Mutate prod", "blocks": []},
        }))
        .unwrap();
        assert_eq!(call.fields["environment"], FieldValue::One("prod".into()));
        assert_eq!(call.fields["root_field"].values(), ["addUnit", "setOta"]);
        assert_eq!(serde_json::to_value(&call.fields["environment"]).unwrap(), "prod", "a plain string, as before");
    }
}
