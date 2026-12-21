use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::Entry;

const TOOL_TEXT_LIMIT: usize = 2000;
/// Longest a message of the person's is kept in a primer's list of them.
const REQUEST_LIMIT: usize = 4000;
/// What stands for the person's first message when the conversation starts
/// with the agent's.
const CONTINUED: &str = "(This conversation was continued from another agent.)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// A conversation as alternating plain-text messages, for writing it in
/// another agent's format. Tool calls and results become text, since the
/// other agent has different tools, and thinking is dropped because it is
/// signed for the account that produced it. A call an ACP agent announced
/// and then said more of is one call, as it was last said.
pub fn translated_text(entries: &[Entry]) -> Vec<(Role, String)> {
    let calls = last_said(entries);
    let mut said: HashSet<&str> = HashSet::new();
    let mut messages: Vec<(Role, String)> = Vec::new();
    let mut push = |role: Role, text: String| {
        if text.trim().is_empty() {
            return;
        }
        match messages.last_mut() {
            Some((last, existing)) if *last == role => {
                existing.push_str("\n\n");
                existing.push_str(&text);
            }
            _ => messages.push((role, text)),
        }
    };
    for entry in entries {
        match entry {
            Entry::User { text } => push(Role::User, text.clone()),
            Entry::Assistant { text } => push(Role::Assistant, text.clone()),
            Entry::ToolCall { id, name, input, .. } => {
                if !id.is_empty() && !said.insert(id.as_str()) {
                    continue;
                }
                let (name, input) = calls.get(id.as_str()).copied().unwrap_or((name, input));
                push(Role::Assistant, format!("[Called tool {name}: {}]", clip(&input.to_string())))
            }
            Entry::ToolResult { text, is_error, .. } => {
                let label = if *is_error { "Tool error" } else { "Tool result" };
                push(Role::Assistant, format!("[{label}: {}]", clip(text)));
            }
            Entry::Plan { steps } => {
                let steps: Vec<String> = steps.iter().map(|(step, status)| format!("- [{status}] {step}")).collect();
                push(Role::Assistant, format!("[Plan:\n{}]", steps.join("\n")));
            }
            Entry::Artifact(artifact) if artifact.inline => {
                push(Role::Assistant, format!("[Showed the person an image: {}]", artifact.title));
            }
            Entry::Artifact(artifact) => push(
                Role::Assistant,
                format!(
                    "[Gave the person artifact \"{}\" ({}, id {}, version {})]",
                    artifact.title, artifact.kind, artifact.id, artifact.version
                ),
            ),
            Entry::Auto(auto) if auto.verdict == "refuse" => {
                push(Role::Assistant, format!("[Silt's Auto check refused that call: {}]", auto.reason));
            }
            Entry::Compaction { summary: Some(summary) } => {
                push(Role::User, format!("Summary of the earlier conversation:\n{summary}"));
            }
            Entry::Thinking { .. }
            | Entry::Woke { .. }
            | Entry::Notice { .. }
            | Entry::Image { .. }
            | Entry::Usage { .. }
            | Entry::Compaction { summary: None }
            | Entry::Task(_)
            | Entry::Auto(_)
            | Entry::Other { .. } => {}
        }
    }
    if messages.first().is_some_and(|(role, _)| *role == Role::Assistant) {
        messages.insert(0, (Role::User, CONTINUED.to_owned()));
    }
    messages
}

/// Each call's name and input as its agent last said them: ACP agents
/// announce a call with a placeholder such as "Terminal" and update it,
/// sometimes without its input again.
fn last_said(entries: &[Entry]) -> HashMap<&str, (&String, &Value)> {
    let mut calls: HashMap<&str, (&String, &Value)> = HashMap::new();
    for entry in entries {
        if let Entry::ToolCall { id, name, input, .. } = entry
            && !id.is_empty()
        {
            let call = calls.entry(id.as_str()).or_insert((name, input));
            if !name.is_empty() {
                call.0 = name;
            }
            if !input.is_null() {
                call.1 = input;
            }
        }
    }
    calls
}

fn clip(text: &str) -> String {
    if text.chars().count() <= TOOL_TEXT_LIMIT {
        return text.to_owned();
    }
    let kept: String = text.chars().take(TOOL_TEXT_LIMIT).collect();
    format!("{kept}… (cut; the full text is in Silt's history)")
}

