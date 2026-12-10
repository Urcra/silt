//! A GraphQL document read for what it does: whether any of its operations
//! changes something, the root fields each kind of operation selects, which
//! are what the server runs, and every field it selects, wherever, so a rule
//! can refuse it before it's sent.

use std::collections::{BTreeMap, BTreeSet};

use apollo_parser::cst::{self, CstNode as _};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    Query,
    Mutation,
    Subscription,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classified {
    pub operations: Vec<OperationKind>,
    /// Every field the document selects, in its operations and fragments,
    /// by name rather than alias.
    pub fields: BTreeSet<String>,
    /// The root fields each kind of operation selects, by name rather than
    /// alias, fragments spread at the root included: what the server runs,
    /// whichever name the client gave the operation.
    pub roots: BTreeMap<OperationKind, BTreeSet<String>>,
}

impl Classified {
    /// Whether it may change something: any mutation or subscription in
    /// it counts, whichever operation the request names.
    pub fn changes(&self) -> bool {
        self.operations.iter().any(|kind| *kind != OperationKind::Query)
    }

    /// The root fields its mutations and subscriptions select, in every
    /// operation, whichever the request names.
    pub fn changed(&self) -> BTreeSet<String> {
        self.roots
            .iter()
            .filter(|(kind, _)| **kind != OperationKind::Query)
            .flat_map(|(_, names)| names.iter().cloned())
            .collect()
    }
}

/// Reads `document`, refusing one that doesn't parse or holds anything but
/// operations and fragments.
pub fn classify(document: &str) -> Result<Classified, String> {
    let tree = apollo_parser::Parser::new(document).parse();
    if let Some(error) = tree.errors().next() {
        return Err(format!("the request isn't valid GraphQL: {}", error.message()));
    }
    let mut operations = Vec::new();
    let mut fields = BTreeSet::new();
    let mut fragments = BTreeMap::new();
    let mut tops = Vec::new();
    for definition in tree.document().definitions() {
        match definition {
            cst::Definition::OperationDefinition(operation) => {
                let kind = match operation.operation_type() {
                    Some(kind) if kind.mutation_token().is_some() => OperationKind::Mutation,
                    Some(kind) if kind.subscription_token().is_some() => OperationKind::Subscription,
                    _ => OperationKind::Query,
                };
                operations.push(kind);
                if let Some(selections) = operation.selection_set() {
                    collect(&selections, &mut fields);
                    tops.push((kind, selections));
                }
            }
            cst::Definition::FragmentDefinition(fragment) => {
                if let Some(selections) = fragment.selection_set() {
                    collect(&selections, &mut fields);
                    if let Some(name) = fragment.fragment_name().and_then(|name| name.name()) {
                        fragments.insert(name.text().to_string(), selections);
                    }
                }
            }
            other => return Err(format!("a request holds operations and fragments only, not {:?}", other.syntax().kind())),
        }
    }
    if operations.is_empty() {
        return Err("the request holds no operation".into());
    }
    let mut roots: BTreeMap<OperationKind, BTreeSet<String>> = BTreeMap::new();
    for (kind, selections) in tops {
        root(&selections, &fragments, &mut BTreeSet::new(), roots.entry(kind).or_default())?;
    }
    Ok(Classified { operations, fields, roots })
}

