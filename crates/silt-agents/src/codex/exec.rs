//! The lines of a Codex Cloud thread's transcript (ADR 0218): the
//! `ThreadEvent`s `codex exec --json` prints, and the two Silt adds. Their
//! `type`s, dotted or `error`, never name a rollout record.

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::codex_cloud::{EXITED, USER_MESSAGE, stopped_notice};
use crate::{Entry, Mark, Read};

/// What one line says, or none when it isn't one of these.
pub(super) fn read(value: &Value, started: &mut HashSet<String>) -> Option<Read> {
    let kind = value.get("type")?.as_str()?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut read = Read::default();
    match kind {
        "thread.started" => read.entries.push(Entry::Other { kind: "thread.started".into() }),
        USER_MESSAGE => read.entries.push(Entry::User { text: text("text") }),
        "turn.started" => read.marks.push(Mark::PromptSubmitted),
        "turn.completed" => {
            if let Some(usage) = value.get("usage") {
                let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or_default();
                let (cached, reasoning) = (count("cached_input_tokens"), count("reasoning_output_tokens"));
                read.entries.push(Entry::Usage {
                    // Unnamed, each turn is told apart by where its line is.
                    message: String::new(),
                    // As in a rollout, `input_tokens` includes the cached ones.
                    input: count("input_tokens").saturating_sub(cached),
                    output: count("output_tokens").max(reasoning),
                    cache_read: cached,
                    cache_write: 0,
                    cache_write_1h: 0,
                    reasoning,
                    model: None,
                    cost_micros: None,
                    local: false,
                });
            }
            read.marks.push(Mark::Stopped);
        }
        "turn.failed" => {
            let error = value.pointer("/error/message").and_then(Value::as_str).unwrap_or("the turn failed");
            read.entries.push(Entry::Assistant { text: stopped_notice(error, None) });
            read.marks.push(Mark::Stopped);
        }
        "error" => read.entries.push(Entry::Assistant { text: stopped_notice(&text("message"), None) }),
        EXITED => {
            let thread = text("thread");
            read.entries.push(Entry::Assistant {
                text: stopped_notice(&text("error"), Some(thread.as_str()).filter(|thread| !thread.is_empty())),
            });
            read.marks.push(Mark::Stopped);
        }
        "item.started" | "item.updated" | "item.completed" => {
            let item = value.get("item")?;
            item_read(kind, item, started, &mut read);
        }
        _ if kind.contains('.') => read.entries.push(Entry::Other { kind: kind.to_owned() }),
        _ => return None,
    }
    Some(read)
}

fn item_read(event: &str, item: &Value, started: &mut HashSet<String>, read: &mut Read) {
    let field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let id = field("id");
    let kind = field("type");
    let completed = event == "item.completed";
    match kind.as_str() {
        "agent_message" if completed => read.entries.push(Entry::Assistant { text: field("text") }),
        "reasoning" if completed && !field("text").is_empty() => read.entries.push(Entry::Thinking { text: field("text") }),
        "todo_list" => {
            let steps = item
                .get("items")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|step| {
                            let done = step.get("completed").and_then(Value::as_bool).unwrap_or_default();
                            let text = step.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
                            (text, if done { "completed" } else { "pending" }.to_owned())
                        })
                        .collect()
                })
                .unwrap_or_default();
            read.entries.push(Entry::Plan { steps });
        }
        "error" if completed => read.entries.push(Entry::Assistant { text: stopped_notice(&field("message"), None) }),
        "command_execution" | "file_change" | "mcp_tool_call" | "web_search" | "collab_tool_call" => {
            let call = event != "item.updated" && started.insert(id.clone());
            if call {
                let (name, input, paths) = tool_call(&kind, item);
                read.marks.push(Mark::ToolStarted { tool_use_id: id.clone(), tool: name.clone() });
                read.entries.push(Entry::ToolCall { id: id.clone(), name, input, kind: None, paths });
            }
            if completed {
                started.remove(&id);
                let (text, is_error) = tool_result(&kind, item);
                read.marks.push(Mark::ToolFinished { tool_use_id: id.clone() });
                read.entries.push(Entry::ToolResult { tool_use_id: id, text, is_error });
            }
        }
        _ => read.entries.push(Entry::Other { kind: format!("{event}:{kind}") }),
    }
}

