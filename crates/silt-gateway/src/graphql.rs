//! GraphQL a sandbox sends straight to an API through the gateway (ADR
//! 0093), for an environment a plugin lets agents reach directly, such as
//! staging: reads go, a change is refused unless the person's rules allow
//! every root field it runs, and what a data rule keeps from agents is
//! refused both ways. What can't be
//! read, a persisted query's hash, an upload, a subscription's socket, is
//! refused rather than passed unread.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use silt_access::{DataClass, Schema};
use silt_plugin::{ActionSpec, FieldValue, Rule, Rules};

/// A GraphQL endpoint the gateway reads requests to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphqlRule {
    pub host: String,
    /// Its path, such as `/graphql`.
    pub path: String,
    /// Which changes may go straight to it.
    pub changes: Changes,
    pub data: Vec<DataClass>,
    /// Its schema, for data rules that see past field names.
    pub schema: Option<Arc<Schema>>,
    /// Where changes go instead, for the refusal to say.
    pub plugin: String,
}

/// The rules that decide the plugin's change action, applied here as
/// they are to its tool, except that what they'd ask the person about is
/// refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub action: ActionSpec,
    pub trusted: bool,
    pub rules: Rules,
    /// The endpoint's environment, which its rules may be for.
    pub environment: String,
}

impl Changes {
    /// Whether a change running `roots`, the root fields it selects, goes.
    fn allow(&self, roots: std::collections::BTreeSet<String>) -> Result<(), String> {
        let fields = BTreeMap::from([
            ("environment".to_owned(), FieldValue::from(self.environment.as_str())),
            ("root_field".to_owned(), FieldValue::from(roots)),
        ]);
        let decision = silt_plugin::decide(&self.action, self.trusted, &self.rules, None, Some(&self.environment), &fields);
        if decision.rule == Rule::Allow { Ok(()) } else { Err(decision.why) }
    }
}

impl GraphqlRule {
    pub fn covers(&self, host: &str, path: &str) -> bool {
        self.host.eq_ignore_ascii_case(host) && path.trim_end_matches('/') == self.path.trim_end_matches('/')
    }

    /// Checks one document.
    fn document(&self, document: &str) -> Result<(), String> {
        let classified = silt_access::classify(document)?;
        if classified.changes() {
            if let Some(schema) = &self.schema {
                schema.check_changes(&classified)?;
            }
            if let Err(why) = self.changes.allow(classified.changed()) {
                return Err(format!(
                    "it changes something ({why}), which goes through the {} plugin's mutate tool, where the person approves it",
                    self.plugin
                ));
            }
        }
        for class in &self.data {
            if let Some(finding) = silt_access::graphql_fields(*class, &classified.fields) {
                return Err(format!("{}, and {} is kept from agents here", finding.what, class.label()));
            }
            if let Some(schema) = &self.schema
                && let Some(finding) = schema.finding(*class, document)?
            {
                return Err(format!("{}, and it's kept from agents here", finding.what));
            }
        }
        Ok(())
    }

    /// Checks a request: `query` is its URL's query string, `body` all of
    /// its body.
    pub fn request(&self, method: &str, query: Option<&str>, content_type: Option<&str>, body: &[u8]) -> Result<(), String> {
        if method.eq_ignore_ascii_case("GET") {
            let fields = form(query.unwrap_or_default());
            let document = fields.iter().find(|(name, _)| name == "query").map(|(_, value)| value.as_str());
            let Some(document) = document else {
                return Err("a GET without a query, such as a persisted query's hash, can't be read".into());
            };
            return self.document(document);
        }
        if !method.eq_ignore_ascii_case("POST") {
            return Err(format!("{method} isn't how a GraphQL request is sent"));
        }
        let kind = content_type.unwrap_or_default().split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        match kind.as_str() {
            "application/graphql" => self.document(std::str::from_utf8(body).map_err(|_| "the document isn't text")?),
            "application/json" | "" => {
                let value: Value = serde_json::from_slice(body).map_err(|_| "the body isn't JSON")?;
                let operations = match value {
                    Value::Array(batch) => batch,
                    one => vec![one],
                };
                if operations.is_empty() {
                    return Err("an empty batch".into());
                }
                for operation in &operations {
                    let document = operation
                        .get("query")
                        .and_then(Value::as_str)
                        .ok_or("a request without its document, such as a persisted query's hash, can't be read")?;
                    self.document(document)?;
                }
                Ok(())
            }
            other => Err(format!("{other} can't be read, so isn't let through")),
        }
    }

