use serde::{Deserialize, Serialize};

/// One step of a conversation, independent of which agent recorded it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Entry {
    User {
        text: String,
    },
    Assistant {
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: serde_json::Value,
        /// The kind its agent gave it, where it gives one (ACP agents do).
        #[serde(default)]
        kind: Option<String>,
        /// The files its agent says it acts on (ACP's locations), for a call
        /// whose input doesn't name them.
        #[serde(default)]
        paths: Vec<String>,
    },
    ToolResult {
        tool_use_id: String,
        text: String,
        is_error: bool,
    },
    /// An image a prompt or a tool's result carries, base64-encoded as the
    /// agent recorded it.
    Image {
        media_type: String,
        data: String,
        /// A prompt's file kept as a blob, with its previews (ADR 0121).
        stored: Option<silt_proto::view::StoredMedia>,
    },
    /// What a message of the agent's cost, in tokens; an agent may record
    /// one message over several lines, each naming it.
    Usage {
        message: String,
        /// Uncached input tokens read.
        input: u64,
        /// Output tokens written (includes `reasoning`).
        output: u64,
        /// Tokens read from prompt cache.
        #[serde(default)]
        cache_read: u64,
        /// Tokens written to prompt cache (5m / standard tier).
        #[serde(default)]
        cache_write: u64,
        /// Tokens written to 1h prompt cache tier.
        #[serde(default)]
        cache_write_1h: u64,
        /// Subset of `output` spent on thinking / reasoning.
        #[serde(default)]
        reasoning: u64,
        /// Model identifier reported by the agent.
        #[serde(default)]
        model: Option<String>,
        /// Agent-reported cost in micro-USD (`$1.00 = 1_000_000`).
        #[serde(default)]
        cost_micros: Option<u64>,
        /// True when the run used a local model.
        #[serde(default)]
        local: bool,
    },
    /// The agent's plan as it now stands: each step and its status
    /// (`pending`, `in_progress` or `completed`).
    Plan {
        steps: Vec<(String, String)>,
    },
    /// The agent compacted its context here; earlier entries stay available.
    Compaction {
        summary: Option<String>,
    },
    /// The agent went on by itself, without a prompt, as Claude does once a
    /// background task it started ends: what follows is a turn it opened.
    Woke {
        text: String,
    },
    /// What Silt itself said to the agent in the user's turn, as when it
    /// restarted it with other folders: it opens a turn, but nobody typed it.
    Notice {
        text: String,
    },
    /// News of a subagent or a background command the agent started.
    Task(Task),
    /// What the agent showed the person through Silt (ADR 0068).
    Artifact(Box<silt_proto::view::ArtifactView>),
    /// Auto's verdict on one of its calls (ADR 0132).
    Auto(silt_proto::view::AutoView),
    /// Anything else the agent records (hooks, settings, file snapshots).
    Other {
        kind: String,
    },
}

/// Converts a finite positive USD amount into micro-USD (`$1.00 = 1_000_000`).
pub(crate) fn usd_to_micros(usd: f64) -> Option<u64> {
    (usd.is_finite() && usd > 0.0).then(|| (usd * 1_000_000.0).round() as u64)
}

impl Entry {
    /// What a user's turn said: Silt's when it's a [`notice`].
    pub fn user(text: String) -> Self {
        match notice_text(&text) {
            Some(said) => Self::Notice { text: said.to_owned() },
            None => Self::User { text },
        }
    }

    /// A record that isn't the JSON its agent writes.
    pub fn unparseable() -> Self {
        Self::Other { kind: "unparseable".into() }
    }

    /// Short label for display and the search index.
    pub fn kind(&self) -> &str {
        match self {
            Self::User { .. } => "user",
            Self::Assistant { .. } => "assistant",
            Self::Thinking { .. } => "thinking",
            Self::ToolCall { .. } => "tool_call",
            Self::ToolResult { .. } => "tool_result",
            Self::Image { .. } => "image",
            Self::Usage { .. } => "usage",
            Self::Plan { .. } => "plan",
            Self::Compaction { .. } => "compaction",
            Self::Woke { .. } => "wake",
            Self::Notice { .. } => "notice",
            Self::Task(_) => "task",
            Self::Artifact(_) => "artifact",
            Self::Auto(_) => "auto",
            Self::Other { kind } => kind,
        }
    }

