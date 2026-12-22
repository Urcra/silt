//! What Codex asks the person, as Silt asks it: its approvals as
//! permission requests, with the options `codex-acp` offered, and its
//! questions as forms. Each keeps the answer every option gives, to send
//! back as the JSON-RPC response once the person picks one.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::host::{Permission, Question, QuestionChoice, QuestionField};

/// A request waiting on the person, and what to answer it with.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Waiting {
    /// The JSON-RPC id Codex gave the request.
    pub(super) rpc: Value,
    pub(super) answers: Answers,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Answers {
    /// Each option's response, by its id, and the one that refuses.
    Options { by_option: Vec<(String, Value)>, refused: Value },
    /// A form's fields, by whether they take several choices.
    Form { multi: HashMap<String, bool>, shape: Form },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    /// `item/tool/requestUserInput`'s: each question's answers.
    UserInput,
    /// An MCP server's elicitation.
    Elicitation,
}

impl Waiting {
    /// The response for the option `option`, or for a refusal.
    pub(super) fn answer(&self, option: Option<&str>) -> Value {
        match &self.answers {
            Answers::Options { by_option, refused } => option
                .and_then(|option| by_option.iter().find(|(id, _)| id == option))
                .map_or_else(|| refused.clone(), |(_, answer)| answer.clone()),
            Answers::Form { shape, .. } => self.form(None, *shape),
        }
    }

    /// The response giving a form's `answers`, or declining it.
    pub(super) fn answer_form(&self, answers: Option<Vec<(String, Vec<String>)>>) -> Value {
        match &self.answers {
            Answers::Form { shape, .. } => self.form(answers, *shape),
            Answers::Options { refused, .. } => refused.clone(),
        }
    }

    fn form(&self, answers: Option<Vec<(String, Vec<String>)>>, shape: Form) -> Value {
        let Answers::Form { multi, .. } = &self.answers else { return Value::Null };
        match shape {
            Form::UserInput => {
                let answers: serde_json::Map<String, Value> =
                    answers.unwrap_or_default().into_iter().map(|(key, values)| (key, json!({"answers": values}))).collect();
                json!({"answers": answers})
            }
            Form::Elicitation => {
                let mut answer: Value = crate::host::answered(answers, multi);
                answer["_meta"] = Value::Null;
                answer.as_object_mut().map(|answer| answer.entry("content").or_insert(Value::Null));
                answer
            }
        }
    }
}

