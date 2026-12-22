//! What a Codex thread lets the person choose: its modes, under the ids
//! `codex-acp` gives them, which presets and remembered choices key on, its
//! model and reasoning effort, its collaboration mode and its context
//! window. Each goes to Codex with the next turn, the context window with
//! the thread's config.

use serde_json::{Value, json};

use crate::modes::{Choice, Modes, Setting};

pub(super) const MODE: &str = "mode";
pub(super) const MODEL: &str = "model";
pub(super) const EFFORT: &str = "reasoning_effort";
pub(super) const COLLABORATION: &str = "collaboration_mode";
pub(super) const CONTEXT: &str = "context_window";

/// A mode: who reviews what Codex asks to do, and its sandbox.
struct Mode {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    approval: &'static str,
    reviewer: &'static str,
    sandbox: Sandbox,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sandbox {
    ReadOnly,
    Workspace,
    Full,
}

const MODES: [Mode; 4] = [
    Mode {
        id: "read-only",
        name: "Read-only",
        description: "Requires approval to edit files and access the internet.",
        approval: "on-request",
        reviewer: "user",
        sandbox: Sandbox::ReadOnly,
    },
    Mode {
        id: "workspace-write",
        name: "Workspace access",
        description: "Edit workspace files; ask before writing outside the workspace or accessing the network.",
        approval: "on-request",
        reviewer: "user",
        sandbox: Sandbox::Workspace,
    },
    Mode {
        id: "agent",
        name: "Auto review",
        description: "Only ask for actions detected as potentially unsafe",
        approval: "on-request",
        reviewer: "auto_review",
        sandbox: Sandbox::Workspace,
    },
    Mode {
        id: "agent-full-access",
        name: "Full access",
        description: "Unrestricted access to the internet and any file on your computer",
        approval: "never",
        reviewer: "user",
        sandbox: Sandbox::Full,
    },
];

/// The mode a thread starts in, as `codex-acp` starts it.
const DEFAULT_MODE: &str = "agent";

fn mode(id: &str) -> &'static Mode {
    MODES.iter().find(|mode| mode.id == id).unwrap_or(&MODES[2])
}

/// The mode a thread Codex resumed is in, by what it answered: its approval
/// policy, its reviewer and its sandbox's type.
pub(super) fn mode_of(thread: &Value) -> &'static str {
    let sandbox = match thread.pointer("/sandbox/type").and_then(Value::as_str) {
        Some("readOnly") => Sandbox::ReadOnly,
        Some("workspaceWrite") => Sandbox::Workspace,
        Some("dangerFullAccess") => Sandbox::Full,
        _ => return DEFAULT_MODE,
    };
    let reviewer = thread.get("approvalsReviewer").and_then(Value::as_str).unwrap_or("user");
    MODES
        .iter()
        .find(|mode| mode.sandbox == sandbox && (sandbox != Sandbox::Workspace || mode.reviewer == reviewer))
        .map_or(DEFAULT_MODE, |mode| mode.id)
}

/// A model Codex offers, as `model/list` and its models cache say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Model {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) description: Option<String>,
    /// Its reasoning efforts, each with what it says of itself.
    pub(super) efforts: Vec<(String, String)>,
    pub(super) default_effort: Option<String>,
    /// Its context window by default and the most it takes, in tokens.
    pub(super) context: Option<(u64, u64)>,
    /// How much of its context window Codex says it uses, in percent: what
    /// it reports as the window.
    pub(super) usable: Option<u64>,
}

/// The models in a `model/list` answer.
pub(super) fn models_of(listed: &Value) -> Vec<Model> {
    let text = |model: &Value, key: &str| model.get(key).and_then(Value::as_str).map(str::to_owned);
    listed
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|model| model.get("hidden").and_then(Value::as_bool) != Some(true))
        .filter_map(|model| {
            let id = text(model, "id")?;
            Some(Model {
                name: text(model, "displayName").filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone()),
                description: text(model, "description").filter(|text| !text.is_empty()),
                efforts: model
                    .get("supportedReasoningEfforts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| {
                        Some((text(effort, "reasoningEffort")?, text(effort, "description").unwrap_or_default()))
                    })
                    .collect(),
                default_effort: text(model, "defaultReasoningEffort"),
                context: None,
                usable: None,
                id,
            })
        })
        .collect()
}