/// The first prompt of a new session that continues a conversation recorded
/// with another agent: as much of the end of it as fits in `budget`
/// characters, and where to read the rest. When the end is all that fits,
/// the person's earlier messages come first, in up to a quarter of the
/// budget, so the agent knows what it was asked without reading the whole
/// history. The CLI passes the prompt as a command-line argument, which
/// can't be longer than the system allows, so even the last message is cut
/// to the budget.
pub fn render_transcript(entries: &[Entry], thread: &str, from_agent: &str, budget: usize) -> String {
    let messages = translated_text(entries);
    let (mut kept, cut) = {
        let (kept, _, cut) = tail(&messages, budget);
        (kept, cut)
    };
    let mut asked = Asked::default();
    if cut {
        let (_, from, _) = tail(&messages, budget - budget / 4);
        let earlier = requests(&messages, from, budget / 4);
        if !earlier.blocks.is_empty() {
            // What the list leaves of its quarter goes to the end again.
            let (shorter, from, _) = tail(&messages, budget - earlier.used);
            kept = shorter;
            asked = requests(&messages, from, earlier.used);
        }
    }
    let mut prompt = format!(
        "You are continuing a conversation that was recorded with {from_agent} in Silt thread {thread}. \
         The code in this directory is where that conversation left it."
    );
    if !asked.blocks.is_empty() {
        prompt.push_str(
            " Below are the person's earlier messages and the end of the conversation. Read more of it with the \
             silt_history_read and silt_history_search tools only when you need something these don't say.",
        );
    } else if cut {
        prompt.push_str(
            " Only the end of the conversation is below. Read more of it with the silt_history_read and \
             silt_history_search tools when you need something it doesn't say.",
        );
    } else {
        prompt.push_str(" The silt_history_read and silt_history_search tools can read it again later.");
    }
    prompt
        .push_str(" Read what's below, then reply briefly that you are ready to continue and wait for the next instruction.\n\n");
    if !asked.blocks.is_empty() {
        prompt.push_str("# The person's earlier messages\n\n");
        if asked.left_out {
            prompt.push_str("(Older ones are left out.)\n\n");
        }
        prompt.push_str(&asked.blocks.join("\n"));
        prompt.push('\n');
    }
    prompt.push_str("# Conversation so far\n\n");
    prompt.push_str(&kept.join("\n"));
    prompt
}

fn speaker(role: Role) -> &'static str {
    match role {
        Role::User => "User",
        Role::Assistant => "Assistant",
    }
}

/// The end of `messages` that fits in `budget` characters, as blocks; the
/// first message it holds; and whether any is left out. The last message
/// is cut to fit when it alone doesn't.
fn tail(messages: &[(Role, String)], budget: usize) -> (Vec<String>, usize, bool) {
    let mut kept = Vec::new();
    let mut used = 0;
    let mut first = messages.len();
    let mut cut = false;
    for (at, (role, text)) in messages.iter().enumerate().rev() {
        let block = format!("## {}\n\n{}\n", speaker(*role), text.trim());
        let length = block.chars().count();
        if used + length > budget {
            if kept.is_empty() {
                kept.push(end_of(speaker(*role), text.trim(), budget));
                first = at;
            }
            cut = true;
            break;
        }
        used += length;
        kept.push(block);
        first = at;
    }
    kept.reverse();
    (kept, first, cut)
}

/// The person's messages before `messages[first]`, as blocks.
#[derive(Default)]
struct Asked {
    blocks: Vec<String>,
    /// The characters the blocks take.
    used: usize,
    /// Older ones didn't fit.
    left_out: bool,
}

/// The person's latest messages before `messages[first]` that fit in
/// `budget` characters, each cut to [`REQUEST_LIMIT`], oldest first.
fn requests(messages: &[(Role, String)], first: usize, budget: usize) -> Asked {
    let mut asked = Asked::default();
    for (role, text) in messages[..first].iter().rev() {
        if *role != Role::User || text == CONTINUED {
            continue;
        }
        let text = text.trim();
        let text = match text.char_indices().nth(REQUEST_LIMIT) {
            Some((end, _)) => format!("{}… (cut; the full text is in Silt's history)", &text[..end]),
            None => text.to_owned(),
        };
        let block = format!("## User\n\n{text}\n");
        let length = block.chars().count();
        if asked.used + length > budget {
            asked.left_out = true;
            break;
        }
        asked.used += length;
        asked.blocks.push(block);
    }
    asked.blocks.reverse();
    asked
}