/// The fields `selections` selects at its own level, fragments spread in
/// it walked as if written there. `__typename` and the like change nothing.
fn root(
    selections: &cst::SelectionSet,
    fragments: &BTreeMap<String, cst::SelectionSet>,
    spread: &mut BTreeSet<String>,
    names: &mut BTreeSet<String>,
) -> Result<(), String> {
    for selection in selections.selections() {
        match selection {
            cst::Selection::Field(field) => {
                if let Some(name) = field.name().map(|name| name.text().to_string())
                    && !name.starts_with("__")
                {
                    names.insert(name);
                }
            }
            cst::Selection::InlineFragment(fragment) => {
                if let Some(inner) = fragment.selection_set() {
                    root(&inner, fragments, spread, names)?;
                }
            }
            cst::Selection::FragmentSpread(fragment) => {
                let Some(name) = fragment.fragment_name().and_then(|name| name.name()).map(|name| name.text().to_string()) else {
                    continue;
                };
                if !spread.insert(name.clone()) {
                    continue;
                }
                let inner = fragments.get(&name).ok_or_else(|| format!("the request has no fragment {name}"))?;
                root(inner, fragments, spread, names)?;
                spread.remove(&name);
            }
        }
    }
    Ok(())
}

fn collect(selections: &cst::SelectionSet, fields: &mut BTreeSet<String>) {
    for selection in selections.selections() {
        match selection {
            cst::Selection::Field(field) => {
                if let Some(name) = field.name() {
                    fields.insert(name.text().to_string());
                }
                if let Some(inner) = field.selection_set() {
                    collect(&inner, fields);
                }
            }
            cst::Selection::InlineFragment(fragment) => {
                if let Some(inner) = fragment.selection_set() {
                    collect(&inner, fields);
                }
            }
            cst::Selection::FragmentSpread(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mutation_anywhere_is_a_change() {
        let read = classify("{ vehicle(id: 1) { id name } }").unwrap();
        assert!(!read.changes());
        assert_eq!(read.fields, BTreeSet::from(["vehicle".into(), "id".into(), "name".into()]));
        let two = classify("query A { a } mutation B { setOta(on: true) { id } }").unwrap();
        assert!(two.changes(), "whatever operationName picks");
        assert!(classify("subscription { trips { id } }").unwrap().changes());
    }

    #[test]
    fn aliases_and_fragments_hide_no_field() {
        let sneaky = classify(
            "query { car { where: position { lat lon } ...Spot } } fragment Spot on Car { ... on Car { geo { latitude } } }",
        )
        .unwrap();
        for field in ["position", "lat", "lon", "geo", "latitude"] {
            assert!(sneaky.fields.contains(field), "{field}: {:?}", sneaky.fields);
        }
        assert!(!sneaky.fields.contains("where"), "an alias isn't a field");
    }

    #[test]
    fn the_root_fields_are_what_runs_whatever_the_names_around_them() {
        let user = classify(
            r#"mutation addDebugCommands { addUnitDebugCommand(input: { data: "{\"ssh\": false}", unitId: "d5b070af141c99d4" }) }"#,
        )
        .unwrap();
        assert_eq!(user.changed(), BTreeSet::from(["addUnitDebugCommand".into()]), "not the operation's name");
        let aliased = classify("mutation ok { addUnitDebugCommand: deleteUnit(id: 1) { id } }").unwrap();
        assert_eq!(aliased.changed(), BTreeSet::from(["deleteUnit".into()]), "not an alias");
        let spread = classify(
            "mutation { ...Both } fragment Both on Mutation { a: setOta { id } ... on Mutation { deleteUnit { id } } ...Both __typename }",
        )
        .unwrap();
        assert_eq!(spread.changed(), BTreeSet::from(["setOta".into(), "deleteUnit".into()]), "fragments at the root");
        let several = classify("query Read { units { id } } mutation Fine { setOta } mutation Other { deleteUnit }").unwrap();
        assert_eq!(several.changed(), BTreeSet::from(["setOta".into(), "deleteUnit".into()]), "every operation");
        assert_eq!(several.roots[&OperationKind::Query], BTreeSet::from(["units".into()]));
        assert!(classify("mutation { ...Missing }").unwrap_err().contains("no fragment Missing"));
    }

    #[test]
    fn what_isnt_a_request_is_refused() {
        assert!(classify("{ unclosed").is_err());
        assert!(classify("type Car { id: ID }").unwrap_err().contains("operations and fragments only"));
        assert!(classify("").is_err());
    }
}
