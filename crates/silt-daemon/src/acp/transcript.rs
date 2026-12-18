//! The agent's own log of the session its ACP adapter runs (Claude Code's,
//! Copilot's, Codex's, Qudiks', Antigravity's and Silt's own `local`'s),
//! read for what ACP doesn't say:
//! - compactions, which ACP has no update for;
//! - Claude Code's ends of commands left in the background: its adapter
//!   reports only those of the Bash tool, not of PowerShell's, so one
//!   PowerShell left running would show running for good (claude-agent-acp
//!   0.109). Nor does it always report a subagent's end (0.110).

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use silt_acp::registry;
use silt_agents::Task;

/// Whose log it is, so where it is and how it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Log {
    /// Claude Code's transcript.
    Claude,
    /// Copilot's `events.jsonl`.
    Copilot,
    /// Codex's rollout.
    Codex,
    /// Qudiks' rollout, as Codex's in its own home.
    Qudiks,
    /// Antigravity's `transcript_full.jsonl`.
    Antigravity,
    /// `local`'s session file, under the daemon's data folder.
    Local,
}

#[derive(Debug, Clone)]
pub(super) struct Transcript {
    log: Log,
    session: String,
    /// Where it is, once the agent has written it.
    path: Option<PathBuf>,
    /// How far it has been read, to the end of a whole line.
    read: u64,
}

/// What the log said since it was last read.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Told {
    /// The tasks it reported ended.
    pub(super) ended: Vec<Task>,
    /// The compactions, each with the summary kept where there is one.
    pub(super) compactions: Vec<Option<String>>,
    /// What each model call took, from a log that says it better than the
    /// agent's ACP adapter does: see [`Transcript::tells_usage`].
    pub(super) usage: Vec<silt_agents::Entry>,
}

impl Transcript {
    /// The log of agent `agent`'s session `session` in `cwd`, where Silt
    /// reads that agent's, read from its end as it is now: what it said
    /// before was of an earlier run.
    pub(super) fn of(agent: &str, cwd: &Path, session: &str) -> Option<Self> {
        let log = match agent {
            registry::CLAUDE_AGENT => Log::Claude,
            registry::COPILOT_AGENT => Log::Copilot,
            registry::CODEX_AGENT => Log::Codex,
            registry::QUDIKS_AGENT => Log::Qudiks,
            registry::ANTIGRAVITY_AGENT => Log::Antigravity,
            registry::LOCAL_AGENT => Log::Local,
            _ => return None,
        };
        // A session loaded may be of any day.
        let path = find(log, cwd, session, None);
        let read = path.as_deref().and_then(|path| std::fs::metadata(path).ok()).map_or(0, |metadata| metadata.len());
        Some(Self { log, session: session.to_owned(), path, read })
    }

    /// Whether its usage is taken from this log rather than from what the
    /// agent's ACP adapter says at a turn's end: Copilot's adapter gives a
    /// running total with its cache inside its input, and agy's leaves its
    /// cache out, while their logs give each call's, with its model.
    pub(super) fn tells_usage(&self) -> bool {
        matches!(self.log, Log::Copilot | Log::Antigravity) && self.path.is_some()
    }

    /// What it said since last read. It reads files, so it blocks.
    pub(super) fn read(&mut self, cwd: &Path) -> io::Result<Told> {
        if self.path.is_none() {
            // A rollout not found when the session opened is a new one's, written since.
            self.path = find(self.log, cwd, &self.session, Some(crate::core::now_ms()));
        }
        let Some(path) = &self.path else { return Ok(Told::default()) };
        let mut file = match File::open(path) {
            Ok(file) => file,
            // Copilot's and Antigravity's are named before they're written.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Told::default()),
            Err(error) => return Err(error),
        };
        let length = file.metadata()?.len();
        if length < self.read {
            self.read = 0;
        }
        file.seek(SeekFrom::Start(self.read))?;
        let mut added = Vec::new();
        file.take(length - self.read).read_to_end(&mut added)?;
        let whole = added.iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
        self.read += whole as u64;
        let lines = String::from_utf8_lossy(&added[..whole]);
        Ok(match self.log {
            Log::Claude => Told {
                ended: silt_agents::claude::tasks_ended(&lines),
                compactions: silt_agents::claude::compactions(&lines),
                usage: Vec::new(),
            },
            Log::Copilot => Told {
                ended: Vec::new(),
                compactions: silt_agents::copilot::compactions(&lines),
                usage: silt_agents::copilot::usage_of(&lines),
            },
            Log::Codex | Log::Qudiks => {
                Told { ended: Vec::new(), compactions: silt_agents::codex::compactions(&lines), usage: Vec::new() }
            }
            Log::Antigravity => Told {
                ended: Vec::new(),
                compactions: silt_agents::antigravity::compactions(&lines),
                usage: silt_agents::antigravity::usage_of(&lines),
            },
            Log::Local => Told { ended: Vec::new(), compactions: local_compactions(&lines), usage: Vec::new() },
        })
    }
}