/// Each model's context window, by default and at most, from the models
/// cache Codex keeps in its home (`models_cache.json`): `model/list`
/// doesn't say them.
pub(super) fn with_contexts(mut models: Vec<Model>, cache: &Value) -> Vec<Model> {
    let cached = cache.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
    for model in &mut models {
        let Some(info) = cached.iter().find(|info| info.get("slug").and_then(Value::as_str) == Some(model.id.as_str())) else {
            continue;
        };
        let window = info.get("context_window").and_then(Value::as_u64).filter(|window| *window > 0);
        let max = info.get("max_context_window").and_then(Value::as_u64);
        model.context = window.map(|window| (window, max.unwrap_or(window).max(window)));
        model.usable = info.get("effective_context_window_percent").and_then(Value::as_u64).filter(|percent| *percent > 0);
    }
    models
}

/// The context windows to offer between a model's default and the most it
/// takes: both, and a round step between when it's far from either.
fn context_choices(default: u64, max: u64) -> Vec<Choice> {
    const STEP: u64 = 500_000;
    let mut windows = vec![default];
    if default + STEP / 5 <= STEP && STEP + STEP / 5 <= max {
        windows.push(STEP);
    }
    if max > default {
        windows.push(max);
    }
    windows
        .into_iter()
        .map(|window| Choice {
            id: window.to_string(),
            name: tokens(window),
            description: if window == default {
                Some("The model's default".to_owned())
            } else if window == max {
                Some("The most the model takes; a fuller context costs more per turn".to_owned())
            } else {
                None
            },
        })
        .collect()
}

/// A count of tokens, short: 272K, 1M, 1.5M.
pub(super) fn tokens(count: u64) -> String {
    if count >= 1_000_000 {
        let tenths = count / 100_000;
        if tenths.is_multiple_of(10) { format!("{}M", tenths / 10) } else { format!("{}.{}M", tenths / 10, tenths % 10) }
    } else {
        format!("{}K", count / 1_000)
    }
}

/// What the person chose for the thread, and what Codex runs it with.
#[derive(Debug, Clone)]
pub(super) struct Choices {
    models: Vec<Model>,
    model: String,
    effort: Option<String>,
    mode: &'static str,
    /// The collaboration mode, where Codex offers `plan` beside `default`.
    collaboration: Option<String>,
    /// The context window chosen, none for the model's default.
    context: Option<u64>,
    /// The context window the thread was started or resumed with.
    applied: Option<u64>,
    /// Codex runs the thread on another window than the one chosen, as
    /// after it compacted: it's applied again before the next turn.
    stale: bool,
    /// The window Codex last said it runs the thread on.
    reported: Option<u64>,
    /// The window Codex said that `stale` was last set for, so a window
    /// that applying doesn't change is applied once, not before every turn.
    acted_on: Option<u64>,
}

impl Choices {
    /// A thread on `model` at `effort`, in `mode`, with `context` as its
    /// context window, none for the model's default.
    pub(super) fn new(
        mut models: Vec<Model>,
        model: &str,
        effort: Option<&str>,
        mode: &str,
        collaborates: bool,
        context: Option<u64>,
    ) -> Self {
        if !model.is_empty() && !models.iter().any(|offered| offered.id == model) {
            models.push(Model {
                id: model.to_owned(),
                name: model.to_owned(),
                description: None,
                efforts: Vec::new(),
                default_effort: None,
                context: None,
                usable: None,
            });
        }
        Self {
            models,
            model: model.to_owned(),
            effort: effort.map(str::to_owned),
            mode: self::mode(mode).id,
            collaboration: collaborates.then(|| "default".to_owned()),
            context,
            applied: context,
            stale: false,
            reported: None,
            acted_on: None,
        }
    }

    fn current_model(&self) -> Option<&Model> {
        self.models.iter().find(|model| model.id == self.model)
    }

    pub(super) fn modes(&self) -> Modes {
        Modes { current: self.mode.to_owned(), available: MODES.iter().map(choice_of).collect() }
    }

    pub(super) fn mode(&self) -> &str {
        self.mode
    }

    pub(super) fn model(&self) -> &str {
        &self.model
    }

    /// The reasoning effort chosen, else the model's default.
    pub(super) fn effort(&self) -> Option<&str> {
        self.effort.as_deref().or_else(|| self.current_model()?.default_effort.as_deref())
    }