/// An option: its id, what it says, its kind, and the response it gives.
struct Offer(String, String, &'static str, Value);

fn offer(id: &str, name: impl Into<String>, kind: &'static str, answer: Value) -> Offer {
    Offer(id.to_owned(), name.into(), kind, answer)
}

/// What Silt asks for a request Codex sent, by its method, and what it
/// waits for; none for a request that isn't one to ask the person.
pub(super) fn asked(
    id: u64,
    rpc: Value,
    method: &str,
    params: &Value,
    call: impl Fn(&str) -> Option<CallSaid>,
) -> Option<(AskEvent, Waiting)> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
    let item = text("itemId").map(|item| super::call_id(&item)).unwrap_or_default();
    let said = call(&item);
    let waiting = |answers| Waiting { rpc: rpc.clone(), answers };
    let permission = |title: String, kind: Option<&str>, offers: Vec<Offer>, locations: Vec<String>, refused: Value| {
        let permission = Permission {
            id,
            title,
            options: offers.iter().map(|Offer(id, name, _, _)| (id.clone(), name.clone())).collect(),
            tool_kind: kind.map(str::to_owned),
            tool_call_id: item.clone(),
            option_kinds: offers.iter().map(|Offer(id, _, kind, _)| (id.clone(), (*kind).to_owned())).collect(),
            locations: locations.into_iter().map(Into::into).collect(),
        };
        let by_option = offers.into_iter().map(|Offer(id, _, _, answer)| (id, answer)).collect();
        (AskEvent::Permission(permission), waiting(Answers::Options { by_option, refused }))
    };
    match method {
        "item/commandExecution/requestApproval" => {
            let command = text("command").map(|command| super::read::shown_command(&command));
            let title =
                command.or_else(|| said.as_ref().map(|said| said.title.clone())).unwrap_or_else(|| "Run a command".to_owned());
            let reason = text("reason").filter(|reason| !reason.is_empty());
            let title = match reason {
                Some(reason) => format!("{title} ({reason})"),
                None => title,
            };
            Some(permission(title, Some("execute"), command_offers(params), Vec::new(), json!({"decision": "cancel"})))
        }
        "item/fileChange/requestApproval" => {
            let title = said.as_ref().map_or_else(|| "Edit files".to_owned(), |said| said.title.clone());
            let decision = |decision: &str| json!({"decision": decision});
            let offers = vec![
                offer("allow_once", "Yes, proceed", "allow_once", decision("accept")),
                offer(
                    "allow_for_session",
                    "Yes, and don't ask again for these files",
                    "allow_always",
                    decision("acceptForSession"),
                ),
                offer("decline", "No, continue without it", "reject_once", decision("decline")),
                offer("cancel", "No, and tell Codex what to do differently", "reject_once", decision("cancel")),
            ];
            let locations = said.map(|said| said.paths).unwrap_or_default();
            Some(permission(title, Some("edit"), offers, locations, decision("cancel")))
        }
        "item/permissions/requestApproval" => {
            let requested = params.get("permissions").cloned().unwrap_or_else(|| json!({}));
            // What's granted takes what was asked, without what wasn't.
            let granted: serde_json::Map<String, Value> = requested
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let grant = |scope: &str| json!({"permissions": granted, "scope": scope});
            let refused = json!({"permissions": {}, "scope": "turn"});
            let offers = vec![
                offer("allow_permissions_turn", "Yes, grant these permissions for this turn", "allow_once", grant("turn")),
                offer(
                    "allow_permissions_session",
                    "Yes, grant these permissions for this session",
                    "allow_always",
                    grant("session"),
                ),
                offer("reject_permissions", "No, continue without permissions", "reject_once", refused.clone()),
            ];
            let reason = text("reason").filter(|reason| !reason.is_empty());
            let title = reason.map_or_else(
                || "Grant Codex more permissions".to_owned(),
                |reason| format!("Grant Codex more permissions: {reason}"),
            );
            Some(permission(title, None, offers, Vec::new(), refused))
        }
        "mcpServer/elicitation/request" => {
            let accept = |meta: Value| json!({"action": "accept", "content": null, "_meta": meta});
            let refused = json!({"action": "cancel", "content": null, "_meta": null});
            let tool_approval = params.pointer("/_meta/codex_approval_kind").and_then(Value::as_str) == Some("mcp_tool_call");
            if tool_approval {
                let persist = params.pointer("/_meta/persist");
                let persists = |how: &str| match persist {
                    Some(Value::String(one)) => one == how,
                    Some(Value::Array(all)) => all.iter().any(|one| one.as_str() == Some(how)),
                    _ => false,
                };
                let mut offers = vec![offer("allow_once", "Yes, proceed", "allow_once", accept(Value::Null))];
                if persists("session") {
                    offers.push(offer(
                        "allow_session",
                        "Yes, and don't ask again this session",
                        "allow_always",
                        accept(json!({"persist": "session"})),
                    ));
                }
                if persists("always") {
                    offers.push(offer(
                        "allow_always",
                        "Yes, and don't ask again",
                        "allow_always",
                        accept(json!({"persist": "always"})),
                    ));
                }
                offers.push(offer("cancel", "No", "reject_once", refused.clone()));
                let title = text("message").filter(|message| !message.is_empty()).unwrap_or_else(|| "Run an MCP tool".to_owned());
                return Some(permission(title, None, offers, Vec::new(), refused));
            }
            let question = Question::of(id, params)?;
            let multi = question.fields.iter().map(|field| (field.key.clone(), field.multi)).collect();
            Some((AskEvent::Question(question), waiting(Answers::Form { multi, shape: Form::Elicitation })))
        }
        "item/tool/requestUserInput" => {
            let questions = params.get("questions").and_then(Value::as_array)?;
            let fields: Vec<QuestionField> = questions
                .iter()
                .filter_map(|question| {
                    let text = |key: &str| question.get(key).and_then(Value::as_str).map(str::to_owned);
                    let key = text("id")?;
                    Some(QuestionField {
                        title: text("header").filter(|header| !header.is_empty()).unwrap_or_else(|| key.clone()),
                        description: text("question"),
                        options: question
                            .get("options")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|option| {
                                let label = option.get("label")?.as_str()?.to_owned();
                                let description = option.get("description").and_then(Value::as_str).map(str::to_owned);
                                Some(QuestionChoice { value: label.clone(), label, description })
                            })
                            .collect(),
                        multi: false,
                        required: true,
                        key,
                    })
                })
                .collect();
            let message = match fields.as_slice() {
                [only] => only.description.clone().unwrap_or_default(),
                _ => "Codex asks".to_owned(),
            };
            let multi = fields.iter().map(|field| (field.key.clone(), false)).collect();
            let question = Question { id, message, fields };
            Some((AskEvent::Question(question), waiting(Answers::Form { multi, shape: Form::UserInput })))
        }
        _ => None,
    }
}

