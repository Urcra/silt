//! A thread's transcripts read the way its history shows them, the same on
//! a machine and on a server: a subagent's entries are marked with its
//! transcript, and that transcript is tied to the call that started it.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::tool::{self, Shown, ToolKind};
use crate::{Entry, Task, TaskKind, TaskStatus, Transcripts};

/// Reads the lines of a log's sessions, in order.
#[derive(Debug, Default)]
pub struct HistoryReader {
    transcripts: Transcripts,
    /// Per session, the calls that started a subagent no transcript is tied
    /// to yet, oldest first: the session's own and its subagents'.
    waiting: HashMap<String, Vec<Waiting>>,
    /// Subagent transcripts already tied to their call, by session and name.
    tied: HashSet<(String, String)>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Waiting {
    call: String,
    prompt: Option<String>,
    /// The subagent's transcript the call was made in; none for the
    /// session's own.
    #[serde(default)]
    inside: Option<String>,
    /// Its result said it failed, so it may have started nothing.
    #[serde(default)]
    failed: bool,
}

/// What a [`HistoryReader`] remembers, to read on from where it was in
/// another process (#688).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SavedReader {
    transcripts: crate::SavedTranscripts,
    waiting: HashMap<String, Vec<Waiting>>,
    tied: HashSet<(String, String)>,
}

impl HistoryReader {
    /// What it remembers; none when one of its transcripts' readers can't
    /// say.
    pub fn saved(&self) -> Option<SavedReader> {
        Some(SavedReader { transcripts: self.transcripts.saved()?, waiting: self.waiting.clone(), tied: self.tied.clone() })
    }

    /// A reader as [`HistoryReader::saved`] left it.
    pub fn restored(saved: SavedReader) -> Option<Self> {
        Some(Self { transcripts: Transcripts::restored(saved.transcripts)?, waiting: saved.waiting, tied: saved.tied })
    }

    /// What one line of a session adds to its history. `side` names the
    /// subagent transcript the line is from; none for the session's own.
    pub fn line(&mut self, agent: &str, session: &str, side: Option<&str>, line: &str) -> Vec<Shown> {
        self.line_with(agent, session, side, line, |_| {})
    }

    /// [`Self::line`], showing `each` every entry the line holds first, as
    /// an index that also searches them reads it.
    pub fn line_with(
        &mut self,
        agent: &str,
        session: &str,
        side: Option<&str>,
        line: &str,
        mut each: impl FnMut(&Entry),
    ) -> Vec<Shown> {
        let key = side.map_or_else(|| "main".to_owned(), |name| format!("subagent:{name}"));
        let read = self.transcripts.push(agent, session, &key, line);
        let named = if side.is_some() { Named::ByItsFile } else { Named::ByItsCall };
        let side = side.map(str::to_owned).or(read.side);
        let mut shown = Vec::new();
        for entry in read.entries {
            each(&entry);
            if let Some(name) = &side {
                shown.extend(self.tie(session, name, named, &entry));
            }
            self.note(session, side.as_deref(), &entry);
            if let Some(mut entry) = tool::shown(entry) {
                entry.side.clone_from(&side);
                shown.push(entry);
            }
        }
        shown
    }

    /// Keeps what a transcript says of the subagents started in it: the
    /// session's own, or the subagent's that `inside` names.
    fn note(&mut self, session: &str, inside: Option<&str>, entry: &Entry) {
        match entry {
            Entry::ToolCall { id, name, input, kind, .. }
                if tool::describe(name, kind.as_deref(), input).kind == ToolKind::Subagent =>
            {
                let prompt = ["prompt", "task", "message"].iter().find_map(|key| input.get(*key).and_then(Value::as_str));
                self.waiting.entry(session.to_owned()).or_default().push(Waiting {
                    call: id.clone(),
                    prompt: prompt.map(str::to_owned),
                    inside: inside.map(str::to_owned),
                    failed: false,
                });
            }
            Entry::ToolResult { tool_use_id, is_error: true, .. } => {
                let waiting = self.waiting.get_mut(session).into_iter().flatten();
                for waiting in waiting.filter(|waiting| &waiting.call == tool_use_id) {
                    waiting.failed = true;
                }
            }
            Entry::Task(Task { call: Some(call), side: Some(side), .. }) => {
                if let Some(waiting) = self.waiting.get_mut(session) {
                    waiting.retain(|waiting| &waiting.call != call);
                }
                self.tied.insert((session.to_owned(), side.clone()));
            }
            _ => {}
        }
    }

