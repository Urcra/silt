//! What Claude Code's tools are, as Silt shows them: a title, the kind ACP
//! names (which presets decide by), and the files a call is about. The
//! titles follow those Claude's ACP adapter gives.

use std::path::Path;

use serde_json::Value;

/// How a call of `name` with `input` is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Facts {
    pub(super) title: String,
    pub(super) kind: &'static str,
    pub(super) paths: Vec<String>,
}

pub(super) fn facts(name: &str, input: &Value, cwd: &Path) -> Facts {
    let text = |key: &str| input.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
    let shown = |path: &str| display(path, cwd);
    let path = text("file_path").or_else(|| text("notebook_path"));
    let paths = path.or_else(|| text("path")).map(|path| vec![path.to_owned()]).unwrap_or_default();
    let (title, kind) = match name {
        "Bash" | "PowerShell" => (text("command").unwrap_or("Terminal").to_owned(), "execute"),
        "BashOutput" | "TaskOutput" => ("Read output".to_owned(), "execute"),
        "KillShell" | "KillBash" | "TaskStop" => ("Stop".to_owned(), "execute"),
        "Read" => (path.map_or_else(|| "Read File".to_owned(), |path| format!("Read {}", shown(path))), "read"),
        "Write" => (path.map_or_else(|| "Write".to_owned(), |path| format!("Write {}", shown(path))), "edit"),
        "Edit" | "MultiEdit" => (path.map_or_else(|| "Edit".to_owned(), |path| format!("Edit {}", shown(path))), "edit"),
        "NotebookEdit" => (path.map_or_else(|| "Edit notebook".to_owned(), |path| format!("Edit {}", shown(path))), "edit"),
        "Glob" => {
            let mut title = "Find".to_owned();
            for part in [text("path"), text("pattern")].into_iter().flatten() {
                title.push_str(&format!(" `{part}`"));
            }
            (title, "search")
        }
        "Grep" => {
            let mut title = "grep".to_owned();
            for flag in ["-i", "-n"] {
                if input.get(flag).and_then(Value::as_bool) == Some(true) {
                    title.push_str(&format!(" {flag}"));
                }
            }
            if let Some(pattern) = text("pattern") {
                title.push_str(&format!(" \"{pattern}\""));
            }
            if let Some(path) = text("path") {
                title.push_str(&format!(" {path}"));
            }
            (title, "search")
        }
        "WebFetch" => (text("url").map_or_else(|| "Fetch".to_owned(), |url| format!("Fetch {url}")), "fetch"),
        "WebSearch" => (text("query").map_or_else(|| "Web search".to_owned(), |query| format!("Search \"{query}\"")), "fetch"),
        "Agent" | "Task" => (text("description").unwrap_or("Task").to_owned(), "think"),
        "TodoWrite" => ("Update TODOs".to_owned(), "think"),
        "ExitPlanMode" => ("Ready to code?".to_owned(), "switch_mode"),
        "EnterPlanMode" => ("EnterPlanMode".to_owned(), "switch_mode"),
        "Skill" => (text("skill").map_or_else(|| "Load skill".to_owned(), |skill| format!("Load skill: {skill}")), "other"),
        // An MCP tool's own name, `mcp__<server>__<tool>`, which the daemon reads Silt's and the computer's from.
        other => (other.to_owned(), "other"),
    };
    Facts { title, kind, paths }
}

/// The tools that keep the agent's task list, shown as its plan rather than
/// as calls: TodoWrite, and the Task* tools a headless session uses instead.
pub(super) fn plans(name: &str) -> bool {
    matches!(name, "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet")
}

/// A path as the person reads it: relative to the checkout where it's in it.
fn display(path: &str, cwd: &Path) -> String {
    Path::new(path)
        .strip_prefix(cwd)
        .ok()
        .map(|inside| inside.to_string_lossy().replace('\\', "/"))
        .filter(|inside| !inside.is_empty())
        .unwrap_or_else(|| path.to_owned())
}

/// The agent's task list, from its TodoWrite or Task* calls, as the steps
/// and statuses of [`crate::Update::Plan`].
#[derive(Debug, Default)]
pub(super) struct Plan {
    /// The Task* tools' tasks, by their ids, in the order made.
    tasks: Vec<(String, Task)>,
}

#[derive(Debug, Clone)]
struct Task {
    subject: String,
    status: String,
    active: Option<String>,
}