    /// The collaboration mode, where Codex offers one.
    pub(super) fn collaboration(&self) -> Option<&str> {
        self.collaboration.as_deref()
    }

    /// The settings as they stand, in `codex-acp`'s ids.
    pub(super) fn settings(&self) -> Vec<Setting> {
        let modes = self.modes();
        let mut settings = vec![Setting {
            id: MODE.to_owned(),
            name: "Mode".to_owned(),
            category: Some("mode".to_owned()),
            current: modes.current,
            choices: modes.available,
        }];
        if !self.models.is_empty() {
            settings.push(Setting {
                id: MODEL.to_owned(),
                name: "Model".to_owned(),
                category: Some("model".to_owned()),
                current: self.model.clone(),
                choices: self
                    .models
                    .iter()
                    .map(|model| Choice {
                        id: model.id.clone(),
                        name: model.name.clone(),
                        description: model.description.clone(),
                    })
                    .collect(),
            });
        }
        if let Some(model) = self.current_model().filter(|model| !model.efforts.is_empty()) {
            settings.push(Setting {
                id: EFFORT.to_owned(),
                name: "Reasoning effort".to_owned(),
                category: Some("thought_level".to_owned()),
                current: self.effort.clone().or_else(|| model.default_effort.clone()).unwrap_or_default(),
                choices: model
                    .efforts
                    .iter()
                    .map(|(effort, description)| Choice {
                        id: effort.clone(),
                        name: capitalized(effort),
                        description: Some(description.clone()).filter(|text| !text.is_empty()),
                    })
                    .collect(),
            });
        }
        if let Some((default, max)) = self.current_model().and_then(|model| model.context) {
            settings.push(Setting {
                id: CONTEXT.to_owned(),
                name: "Context".to_owned(),
                category: None,
                current: self.context.unwrap_or(default).to_string(),
                choices: context_choices(default, max),
            });
        }
        if let Some(collaboration) = &self.collaboration {
            settings.push(Setting {
                id: COLLABORATION.to_owned(),
                name: "Collaboration mode".to_owned(),
                category: Some("collaboration_mode".to_owned()),
                current: collaboration.clone(),
                choices: vec![
                    Choice { id: "default".to_owned(), name: "Default".to_owned(), description: None },
                    Choice {
                        id: "plan".to_owned(),
                        name: "Plan".to_owned(),
                        description: Some("Plan before making changes".to_owned()),
                    },
                ],
            });
        }
        settings
    }

    /// Picks `value` for the setting `id`; why not, when it can't be.
    pub(super) fn set(&mut self, id: &str, value: &str) -> Result<(), String> {
        let offered = self.settings();
        let Some(setting) = offered.iter().find(|setting| setting.id == id) else {
            return Err(format!("Codex has no setting {id}"));
        };
        if !setting.choices.iter().any(|choice| choice.id == value) {
            return Err(format!("Codex doesn't offer {value} for {}", setting.name));
        }
        match id {
            MODE => self.mode = mode(value).id,
            MODEL => {
                value.clone_into(&mut self.model);
                let model = self.current_model().cloned();
                let efforts = model.as_ref().map(|model| model.efforts.as_slice()).unwrap_or_default();
                if self.effort.as_ref().is_some_and(|effort| !efforts.iter().any(|(offered, _)| offered == effort)) {
                    self.effort = model.and_then(|model| model.default_effort);
                }
                // A window chosen stays where the new model takes it; else
                // the thread goes with the new model's default.
                let context = self.current_model().and_then(|model| model.context);
                self.context =
                    self.context.filter(|chosen| context.is_some_and(|(default, max)| *chosen != default && *chosen <= max));
            }
            EFFORT => self.effort = Some(value.to_owned()),
            COLLABORATION => self.collaboration = Some(value.to_owned()),
            CONTEXT => {
                let default = self.current_model().and_then(|model| model.context).map(|(default, _)| default);
                let chosen = value.parse().ok().filter(|chosen| Some(*chosen) != default);
                // The window already chosen, which Codex doesn't run the thread on.
                if chosen == self.context && self.reported.is_some_and(|reported| Some(reported) != self.expected()) {
                    self.stale = true;
                }
                self.context = chosen;
            }
            _ => return Err(format!("Codex has no setting {id}")),
        }
        Ok(())
    }

    /// The context window to start or resume the thread with, none for the
    /// model's default.
    pub(super) fn context(&self) -> Option<u64> {
        self.context
    }