    /// The news that ties a subagent's transcript to the call that started
    /// it, when its first entry comes before the transcript the call was
    /// made in says which call that was: the call it is named by, else the
    /// call that gave it its first prompt, else the oldest one of the
    /// session's own that waits and didn't fail. It's news of the transcript
    /// the call was made in.
    fn tie(&mut self, session: &str, name: &str, named: Named, entry: &Entry) -> Option<Shown> {
        if matches!(entry, Entry::Other { .. } | Entry::Usage { .. }) || !self.tied.insert((session.to_owned(), name.to_owned()))
        {
            return None;
        }
        let waiting = self.waiting.get_mut(session)?;
        let prompt = match entry {
            Entry::User { text } => Some(text.trim()),
            _ => None,
        };
        let at = waiting.iter().position(|waiting| waiting.call == name).or_else(|| match named {
            Named::ByItsCall => None,
            Named::ByItsFile => prompt
                .and_then(|prompt| waiting.iter().position(|waiting| waiting.prompt.as_deref().map(str::trim) == Some(prompt)))
                .or_else(|| waiting.iter().position(|waiting| !waiting.failed && waiting.inside.is_none())),
        })?;
        let Waiting { call, inside, .. } = waiting.remove(at);
        let mut tie = tool::shown(Entry::Task(Task {
            id: name.to_owned(),
            call: Some(call),
            kind: Some(TaskKind::Subagent),
            status: TaskStatus::Running,
            side: Some(name.to_owned()),
            summary: None,
        }))?;
        tie.side = inside;
        Some(tie)
    }
}