    /// Checks an answer before the sandbox gets it.
    pub fn answer(&self, body: &[u8]) -> Result<(), String> {
        if self.data.is_empty() {
            return Ok(());
        }
        let value: Value = serde_json::from_slice(body).map_err(|_| "its answer isn't JSON, which a data rule can't check")?;
        for class in &self.data {
            if let Some(finding) = silt_access::json(*class, &value) {
                return Err(format!("the answer was kept: {}, and {} is kept from agents here", finding.what, class.label()));
            }
        }
        Ok(())
    }
}

/// `query`'s fields, `+` and `%XX` decoded.
fn form(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(name), decode(value))
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'+' => out.push(b' '),
            b'%' if at + 2 < bytes.len() => {
                match std::str::from_utf8(&bytes[at + 1..at + 3]).ok().and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        at += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use silt_plugin::{ActionKind, Glob, RuleSource, ScopedRule};

    use super::*;

    fn allow(environment: Option<&str>, root_field: Option<&str>) -> ScopedRule {
        ScopedRule {
            action: "mutate".into(),
            field: root_field.map(|_| "root_field".into()),
            pattern: root_field.map(|field| Glob(field.into())),
            environment: environment.map(str::to_owned),
            rule: Rule::Allow,
            once: false,
            source: RuleSource::Yours,
        }
    }

    fn rule(rules: Vec<ScopedRule>) -> GraphqlRule {
        GraphqlRule {
            host: "staging.fleet.example".into(),
            path: "/graphql".into(),
            changes: Changes {
                action: ActionSpec {
                    id: "mutate".into(),
                    label: "Mutate".into(),
                    description: String::new(),
                    kind: ActionKind::Change,
                    default: Rule::Ask,
                    once: false,
                    fields: vec!["environment".into(), "root_field".into()],
                },
                trusted: true,
                rules: Rules(rules),
                environment: "staging".into(),
            },
            data: vec![DataClass::Location],
            schema: None,
            plugin: "fleet-api".into(),
        }
    }

    fn post(rule: &GraphqlRule, document: &str) -> Result<(), String> {
        let body = serde_json::json!({ "query": document }).to_string();
        rule.request("POST", None, Some("application/json"), body.as_bytes())
    }

    #[test]
    fn reads_go_and_changes_go_through_the_plugin() {
        let strict = rule(Vec::new());
        assert!(strict.request("POST", None, Some("application/json"), br#"{"query": "{ vehicle { id } }"}"#).is_ok());
        let change = strict.request("POST", None, Some("application/json"), br#"{"query": "mutation { setOta { id } }"}"#);
        assert!(change.unwrap_err().contains("fleet-api plugin's mutate tool"));
        assert!(rule(vec![allow(None, None)]).request("POST", None, None, br#"{"query": "mutation { setOta { id } }"}"#).is_ok());
        let batch = br#"[{"query": "{ a }"}, {"query": "mutation { b }"}]"#;
        assert!(strict.request("POST", None, Some("application/json"), batch).is_err(), "a change hidden in a batch");
    }

    #[test]
    fn a_change_goes_only_when_every_root_field_it_runs_is_allowed() {
        let allowed = rule(vec![allow(Some("staging"), Some("addUnitDebugCommand"))]);
        let wanted = r#"mutation addDebugCommands { addUnitDebugCommand(input: { unitId: "d5b070af141c99d4" }) { id } }"#;
        assert!(post(&allowed, wanted).is_ok());
        let spoofed = post(&allowed, r#"mutation addUnitDebugCommand { deleteUnit(id: "x") }"#).unwrap_err();
        assert!(spoofed.contains("root_field deleteUnit"), "the operation's name allows nothing: {spoofed}");
        assert!(post(&allowed, "mutation { addUnitDebugCommand: deleteUnit(id: 1) }").is_err(), "an alias isn't the field");
        assert!(post(&allowed, "mutation { a: addUnitDebugCommand(input: {}) { id } }").is_ok());
        assert!(post(&allowed, "mutation { addUnitDebugCommand(input: {}) { id } deleteUnit(id: 1) }").is_err());
        let spread = "mutation { ...More } fragment More on Mutation { addUnitDebugCommand(input: {}) { id } deleteUnit(id: 1) }";
        assert!(post(&allowed, spread).is_err(), "a fragment's root fields count");
        let two = "mutation Ok { addUnitDebugCommand(input: {}) { id } } mutation Other { deleteUnit(id: 1) }";
        assert!(post(&allowed, two).is_err(), "every operation in the document counts, whichever is picked");
        let body = serde_json::json!({ "query": two, "operationName": "Ok" }).to_string();
        assert!(allowed.request("POST", None, None, body.as_bytes()).is_err());
        assert!(allowed.request("GET", Some("query=mutation+%7B+addUnitDebugCommand+%7D"), None, b"").is_ok());
        assert!(allowed.request("GET", Some("query=mutation+%7B+deleteUnit+%7D"), None, b"").is_err());
        let batch = br#"[{"query": "mutation { addUnitDebugCommand }"}, {"query": "mutation { deleteUnit }"}]"#;
        assert!(allowed.request("POST", None, None, batch).is_err(), "one change in a batch not allowed");
        let elsewhere = rule(vec![allow(Some("production"), Some("addUnitDebugCommand"))]);
        assert!(post(&elsewhere, "mutation { addUnitDebugCommand }").is_err(), "a rule for another environment");
    }

    #[test]
    fn a_change_to_a_root_field_the_schema_lacks_is_refused() {
        let introspection = serde_json::json!({"data": {"__schema": {
            "queryType": {"name": "Query"},
            "mutationType": {"name": "Mutation"},
            "types": [
                {"kind": "OBJECT", "name": "Query", "fields": [{"name": "unit", "type": {"kind": "SCALAR", "name": "ID"}}]},
                {"kind": "OBJECT", "name": "Mutation", "fields": [
                    {"name": "addUnitDebugCommand", "type": {"kind": "SCALAR", "name": "ID"}}
                ]},
            ],
        }}});
        let mut rule = rule(vec![allow(None, None)]);
        rule.schema = Some(Arc::new(Schema::from_introspection(&introspection).expect("a schema")));
        assert!(post(&rule, "mutation { addUnitDebugCommand }").is_ok());
        assert!(post(&rule, "mutation { removeUnit }").unwrap_err().contains("no mutation removeUnit"));
    }

    #[test]
    fn what_cant_be_read_is_refused() {
        let open = rule(vec![allow(None, None)]);
        let persisted = br#"{"extensions": {"persistedQuery": {"version": 1, "sha256Hash": "abc"}}}"#;
        assert!(open.request("POST", None, Some("application/json"), persisted).is_err());
        assert!(open.request("GET", Some("extensions=%7B%7D"), None, b"").is_err());
        assert!(open.request("POST", None, Some("multipart/form-data; boundary=x"), b"").is_err());
        assert!(open.request("GET", Some("query=%7B+vehicle+%7B+id+%7D+%7D"), None, b"").is_ok());
        assert!(open.request("GET", Some("query=mutation+%7B+a+%7D"), None, b"").is_ok(), "changes allowed here");
        assert!(rule(Vec::new()).request("GET", Some("query=mutation+%7B+a+%7D"), None, b"").is_err());
    }

    #[test]
    fn location_is_refused_both_ways() {
        let rule = rule(Vec::new());
        let asks = rule.request("POST", None, None, br#"{"query": "{ vehicle { lastPosition { lat } } }"}"#);
        assert!(asks.unwrap_err().contains("location"));
        assert!(rule.answer(br#"{"data": {"vehicle": {"id": 1}}}"#).is_ok());
        assert!(rule.answer(br#"{"data": {"vehicle": {"spot": {"latitude": 59.33, "longitude": 18.07}}}}"#).is_err());
        assert_eq!(decode("a%20b+c%2"), "a b c%2");
    }
}