    /// Whether the thread runs on another context window than the one chosen.
    pub(super) fn context_changed(&self) -> bool {
        self.context != self.applied || self.stale
    }

    pub(super) fn context_applied(&mut self) {
        self.applied = self.context;
        self.stale = false;
    }

    /// The window Codex should report for the window chosen: the part of
    /// it the model uses.
    fn expected(&self) -> Option<u64> {
        let model = self.current_model()?;
        let window = self.context.or(model.context.map(|(default, _)| default))?;
        Some(window * model.usable? / 100)
    }

    /// Codex says it runs the thread on a window of `size`. Whether that
    /// isn't the one chosen, and is applied again before the next turn: a
    /// window chosen, once for each window Codex reports instead.
    pub(super) fn reported(&mut self, size: u64) -> bool {
        self.reported = Some(size);
        let Some(expected) = self.expected() else { return false };
        if size == expected {
            self.acted_on = None;
            return false;
        }
        if self.context.is_none() || self.context_changed() || self.acted_on == Some(size) {
            return false;
        }
        self.acted_on = Some(size);
        self.stale = true;
        true
    }

    /// What a turn starts with, beside its input: the model, effort, mode
    /// and collaboration mode chosen.
    pub(super) fn turn(&self) -> serde_json::Map<String, Value> {
        let mode = mode(self.mode);
        let mut turn = serde_json::Map::new();
        turn.insert("approvalPolicy".to_owned(), json!(mode.approval));
        turn.insert("approvalsReviewer".to_owned(), json!(mode.reviewer));
        turn.insert("sandboxPolicy".to_owned(), sandbox_policy(mode.sandbox));
        if !self.model.is_empty() {
            turn.insert("model".to_owned(), json!(self.model));
        }
        if let Some(effort) = &self.effort {
            turn.insert("effort".to_owned(), json!(effort));
        }
        if let Some(collaboration) = &self.collaboration {
            turn.insert(
                "collaborationMode".to_owned(),
                json!({"mode": collaboration, "settings": {
                    "model": self.model,
                    "reasoning_effort": self.effort,
                    "developer_instructions": null,
                }}),
            );
        }
        turn
    }
}

/// What `thread/start` takes of a mode: its approval policy, reviewer and
/// sandbox.
pub(super) fn thread_mode(id: &str) -> serde_json::Map<String, Value> {
    let mode = mode(id);
    let sandbox = match mode.sandbox {
        Sandbox::ReadOnly => "read-only",
        Sandbox::Workspace => "workspace-write",
        Sandbox::Full => "danger-full-access",
    };
    let mut thread = serde_json::Map::new();
    thread.insert("approvalPolicy".to_owned(), json!(mode.approval));
    thread.insert("approvalsReviewer".to_owned(), json!(mode.reviewer));
    thread.insert("sandbox".to_owned(), json!(sandbox));
    thread
}

pub(super) const START_MODE: &str = DEFAULT_MODE;

fn sandbox_policy(sandbox: Sandbox) -> Value {
    match sandbox {
        Sandbox::ReadOnly => json!({"type": "readOnly", "networkAccess": false}),
        Sandbox::Workspace => json!({
            "type": "workspaceWrite",
            "writableRoots": [],
            "networkAccess": false,
            "excludeTmpdirEnvVar": false,
            "excludeSlashTmp": false,
        }),
        Sandbox::Full => json!({"type": "dangerFullAccess"}),
    }
}