/// What Silt asks.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum AskEvent {
    Permission(Permission),
    Question(Question),
}

/// What Codex announced of the call an approval is for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CallSaid {
    pub(super) title: String,
    pub(super) paths: Vec<String>,
}

/// The options for a command: those Codex lists as available, else those
/// it takes, each with the decision it sends.
fn command_offers(params: &Value) -> Vec<Offer> {
    let decision = |decision: Value| json!({"decision": decision});
    let network = params.get("networkApprovalContext").is_some_and(|context| !context.is_null());
    let listed: Vec<Value> = match params.get("availableDecisions").and_then(Value::as_array) {
        Some(listed) if !listed.is_empty() => listed.clone(),
        _ => {
            let mut decisions = vec![json!("accept"), json!("acceptForSession")];
            if network {
                let amendments = params.get("proposedNetworkPolicyAmendments").and_then(Value::as_array);
                decisions.extend(
                    amendments
                        .into_iter()
                        .flatten()
                        .map(|amendment| json!({"applyNetworkPolicyAmendment": {"network_policy_amendment": amendment}})),
                );
            } else if let Some(amendment) =
                params.get("proposedExecpolicyAmendment").and_then(Value::as_array).filter(|prefix| !prefix.is_empty())
            {
                decisions.push(json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": amendment}}));
            }
            decisions.extend([json!("decline"), json!("cancel")]);
            decisions
        }
    };
    let mut networks = 0;
    let mut offers: Vec<Offer> = listed
        .into_iter()
        .filter_map(|listed| {
            let offered = match listed.as_str() {
                Some("accept") => offer(
                    "allow_once",
                    if network { "Yes, just this once" } else { "Yes, proceed" },
                    "allow_once",
                    decision(listed),
                ),
                Some("acceptForSession") => offer(
                    "allow_for_session",
                    if network {
                        "Yes, and allow this host for this conversation"
                    } else {
                        "Yes, and don't ask again for this command in this session"
                    },
                    "allow_always",
                    decision(listed),
                ),
                Some("decline") => offer("decline", "No, continue without running it", "reject_once", decision(listed)),
                Some("cancel") => offer("cancel", "No, and tell Codex what to do differently", "reject_once", decision(listed)),
                Some(_) => return None,
                None => {
                    if let Some(prefix) =
                        listed.pointer("/acceptWithExecpolicyAmendment/execpolicy_amendment").and_then(Value::as_array)
                    {
                        let prefix: Vec<&str> = prefix.iter().filter_map(Value::as_str).collect();
                        let prefix = prefix.join(" ");
                        if prefix.contains('\n') {
                            return None;
                        }
                        offer(
                            "accept_execpolicy_amendment",
                            format!("Yes, and don't ask again for commands that start with `{prefix}`"),
                            "allow_always",
                            decision(listed),
                        )
                    } else {
                        let amendment = listed.pointer("/applyNetworkPolicyAmendment/network_policy_amendment")?;
                        let allows = amendment.get("action").and_then(Value::as_str) == Some("allow");
                        networks += 1;
                        offer(
                            &format!("apply_network_policy_amendment:{}", networks - 1),
                            if allows {
                                "Yes, and allow this host in the future"
                            } else {
                                "No, and block this host in the future"
                            },
                            if allows { "allow_always" } else { "reject_always" },
                            decision(listed),
                        )
                    }
                }
            };
            Some(offered)
        })
        .collect();
    offers.sort_by_key(|Offer(_, _, kind, _)| match *kind {
        "allow_once" => 0,
        "allow_always" => 1,
        _ => 2,
    });
    offers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: &str, params: Value) -> (AskEvent, Waiting) {
        let said = |item: &str| {
            (item == "exec-1").then(|| CallSaid { title: "Edit hello.txt".to_owned(), paths: vec!["/work/hello.txt".to_owned()] })
        };
        asked(7, json!(0), method, &params, said).expect("asked")
    }

    #[test]
    fn a_file_change_is_asked_about_and_answered_with_the_option_picked() {
        // As Codex 0.179.0 asked it, for the fileChange item announced before it.
        let params: Value = serde_json::from_str(include_str!("../../tests/codex-app/file-change-approval.json")).expect("json");
        let (AskEvent::Permission(permission), waiting) = request("item/fileChange/requestApproval", params) else {
            panic!("a permission")
        };
        assert_eq!(permission.title, "Edit hello.txt");
        assert_eq!(permission.tool_call_id, "exec-1");
        assert_eq!(permission.tool_kind.as_deref(), Some("edit"));
        assert_eq!(permission.locations, [std::path::PathBuf::from("/work/hello.txt")]);
        let kinds: Vec<(&str, &str)> = permission.option_kinds.iter().map(|(id, kind)| (id.as_str(), kind.as_str())).collect();
        assert_eq!(
            kinds,
            [
                ("allow_once", "allow_once"),
                ("allow_for_session", "allow_always"),
                ("decline", "reject_once"),
                ("cancel", "reject_once")
            ]
        );
        assert_eq!(waiting.answer(Some("allow_once")), json!({"decision": "accept"}));
        assert_eq!(waiting.answer(Some("allow_for_session")), json!({"decision": "acceptForSession"}));
        assert_eq!(waiting.answer(None), json!({"decision": "cancel"}), "a refusal cancels");
        assert_eq!(waiting.rpc, json!(0));
    }

    #[test]
    fn a_commands_options_follow_what_codex_proposes() {
        let params = json!({
            "threadId": "t", "turnId": "u", "itemId": "call_9", "command": "/bin/bash -lc 'cargo test'",
            "proposedExecpolicyAmendment": ["cargo", "test"],
        });
        let (AskEvent::Permission(permission), waiting) = request("item/commandExecution/requestApproval", params) else {
            panic!("a permission")
        };
        assert_eq!(permission.title, "cargo test");
        let ids: Vec<&str> = permission.options.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["allow_once", "allow_for_session", "accept_execpolicy_amendment", "decline", "cancel"]);
        assert_eq!(
            waiting.answer(Some("accept_execpolicy_amendment")),
            json!({"decision": {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["cargo", "test"]}}})
        );
    }

    #[test]
    fn a_question_is_a_form_whose_answers_go_back_by_question() {
        let params = json!({"threadId": "t", "turnId": "u", "itemId": "i", "isBlocking": true, "questions": [
            {"id": "db", "header": "Database", "question": "Which one?", "isOther": false, "isSecret": false,
             "options": [{"label": "SQLite", "description": "local"}, {"label": "Postgres", "description": "server"}]}
        ]});
        let (AskEvent::Question(question), waiting) = request("item/tool/requestUserInput", params) else { panic!("a question") };
        assert_eq!(question.message, "Which one?");
        assert_eq!(question.fields[0].options[1].value, "Postgres");
        let answer = waiting.answer_form(Some(vec![("db".to_owned(), vec!["SQLite".to_owned()])]));
        assert_eq!(answer, json!({"answers": {"db": {"answers": ["SQLite"]}}}));
        assert_eq!(waiting.answer_form(None), json!({"answers": {}}));
    }
}