/// A message block holding about the last `budget` characters of `text`.
fn end_of(speaker: &str, text: &str, budget: usize) -> String {
    const MARK: &str = "(The start of this message is cut.) …";
    let room = budget.saturating_sub(speaker.len() + MARK.len() + 6);
    let skip = text.chars().count().saturating_sub(room);
    let end: String = text.chars().skip(skip).collect();
    format!("## {speaker}\n\n{MARK}{end}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conversation() -> Vec<Entry> {
        vec![
            Entry::Thinking { text: "secret".into() },
            Entry::Assistant { text: "Hello".into() },
            Entry::User { text: "Fix the lexer".into() },
            Entry::Assistant { text: "Looking.".into() },
            Entry::ToolCall {
                id: "t1".into(),
                name: "Read".into(),
                input: json!({"file_path": "lexer.rs"}),
                kind: None,
                paths: Vec::new(),
            },
            Entry::ToolResult { tool_use_id: "t1".into(), text: "fn lex() {}".into(), is_error: false },
            Entry::Other { kind: "hook".into() },
            Entry::User { text: "Thanks".into() },
        ]
    }

    #[test]
    fn translation_alternates_plain_messages() {
        let messages = translated_text(&conversation());
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[0].0, Role::User);
        assert_eq!(messages[1], (Role::Assistant, "Hello".into()));
        assert_eq!(
            messages[3],
            (
                Role::Assistant,
                "Looking.\n\n[Called tool Read: {\"file_path\":\"lexer.rs\"}]\n\n[Tool result: fn lex() {}]".into()
            )
        );
        assert!(!messages.iter().any(|(_, text)| text.contains("secret")));
    }

    #[test]
    fn rendering_keeps_the_end_within_the_budget() {
        let full = render_transcript(&conversation(), "abc", "Claude Code", 10_000);
        assert!(full.contains("## User\n\nFix the lexer") && full.contains("thread abc"));
        assert!(!full.contains("Only the end"));
        let short = render_transcript(&conversation(), "abc", "Claude Code", 20);
        assert!(short.contains("Only the end") && short.contains("## User\n\nThanks") && !short.contains("Fix the lexer"));
    }

    #[test]
    fn a_call_announced_and_then_said_more_of_is_one_call() {
        let call =
            |name: &str, input| Entry::ToolCall { id: "c1".into(), name: name.into(), input, kind: None, paths: Vec::new() };
        let entries = vec![
            Entry::User { text: "List files".into() },
            call("Terminal", json!({})),
            call("ls", json!({"command": "ls"})),
            call("ls", serde_json::Value::Null),
            Entry::ToolResult { tool_use_id: "c1".into(), text: "a.txt".into(), is_error: false },
        ];
        let messages = translated_text(&entries);
        assert_eq!(messages[1], (Role::Assistant, "[Called tool ls: {\"command\":\"ls\"}]\n\n[Tool result: a.txt]".into()));
    }

    #[test]
    fn when_only_the_end_fits_the_person_s_earlier_messages_come_first() {
        let entries = vec![
            Entry::User { text: "Build the apartment demo".into() },
            Entry::Assistant { text: "Starting.".into() },
            Entry::User { text: "Make it walkable".into() },
            Entry::Assistant { text: "x".repeat(10_000) },
        ];
        let budget = 2_000;
        let prompt = render_transcript(&entries, "abc", "Claude Code", budget);
        let (earlier, end) = prompt.split_once("# Conversation so far\n\n").expect("has the conversation");
        assert!(earlier.contains("# The person's earlier messages") && earlier.contains("earlier messages and the end"));
        assert!(earlier.contains("## User\n\nBuild the apartment demo") && earlier.contains("## User\n\nMake it walkable"));
        assert!(end.starts_with("## Assistant\n\n(The start of this message is cut.)"));
        let (_, listed) = earlier.split_once("# The person's earlier messages\n\n").expect("listed");
        assert!(listed.chars().count() + end.chars().count() <= budget);
    }

    #[test]
    fn a_last_message_longer_than_the_budget_keeps_its_end() {
        let long = Entry::User { text: format!("start {} end", "é".repeat(100_000)) };
        let budget = 1_000;
        let prompt = render_transcript(&[long], "abc", "Claude Code", budget);
        let (_, conversation) = prompt.split_once("# Conversation so far\n\n").expect("has the conversation");
        assert!(conversation.chars().count() <= budget, "{}", conversation.chars().count());
        assert!(prompt.contains("Only the end") && prompt.contains("is cut.) …") && prompt.ends_with("é end\n"));
        assert!(!prompt.contains("start é"));
    }
}