impl Plan {
    /// The plan after a call of `name` with `input` answered with `result`
    /// (the call's structured result, else its text), if it changed it.
    pub(super) fn after(&mut self, name: &str, input: &Value, result: &Value) -> Option<Vec<(String, String)>> {
        let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        match name {
            "TodoWrite" => {
                let todos = input.get("todos")?.as_array()?;
                let steps = todos
                    .iter()
                    .filter_map(|todo| {
                        let status = text(todo, "status").unwrap_or_else(|| "pending".to_owned());
                        let content = text(todo, "content")?;
                        let active = text(todo, "activeForm").filter(|_| status == "in_progress");
                        Some((active.unwrap_or(content), status))
                    })
                    .collect();
                return Some(steps);
            }
            "TaskCreate" => {
                let id = result.get("task").and_then(|task| text(task, "id")).or_else(|| created_id(&result_text(result)))?;
                let task = Task {
                    subject: text(input, "subject").unwrap_or_default(),
                    status: "pending".to_owned(),
                    active: text(input, "activeForm"),
                };
                self.tasks.push((id, task));
            }
            "TaskUpdate" => {
                let id = text(input, "taskId")?;
                let at = self.tasks.iter().position(|(known, _)| *known == id)?;
                if text(input, "status").as_deref() == Some("deleted") {
                    self.tasks.remove(at);
                } else {
                    let task = &mut self.tasks[at].1;
                    if let Some(status) = text(input, "status") {
                        task.status = status;
                    }
                    if let Some(subject) = text(input, "subject") {
                        task.subject = subject;
                    }
                    if let Some(active) = text(input, "activeForm") {
                        task.active = Some(active);
                    }
                }
            }
            "TaskList" => {
                let listed = result.get("tasks")?.as_array()?;
                self.tasks = listed
                    .iter()
                    .filter_map(|task| {
                        let id = text(task, "id")?;
                        let known = self.tasks.iter().find(|(known, _)| *known == id).map(|(_, task)| task.active.clone());
                        Some((
                            id,
                            Task {
                                subject: text(task, "subject").unwrap_or_default(),
                                status: text(task, "status").unwrap_or_else(|| "pending".to_owned()),
                                active: known.flatten(),
                            },
                        ))
                    })
                    .collect();
            }
            _ => return None,
        }
        Some(
            self.tasks
                .iter()
                .map(|(_, task)| {
                    let active = task.active.clone().filter(|_| task.status == "in_progress");
                    (active.unwrap_or_else(|| task.subject.clone()), task.status.clone())
                })
                .collect(),
        )
    }
}

/// A tool result's text, given as a string or as text blocks.
pub(super) fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The id in TaskCreate's answer: "Task #3 created successfully: …".
fn created_id(text: &str) -> Option<String> {
    let rest = text.trim().strip_prefix("Task #")?;
    let (id, _) = rest.split_once(' ')?;
    (!id.is_empty()).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_call_is_titled_by_what_it_does_and_kinded_for_the_presets() {
        let cwd = Path::new("/work");
        let shown = |name: &str, input: Value| {
            let facts = facts(name, &input, cwd);
            (facts.title, facts.kind, facts.paths)
        };
        assert_eq!(shown("Bash", json!({"command": "cat a.txt"})), ("cat a.txt".into(), "execute", vec![]));
        assert_eq!(
            shown("Write", json!({"file_path": "/work/src/b.txt", "content": "x"})),
            ("Write src/b.txt".into(), "edit", vec!["/work/src/b.txt".into()])
        );
        assert_eq!(shown("Read", json!({"file_path": "/etc/hosts"})).0, "Read /etc/hosts");
        assert_eq!(shown("Agent", json!({"description": "List directory files"})).1, "think");
        assert_eq!(shown("mcp__silt__silt_ask", json!({})).0, "mcp__silt__silt_ask", "the daemon reads Silt's tools by name");
    }

    #[test]
    fn task_tools_keep_a_plan() {
        let mut plan = Plan::default();
        let made = plan.after(
            "TaskCreate",
            &json!({"subject": "Write tests", "activeForm": "Writing tests"}),
            &json!("Task #1 created successfully: Write tests"),
        );
        assert_eq!(made, Some(vec![("Write tests".into(), "pending".into())]));
        let going = plan.after("TaskUpdate", &json!({"taskId": "1", "status": "in_progress"}), &json!({"success": true}));
        assert_eq!(going, Some(vec![("Writing tests".into(), "in_progress".into())]));
        let todos = plan.after(
            "TodoWrite",
            &json!({"todos": [{"content": "A", "status": "completed", "activeForm": "Doing A"}]}),
            &Value::Null,
        );
        assert_eq!(todos, Some(vec![("A".into(), "completed".into())]));
    }
}