/// The call an item makes, named as a local Codex names its own tools so
/// the history shows it the same way.
fn tool_call(kind: &str, item: &Value) -> (String, Value, Vec<String>) {
    let field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    match kind {
        "command_execution" => ("exec_command".into(), json!({ "cmd": field("command") }), Vec::new()),
        "file_change" => {
            let paths: Vec<String> = item
                .get("changes")
                .and_then(Value::as_array)
                .map(|changes| changes.iter().filter_map(|change| change.get("path")?.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            ("apply_patch".into(), json!({ "changes": item.get("changes").cloned().unwrap_or(Value::Null) }), paths)
        }
        "mcp_tool_call" => (
            format!("mcp__{}__{}", field("server"), field("tool")),
            item.get("arguments").cloned().unwrap_or(Value::Null),
            Vec::new(),
        ),
        "web_search" => ("web_search".into(), json!({ "query": field("query") }), Vec::new()),
        _ => (field("tool"), json!({ "prompt": item.get("prompt").cloned().unwrap_or(Value::Null) }), Vec::new()),
    }
}

fn tool_result(kind: &str, item: &Value) -> (String, bool) {
    let status = item.get("status").and_then(Value::as_str).unwrap_or("completed");
    let failed = matches!(status, "failed" | "declined");
    let text = match kind {
        "command_execution" => {
            let output = item.get("aggregated_output").and_then(Value::as_str).unwrap_or_default();
            match item.get("exit_code").and_then(Value::as_i64) {
                Some(code) if code != 0 => format!("Exit code {code}\n{output}"),
                _ => output.to_owned(),
            }
        }
        "file_change" => item
            .get("changes")
            .and_then(Value::as_array)
            .map(|changes| {
                changes
                    .iter()
                    .filter_map(|change| Some(format!("{} {}", change.get("kind")?.as_str()?, change.get("path")?.as_str()?)))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        "mcp_tool_call" => match item.pointer("/error/message").and_then(Value::as_str) {
            Some(error) => error.to_owned(),
            None => item
                .pointer("/result/content")
                .and_then(Value::as_array)
                .map(|parts| parts.iter().filter_map(|part| part.get("text")?.as_str()).collect::<Vec<_>>().join("\n"))
                .unwrap_or_default(),
        },
        _ => status.to_owned(),
    };
    (text, failed || item.pointer("/error/message").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Reader as _;

    const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

    fn entries(lines: &[String]) -> (Vec<Entry>, Vec<Mark>) {
        let mut reader = super::super::CodexReader::default();
        let mut all = (Vec::new(), Vec::new());
        for line in lines {
            let read = reader.push(line);
            all.0.extend(read.entries);
            all.1.extend(read.marks);
        }
        all
    }

    #[test]
    fn reads_a_cloud_turn_as_codex_prints_it() {
        let lines = [
            format!(r#"{{"type":"thread.started","thread_id":"{THREAD}"}}"#),
            crate::codex_cloud::user_message("Fix the flaky test"),
            r#"{"type":"turn.started"}"#.to_owned(),
            r#"{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"Looking at the test"}}"#.to_owned(),
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"bash -lc 'cargo test'","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#.to_owned(),
            r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"bash -lc 'cargo test'","aggregated_output":"1 failed","exit_code":101,"status":"failed"}}"#.to_owned(),
            r#"{"type":"item.completed","item":{"id":"item_2","type":"file_change","changes":[{"path":"src/lib.rs","kind":"update"}],"status":"completed"}}"#.to_owned(),
            r#"{"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"Fixed it and pushed codex/fix-flaky."}}"#.to_owned(),
            r#"{"type":"turn.completed","usage":{"input_tokens":1200,"cached_input_tokens":200,"output_tokens":300,"reasoning_output_tokens":0}}"#.to_owned(),
        ];
        let (entries, marks) = entries(&lines);
        assert!(matches!(&entries[1], Entry::User { text } if text == "Fix the flaky test"));
        assert!(matches!(&entries[2], Entry::Thinking { text } if text == "Looking at the test"));
        assert!(matches!(&entries[3], Entry::ToolCall { id, name, .. } if id == "item_1" && name == "exec_command"));
        assert!(matches!(&entries[4], Entry::ToolResult { text, is_error: true, .. } if text.starts_with("Exit code 101")));
        assert!(matches!(&entries[5], Entry::ToolCall { name, paths, .. } if name == "apply_patch" && paths == &["src/lib.rs"]));
        assert!(matches!(&entries[6], Entry::ToolResult { text, .. } if text == "update src/lib.rs"));
        assert!(matches!(&entries[7], Entry::Assistant { text } if text.starts_with("Fixed it")));
        assert!(matches!(&entries[8], Entry::Usage { input: 1000, cache_read: 200, output: 300, .. }));
        assert_eq!(marks.first(), Some(&Mark::PromptSubmitted));
        assert_eq!(marks.last(), Some(&Mark::Stopped));
        assert_eq!(marks.iter().filter(|mark| matches!(mark, Mark::ToolStarted { .. })).count(), 2, "one call per item");
    }

    #[test]
    fn a_failed_or_waiting_turn_ends_with_its_reason() {
        let waiting = crate::codex_cloud::exited(
            &format!(
                "Cloud thread {THREAD} is waiting for approval or user input. Open it in an interactive client to continue."
            ),
            &THREAD.parse().expect("a thread"),
        );
        let (entries, marks) = super::super::read_line(&waiting).into_parts();
        assert!(matches!(&entries[0], Entry::Assistant { text } if text.ends_with(&format!("codex resume --cloud {THREAD}"))));
        assert_eq!(marks, vec![Mark::Stopped]);
        let failed = super::super::read_line(r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit."}}"#);
        assert!(
            matches!(&failed.entries[0], Entry::Assistant { text } if text == "Codex Cloud stopped: You've hit your usage limit.")
        );
    }

    #[test]
    fn rollout_lines_are_not_theirs() {
        for line in
            [json!({"timestamp": "t", "type": "event_msg", "payload": {"type": "task_started"}}), json!({"type": "session_meta"})]
        {
            assert!(read(&line, &mut HashSet::new()).is_none(), "{line}");
        }
    }

    impl Read {
        fn into_parts(self) -> (Vec<Entry>, Vec<Mark>) {
            (self.entries, self.marks)
        }
    }
}