    /// Text worth indexing for search, if any.
    pub fn searchable_text(&self) -> Option<String> {
        match self {
            Self::User { text }
            | Self::Notice { text }
            | Self::Assistant { text }
            | Self::Thinking { text }
            | Self::ToolResult { text, .. } => Some(text.clone()),
            Self::ToolCall { name, input, .. } => Some(call_text(name, input)),
            Self::Plan { steps } => Some(plan_text(steps)),
            Self::Compaction { summary } => summary.clone(),
            Self::Task(task) => task.summary.clone(),
            Self::Artifact(artifact) => Some(artifact.title.clone()),
            Self::Auto(auto) => Some(auto.reason.clone()),
            Self::Image { .. } | Self::Usage { .. } | Self::Woke { .. } | Self::Other { .. } => None,
        }
    }

    /// What the search index keeps of the entry: [`Self::searchable_text`],
    /// with a tool's call and output cut down to [`indexed`].
    pub fn indexed_text(&self) -> Option<String> {
        let text = self.searchable_text()?;
        Some(match self {
            Self::ToolCall { .. } | Self::ToolResult { .. } => indexed(&text),
            _ => text,
        })
    }

    /// `searchable_text`, taking the entry rather than copying its text,
    /// which for a tool's output can be long.
    pub fn into_searchable_text(self) -> Option<String> {
        match self {
            Self::User { text }
            | Self::Notice { text }
            | Self::Assistant { text }
            | Self::Thinking { text }
            | Self::ToolResult { text, .. } => Some(text),
            Self::ToolCall { name, input, .. } => Some(call_text(&name, &input)),
            Self::Plan { steps } => Some(plan_text(&steps)),
            Self::Compaction { summary } | Self::Task(Task { summary, .. }) => summary,
            Self::Artifact(artifact) => Some(artifact.title),
            Self::Auto(auto) => Some(auto.reason),
            Self::Image { .. } | Self::Usage { .. } | Self::Woke { .. } | Self::Other { .. } => None,
        }
    }
}

/// The bytes of a tool's call or output indexed whole; past them, a search
/// finds its repeated lines once, then its start and its end.
pub const INDEXED_BYTES: usize = 16 << 10;
/// Of [`INDEXED_BYTES`], how many are the end: where a command's errors and
/// a test run's summary are.
const INDEXED_TAIL_BYTES: usize = 4 << 10;

/// `text` as search indexes a tool's call or output. Kept whole, a test
/// run's output repeated is a second copy of the transcript in the index
/// (#672); what a person looks for in it, a file, a test's name or an
/// error, is in its distinct lines, at its start or at its end.
pub fn indexed(text: &str) -> String {
    if text.len() <= INDEXED_BYTES {
        return text.to_owned();
    }
    let mut seen = std::collections::HashSet::new();
    let distinct: Vec<&str> = text.lines().filter(|line| seen.insert(line.trim())).collect();
    let distinct = distinct.join("\n");
    if distinct.len() <= INDEXED_BYTES {
        return distinct;
    }
    let head = distinct.floor_char_boundary(INDEXED_BYTES - INDEXED_TAIL_BYTES);
    let tail = distinct.ceil_char_boundary(distinct.len() - INDEXED_TAIL_BYTES);
    format!("{}\n…\n{}", &distinct[..head], &distinct[tail..])
}

const NOTICE_OPEN: &str = "<silt-notice>";
const NOTICE_CLOSE: &str = "</silt-notice>";
const NOTICE_FROM: &str = "This comes from Silt, not from the user.";