fn choice_of(mode: &Mode) -> Choice {
    Choice { id: mode.id.to_owned(), name: mode.name.to_owned(), description: Some(mode.description.to_owned()) }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed() -> Vec<Model> {
        let listed: Value = serde_json::from_str(include_str!("../../tests/codex-app/model-list.json")).expect("json");
        let cache: Value = serde_json::from_str(include_str!("../../tests/codex-app/models-cache.json")).expect("json");
        with_contexts(models_of(&listed), &cache)
    }

    fn ids(setting: &Setting) -> Vec<&str> {
        setting.choices.iter().map(|choice| choice.id.as_str()).collect()
    }

    #[test]
    fn settings_and_modes_keep_codex_acps_ids() {
        let choices = Choices::new(listed(), "gpt-6.3-astra", Some("low"), START_MODE, true, None);
        let settings = choices.settings();
        let by_id: Vec<(&str, Option<&str>)> =
            settings.iter().map(|setting| (setting.id.as_str(), setting.category.as_deref())).collect();
        assert_eq!(
            by_id,
            [
                ("mode", Some("mode")),
                ("model", Some("model")),
                ("reasoning_effort", Some("thought_level")),
                ("context_window", None),
                ("collaboration_mode", Some("collaboration_mode")),
            ]
        );
        assert_eq!(ids(&settings[0]), ["read-only", "workspace-write", "agent", "agent-full-access"]);
        assert_eq!(settings[0].current, "agent");
        assert_eq!(settings[2].current, "low");
        assert!(ids(&settings[2]).contains(&"xhigh"));
    }

    #[test]
    fn the_context_window_runs_from_the_models_default_to_its_most() {
        let mut choices = Choices::new(listed(), "gpt-6.3-astra", None, START_MODE, false, None);
        let context = choices.settings().into_iter().find(|setting| setting.id == CONTEXT).expect("offered");
        assert_eq!((context.name.as_str(), context.current.as_str()), ("Context", "272000"));
        assert_eq!(ids(&context), ["272000", "500000", "872000"]);
        let names: Vec<&str> = context.choices.iter().map(|choice| choice.name.as_str()).collect();
        assert_eq!(names, ["272K", "500K", "872K"]);
        assert_eq!(context.choices[0].description.as_deref(), Some("The model's default"));

        choices.set(CONTEXT, "872000").expect("offered");
        assert_eq!((choices.context(), choices.context_changed()), (Some(872_000), true));
        choices.context_applied();
        assert!(!choices.context_changed());
        assert_eq!(choices.set(CONTEXT, "999000"), Err("Codex doesn't offer 999000 for Context".to_owned()));

        // A model whose default is 500K starts its choices there, and keeps the most chosen.
        choices.set(MODEL, "gpt-6.2-sol").expect("offered");
        let context = choices.settings().into_iter().find(|setting| setting.id == CONTEXT).expect("offered");
        assert_eq!(ids(&context), ["500000", "872000"]);
        assert_eq!(context.current, "872000");
        // Choosing the default is choosing none.
        choices.set(CONTEXT, "500000").expect("offered");
        assert_eq!(choices.context(), None);
    }

    #[test]
    fn a_window_codex_drops_is_applied_again_once() {
        let mut choices = Choices::new(listed(), "gpt-6.3-astra", None, START_MODE, false, None);
        choices.set(CONTEXT, "872000").expect("offered");
        choices.context_applied();
        assert!(!choices.reported(828_400), "95% of 872K, as chosen");
        // Codex compacted, and went back to the model's default.
        assert!(choices.reported(258_400));
        assert!(choices.context_changed());
        assert_eq!(choices.context(), Some(872_000));
        choices.context_applied();
        assert!(!choices.reported(258_400), "applied once for that window, not before every turn");
        assert!(!choices.context_changed());
        // Choosing it again applies it again.
        choices.set(CONTEXT, "872000").expect("offered");
        assert!(choices.context_changed());
        choices.context_applied();
        assert!(!choices.reported(828_400));
        choices.set(CONTEXT, "872000").expect("offered");
        assert!(!choices.context_changed(), "nothing to apply where Codex runs it");
        // The model's default, chosen, isn't kept up by itself.
        choices.set(CONTEXT, "272000").expect("offered");
        choices.context_applied();
        assert!(!choices.reported(475_000));
    }

    #[test]
    fn a_mode_goes_with_the_next_turn() {
        let mut choices = Choices::new(listed(), "gpt-6.3-astra", None, START_MODE, false, None);
        choices.set(MODE, "agent-full-access").expect("offered");
        let turn = choices.turn();
        assert_eq!(turn["approvalPolicy"], "never");
        assert_eq!(turn["sandboxPolicy"], json!({"type": "dangerFullAccess"}));
        assert_eq!(turn["model"], "gpt-6.3-astra");
        assert_eq!(mode_of(&json!({"sandbox": {"type": "workspaceWrite"}, "approvalsReviewer": "user"})), "workspace-write");
        assert_eq!(mode_of(&json!({"sandbox": {"type": "workspaceWrite"}, "approvalsReviewer": "auto_review"})), "agent");
        assert_eq!(mode_of(&json!({"sandbox": {"type": "readOnly"}})), "read-only");
    }
}