/// Where `log` is, looking for a rollout only among the days from
/// `since_ms` on where it's given.
fn find(log: Log, cwd: &Path, session: &str, since_ms: Option<i64>) -> Option<PathBuf> {
    match log {
        Log::Claude => silt_agents::claude::transcript_of(cwd, session),
        Log::Copilot => silt_agents::copilot::events_of(cwd, session),
        Log::Codex => silt_agents::codex::rollout_of(cwd, session, since_ms),
        Log::Qudiks => silt_agents::qudiks::rollout_of(cwd, session, since_ms),
        Log::Antigravity => silt_agents::antigravity::transcript_of(session),
        Log::Local => silt_local::is_session_id(session)
            .then(|| crate::paths::data_dir().join("local").join("sessions").join(format!("{session}.jsonl"))),
    }
}

/// `local`'s compactions, each with its summary: a session file line
/// `{"kind": "compacted", "summary": …}`. A summary holds the ones before
/// it too, so only what it added is told.
fn local_compactions(lines: &str) -> Vec<Option<String>> {
    let mut told: Vec<Option<String>> = Vec::new();
    let mut before = String::new();
    for line in lines.lines().filter(|line| line.contains("\"compacted\"")) {
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if entry["kind"] != "compacted" {
            continue;
        }
        let summary = entry["summary"].as_str().unwrap_or_default();
        let added = summary.strip_prefix(&before).map_or(summary, |rest| rest.trim_start());
        told.push((!added.trim().is_empty()).then(|| added.trim().to_owned()));
        before = summary.to_owned();
    }
    told
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use silt_agents::TaskStatus;

    use super::*;

    fn at(log: Log, path: &Path) -> Transcript {
        let read = std::fs::metadata(path).map_or(0, |metadata| metadata.len());
        Transcript { log, session: "s".into(), path: Some(path.to_owned()), read }
    }

    fn ended(transcript: &mut Transcript, cwd: &Path) -> Vec<(String, TaskStatus)> {
        transcript.read(cwd).unwrap().ended.into_iter().map(|task| (task.id, task.status)).collect()
    }

    #[test]
    fn only_what_was_added_since_is_read_and_a_line_being_written_waits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let report = |id: &str| {
            let text = format!("<task-notification><task-id>{id}</task-id><status>completed</status></task-notification>");
            serde_json::json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
        };
        std::fs::write(&path, format!("{}\n", report("before"))).unwrap();
        let mut transcript = at(Log::Claude, &path);
        let cwd = dir.path();
        assert_eq!(ended(&mut transcript, cwd), []);

        let line = report("b1");
        let (start, rest) = line.split_at(20);
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(start.as_bytes()).unwrap();
        assert_eq!(ended(&mut transcript, cwd), [], "half a line");
        writeln!(file, "{rest}").unwrap();
        assert_eq!(ended(&mut transcript, cwd), [("b1".to_owned(), TaskStatus::Completed)]);
        assert_eq!(ended(&mut transcript, cwd), [], "read once");

        std::fs::write(&path, format!("{}\n", report("b2"))).unwrap();
        assert_eq!(ended(&mut transcript, cwd), [("b2".to_owned(), TaskStatus::Completed)], "written anew");
    }

    #[test]
    fn local_s_compactions_are_told_with_what_each_summary_added() {
        let lines = [
            r#"{"kind":"said","role":"user","text":"compacted is a word here"}"#,
            r#"{"kind":"compacted","summary":"first","kept":4}"#,
            r#"{"kind":"compacted","summary":"first\n\nsecond","kept":4}"#,
        ]
        .join("\n");
        assert_eq!(local_compactions(&lines), [Some("first".to_owned()), Some("second".to_owned())]);
    }

    #[test]
    fn compactions_are_told_once_each_from_either_agent_s_log() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let claude = dir.path().join("claude.jsonl");
        std::fs::write(&claude, "{\"type\":\"system\",\"subtype\":\"compact_boundary\"}\n").unwrap();
        let mut transcript = at(Log::Claude, &claude);
        let mut file = std::fs::OpenOptions::new().append(true).open(&claude).unwrap();
        writeln!(file, "{{\"type\":\"system\",\"subtype\":\"compact_boundary\"}}").unwrap();
        writeln!(file, "{{\"type\":\"user\",\"isCompactSummary\":true,\"message\":{{\"role\":\"user\",\"content\":\"lexer\"}}}}")
            .unwrap();
        assert_eq!(transcript.read(cwd).unwrap().compactions, [None, Some("lexer".to_owned())], "not the one before");
        assert_eq!(transcript.read(cwd).unwrap(), Told::default());

        let copilot = dir.path().join("events.jsonl");
        let mut transcript = at(Log::Copilot, &copilot);
        assert_eq!(transcript.read(cwd).unwrap(), Told::default(), "not written yet");
        let event =
            r#"{"type":"session.compaction_complete","data":{"success":true,"outcome":"applied","summaryContent":"lexer"}}"#;
        std::fs::write(&copilot, format!("{event}\n")).unwrap();
        assert_eq!(
            transcript.read(cwd).unwrap(),
            Told { ended: Vec::new(), compactions: vec![Some("lexer".to_owned())], usage: Vec::new() }
        );
    }

    #[test]
    fn copilot_s_and_antigravity_s_logs_tell_each_call_s_usage_with_its_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let events = dir.path().join("events.jsonl");
        let mut transcript = at(Log::Copilot, &events);
        assert!(transcript.tells_usage());
        let call = r#"{"type":"session.usage_record","id":"e1","data":{"usage":{"accounting":{"usageId":"msg_1"},"model":"claude-opus-5.5","inputTokens":24000,"cacheReadTokens":23000,"cacheWriteTokens":900,"outputTokens":50}}}"#;
        std::fs::write(&events, format!("{call}\n")).unwrap();
        let usage = transcript.read(cwd).unwrap().usage;
        assert!(matches!(
            &usage[..],
            [silt_agents::Entry::Usage { message, input: 100, cache_read: 23_000, cache_write: 900, model: Some(model), .. }]
                if message == "msg_1" && model == "claude-opus-5.5"
        ));

        let steps = dir.path().join("transcript_full.jsonl");
        let mut transcript = at(Log::Antigravity, &steps);
        let step = r#"{"step_index":4,"type":"PLANNER_RESPONSE","model":"gemini-4-neon-high","input_tokens":1200,"cache_read_tokens":68000,"output_tokens":300}"#;
        std::fs::write(&steps, format!("{step}\n")).unwrap();
        let usage = transcript.read(cwd).unwrap().usage;
        assert!(matches!(
            &usage[..],
            [silt_agents::Entry::Usage { input: 1_200, cache_read: 68_000, output: 300, model: Some(model), .. }]
                if model == "gemini-4-neon-high"
        ));

        assert!(!at(Log::Claude, &events).tells_usage(), "Claude's adapter says it per model itself");
    }

    #[test]
    fn codex_s_and_antigravity_s_compactions_are_told() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let rollout = dir.path().join("rollout.jsonl");
        let mut transcript = at(Log::Codex, &rollout);
        std::fs::write(&rollout, "{\"timestamp\":\"t\",\"type\":\"compacted\",\"payload\":{\"message\":\"lexer\"}}\n").unwrap();
        assert_eq!(transcript.read(cwd).unwrap().compactions, [Some("lexer".to_owned())]);

        let steps = dir.path().join("transcript_full.jsonl");
        let mut transcript = at(Log::Antigravity, &steps);
        let checkpoint =
            "{\"step_index\":3,\"source\":\"SYSTEM\",\"type\":\"CHECKPOINT\",\"content\":\"# Resuming from a compaction\"}";
        std::fs::write(&steps, format!("{checkpoint}\n")).unwrap();
        assert_eq!(transcript.read(cwd).unwrap().compactions, [Some("# Resuming from a compaction".to_owned())]);
    }

    #[test]
    fn only_the_logs_silt_knows_are_read() {
        let cwd = Path::new("/w");
        assert!(Transcript::of(registry::CLAUDE_AGENT, cwd, "s").is_some());
        assert!(Transcript::of(registry::COPILOT_AGENT, cwd, "s").is_some());
        assert!(Transcript::of(registry::ANTIGRAVITY_AGENT, cwd, "s").is_some());
        assert!(Transcript::of("gemini", cwd, "s").is_none());
    }
}