/// `text` as Silt says it to an agent in the user's turn, marked so the
/// agent doesn't take it for the person's words, and so its transcript
/// reads back as a [`Entry::Notice`] rather than as their prompt.
pub fn notice(text: &str) -> String {
    format!("{NOTICE_OPEN}\n{NOTICE_FROM} {}\n{NOTICE_CLOSE}", text.trim())
}

/// What Silt said, when `said` is a [`notice`] and nothing else.
pub fn notice_text(said: &str) -> Option<&str> {
    let body = said.trim().strip_prefix(NOTICE_OPEN)?.strip_suffix(NOTICE_CLOSE)?.trim();
    Some(body.strip_prefix(NOTICE_FROM).map_or(body, str::trim_start))
}

/// Work an agent started that runs beside its turn, as one record says it:
/// it started, or it ended and how. Later news of the same `id` says more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// The agent's id for it.
    pub id: String,
    /// The tool call that started it, when the record names it.
    pub call: Option<String>,
    /// Which kind, when the record says.
    pub kind: Option<TaskKind>,
    pub status: TaskStatus,
    /// A subagent's side transcript, by name.
    pub side: Option<String>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskKind {
    Subagent,
    /// A command left running while the agent goes on.
    Background,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Subagent => "subagent",
            Self::Background => "background",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    /// Stopped before it finished, by the agent or the person.
    Stopped,
    /// The person told Silt to stop counting it as running, which stopped
    /// nothing: for when Silt had its state wrong.
    Ignored,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Ignored => "ignored",
        }
    }

    /// A status as agents word it: `completed`, `failed`, `killed`…
    pub fn parse(said: &str) -> Self {
        match said.to_ascii_lowercase().as_str() {
            "completed" | "complete" | "done" | "success" | "succeeded" | "finished" => Self::Completed,
            "failed" | "error" | "errored" | "failure" => Self::Failed,
            "killed" | "stopped" | "cancelled" | "canceled" | "aborted" | "interrupted" | "terminated" => Self::Stopped,
            "ignored" => Self::Ignored,
            _ => Self::Running,
        }
    }
}

/// A tool call as a search finds it: its name and the values it was given,
/// as `Bash cargo test -p silt-store`, not its input's JSON, whose keys and
/// escapes would match every call.
fn call_text(name: &str, input: &serde_json::Value) -> String {
    fn values(value: &serde_json::Value, into: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) => into.push(text.clone()),
            serde_json::Value::Number(number) => into.push(number.to_string()),
            serde_json::Value::Array(items) => items.iter().for_each(|item| values(item, into)),
            serde_json::Value::Object(fields) => fields.values().for_each(|field| values(field, into)),
            serde_json::Value::Bool(_) | serde_json::Value::Null => {}
        }
    }
    let mut said = vec![name.to_owned()];
    values(input, &mut said);
    said.join(" ")
}

fn plan_text(steps: &[(String, String)]) -> String {
    steps.iter().map(|(step, _)| step.as_str()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_output_is_indexed_whole() {
        assert_eq!(indexed("ok\nok"), "ok\nok");
    }

    #[test]
    fn a_long_output_is_indexed_by_its_distinct_lines() {
        let output = format!("running 3 tests\n{}test result: FAILED in parser_rejects_tabs\n", "test a ... ok\n".repeat(5000));
        assert_eq!(indexed(&output), "running 3 tests\ntest a ... ok\ntest result: FAILED in parser_rejects_tabs");
    }

    #[test]
    fn a_long_varied_output_is_indexed_by_its_start_and_end() {
        let output: String = (0..10_000).map(|line| format!("line ✓ {line}\n")).collect();
        let kept = indexed(&output);
        assert!(kept.len() <= INDEXED_BYTES + 8, "{} bytes", kept.len());
        assert!(kept.starts_with("line ✓ 0\n"));
        assert!(kept.ends_with("line ✓ 9999"));
        let call = Entry::ToolCall {
            id: "1".into(),
            name: "Write".into(),
            input: serde_json::json!({ "content": output }),
            kind: None,
            paths: Vec::new(),
        };
        assert!(call.indexed_text().expect("a call's text").len() <= INDEXED_BYTES + 8);
    }
}