/// How a subagent's transcript says which one it is.
#[derive(Debug, Clone, Copy)]
enum Named {
    /// Written into the session's own records, inside the call that started
    /// it: that call is the only one it can be tied to.
    ByItsCall,
    /// A file of its own, named by the agent's id for it, which no call
    /// says until its result: the call is found by its prompt, else guessed.
    ByItsFile,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, prompt: &str) -> String {
        serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": id, "name": "Agent", "input": {"description": "look", "prompt": prompt}}
        ]}})
        .to_string()
    }

    fn prompt(text: &str) -> String {
        serde_json::json!({"type": "user", "isSidechain": true, "message": {"role": "user", "content": text}}).to_string()
    }

    #[test]
    fn a_subagent_is_tied_to_the_call_that_gave_it_its_prompt() {
        let mut reader = HistoryReader::default();
        assert!(reader.line("claude-code", "s", None, &call("t1", "Read the lexer")).iter().all(|shown| shown.side.is_none()));
        reader.line("claude-code", "s", None, &call("t2", "Read the parser"));
        let shown = reader.line("claude-code", "s", Some("agent-b"), &prompt("Read the parser"));
        let task = shown[0].task.as_ref().expect("the tie comes first");
        assert_eq!((task.call.as_deref(), task.side.as_deref(), shown[0].side.as_deref()), (Some("t2"), Some("agent-b"), None));
        assert_eq!((shown[1].kind.as_str(), shown[1].side.as_deref()), ("user", Some("agent-b")));
        let shown = reader.line("claude-code", "s", Some("agent-a"), &prompt("Something else"));
        assert_eq!(shown[0].task.as_ref().and_then(|task| task.call.as_deref()), Some("t1"));
        assert_eq!(reader.line("claude-code", "s", Some("agent-a"), &prompt("Again")).len(), 1, "tied once");
    }

    #[test]
    fn a_subagent_the_session_already_tied_is_not_tied_again() {
        let mut reader = HistoryReader::default();
        reader.line("claude-code", "s", None, &call("t1", "Read the lexer"));
        let result = serde_json::json!({"type": "user", "toolUseResult": {"agentId": "a1", "status": "async_launched"},
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "launched"}]}});
        let shown = reader.line("claude-code", "s", None, &result.to_string());
        assert!(shown.iter().any(|shown| shown.task.as_ref().is_some_and(|task| task.side.as_deref() == Some("agent-a1"))));
        let shown = reader.line("claude-code", "s", Some("agent-a1"), &prompt("Read the lexer"));
        assert_eq!(shown.len(), 1);
        assert!(shown[0].task.is_none());
    }

    fn failed(id: &str) -> String {
        serde_json::json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": "no worktree can be made", "is_error": true}
        ]}})
        .to_string()
    }

    fn calls_tied(shown: &[Shown]) -> Vec<(Option<&str>, Option<&str>, Option<&str>)> {
        shown
            .iter()
            .filter_map(|shown| {
                shown.task.as_ref().map(|task| (task.call.as_deref(), task.side.as_deref(), shown.side.as_deref()))
            })
            .collect()
    }

    /// As Claude Code over ACP records them: a call that failed before any
    /// subagent existed, then a subagent that starts one of its own.
    #[test]
    fn a_subagent_s_own_subagent_is_not_tied_to_a_call_that_started_nothing() {
        use crate::acp::{task, tool_call, tool_result, within};
        let agent = serde_json::json!({"title": "Critique the screens", "role": "general-purpose", "prompt": "Look"});
        let lines = [
            tool_call("failed", "Task", "think", Some(&serde_json::json!({})), &[]),
            tool_result("failed", "failed", Some("Failed to resolve base branch"), &[]),
            tool_call("outer", "Agent", "other", Some(&agent), &[]),
            task("outer", Some("a1"), Some("subagent"), "running"),
            within(&tool_call("inner", "Agent", "other", Some(&agent), &[]), "outer"),
            within(&task("inner", Some("a2"), Some("subagent"), "running"), "outer"),
            within(&tool_call("read", "Read a.png", "read", None, &[]), "inner"),
            within(&task("inner", Some("a2"), Some("subagent"), "completed"), "outer"),
        ];
        let mut reader = HistoryReader::default();
        let shown: Vec<Shown> = lines.iter().flat_map(|line| reader.line(crate::acp::AGENT, "s", None, line)).collect();
        assert_eq!(
            calls_tied(&shown),
            [
                (Some("outer"), Some("outer"), None),
                (Some("inner"), Some("inner"), Some("outer")),
                (Some("inner"), Some("inner"), Some("outer")),
            ],
            "only the news the agent gave, each of the call it names"
        );
    }

    #[test]
    fn a_transcript_in_the_session_s_own_records_is_tied_only_to_the_call_it_is_named_by() {
        use crate::acp::{tool_call, within};
        let agent = serde_json::json!({"title": "Map the lexer", "prompt": "Look"});
        let mut reader = HistoryReader::default();
        reader.line(crate::acp::AGENT, "s", None, &tool_call("waits", "Agent", "other", Some(&agent), &[]));
        let stray = reader.line(crate::acp::AGENT, "s", None, &within(&tool_call("read", "Read", "read", None, &[]), "other"));
        assert_eq!(calls_tied(&stray), [], "a call it isn't named by is never guessed");
        let own = reader.line(crate::acp::AGENT, "s", None, &within(&tool_call("read", "Read", "read", None, &[]), "waits"));
        assert_eq!(calls_tied(&own), [(Some("waits"), Some("waits"), None)]);
    }

    #[test]
    fn a_subagent_s_own_subagent_is_tied_to_the_call_its_parent_made() {
        let mut reader = HistoryReader::default();
        reader.line("claude-code", "s", None, &call("t1", "Read the lexer"));
        reader.line("claude-code", "s", None, &call("t2", "Read the parser"));
        reader.line("claude-code", "s", Some("agent-a"), &prompt("Read the lexer"));
        reader.line("claude-code", "s", Some("agent-a"), &call("t3", "Count its tokens"));
        let nested = reader.line("claude-code", "s", Some("agent-c"), &prompt("Count its tokens"));
        assert_eq!(calls_tied(&nested), [(Some("t3"), Some("agent-c"), Some("agent-a"))], "inside the subagent that started it");
        let other = reader.line("claude-code", "s", Some("agent-b"), &prompt("Read the parser"));
        assert_eq!(calls_tied(&other), [(Some("t2"), Some("agent-b"), None)]);
    }

    #[test]
    fn a_call_that_failed_is_never_the_guess() {
        let mut reader = HistoryReader::default();
        reader.line("claude-code", "s", None, &call("t1", "Read the lexer"));
        reader.line("claude-code", "s", None, &failed("t1"));
        let stray = reader.line("claude-code", "s", Some("agent-x"), &prompt("Something else"));
        assert_eq!(calls_tied(&stray), [], "it may have started nothing");

        let mut reader = HistoryReader::default();
        reader.line("claude-code", "s", None, &call("t1", "Read the lexer"));
        reader.line("claude-code", "s", None, &failed("t1"));
        let own = reader.line("claude-code", "s", Some("agent-a"), &prompt("Read the lexer"));
        assert_eq!(
            calls_tied(&own),
            [(Some("t1"), Some("agent-a"), None)],
            "the subagent it did start, stopped, is still its own"
        );
    }

    #[test]
    fn a_reader_saved_and_restored_reads_on_as_one_that_read_through() {
        let lines: Vec<(&str, Option<&str>, String)> = vec![
            ("claude-code", None, call("t1", "Read the lexer")),
            ("gemini", None, r#"{"id":"u","timestamp":"t","type":"user","content":[{"text":"fix it"}]}"#.to_owned()),
            ("gemini", None, r#"{"id":"g","timestamp":"t","type":"gemini","content":"I'll edit the file.","thoughts":[]}"#.to_owned()),
            ("claude-code", None, call("t2", "Read the parser")),
            ("gemini", None, r#"{"id":"g","timestamp":"t","type":"gemini","content":[{"text":"I'll edit the file."},{"functionCall":{"name":"replace","args":{}}}],"thoughts":[],"tokens":{"total":1}}"#.to_owned()),
            ("claude-code", Some("agent-b"), prompt("Read the parser")),
            ("gemini", None, r#"{"$patch":{"updates":[{"id":"g","toolCalls":[{"id":"e1","name":"replace","args":{},"result":[{"functionResponse":{"id":"e1","response":{"output":"ok"}}}],"status":"success"}]}]}}"#.to_owned()),
            ("claude-code", Some("agent-a"), prompt("Something else")),
            ("gemini", None, r#"{"id":"a","timestamp":"t","type":"gemini","content":"Done.","thoughts":[],"tokens":{"total":2}}"#.to_owned()),
        ];
        let read = |reader: &mut HistoryReader, lines: &[(&str, Option<&str>, String)]| -> Vec<String> {
            lines
                .iter()
                .flat_map(|(agent, side, line)| reader.line(agent, "s", *side, line))
                .map(|shown| format!("{shown:?}"))
                .collect()
        };
        let through = read(&mut HistoryReader::default(), &lines);
        for at in 0..=lines.len() {
            let mut first = HistoryReader::default();
            let mut shown = read(&mut first, &lines[..at]);
            let saved =
                serde_json::to_string(&first.saved().expect("every reader here says what it remembers")).expect("encodes");
            let mut restored =
                HistoryReader::restored(serde_json::from_str(&saved).expect("decodes")).expect("every reader takes it up");
            shown.extend(read(&mut restored, &lines[at..]));
            assert_eq!(shown, through, "saved after {at} lines");
        }
    }
}
