//! The agent's own log of the session its ACP adapter runs, read for what
//! ACP doesn't say:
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
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Told {
    /// The tasks it reported ended.
    pub(super) ended: Vec<Task>,
    /// The compactions, each with the summary kept where there is one.
    pub(super) compactions: Vec<Option<String>>,
}

impl Transcript {
    /// The log of agent `agent`'s session `session` in `cwd`, where Silt
    /// reads that agent's, read from its end as it is now: what it said
    /// before was of an earlier run.
    pub(super) fn of(agent: &str, cwd: &Path, session: &str) -> Option<Self> {
        let log = match agent {
            registry::CLAUDE_AGENT => Log::Claude,
            registry::COPILOT_AGENT => Log::Copilot,
            _ => return None,
        };
        let path = find(log, cwd, session);
        let read = path.as_deref().and_then(|path| std::fs::metadata(path).ok()).map_or(0, |metadata| metadata.len());
        Some(Self { log, session: session.to_owned(), path, read })
    }

    /// What it said since last read. It reads files, so it blocks.
    pub(super) fn read(&mut self, cwd: &Path) -> io::Result<Told> {
        if self.path.is_none() {
            self.path = find(self.log, cwd, &self.session);
        }
        let Some(path) = &self.path else { return Ok(Told::default()) };
        let mut file = match File::open(path) {
            Ok(file) => file,
            // Copilot's is named before it's written.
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
            Log::Claude => {
                Told { ended: silt_agents::claude::tasks_ended(&lines), compactions: silt_agents::claude::compactions(&lines) }
            }
            Log::Copilot => Told { ended: Vec::new(), compactions: silt_agents::copilot::compactions(&lines) },
        })
    }
}

fn find(log: Log, cwd: &Path, session: &str) -> Option<PathBuf> {
    match log {
        Log::Claude => silt_agents::claude::transcript_of(cwd, session),
        Log::Copilot => silt_agents::copilot::events_of(cwd, session),
    }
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
        assert_eq!(transcript.read(cwd).unwrap(), Told { ended: Vec::new(), compactions: vec![Some("lexer".to_owned())] });
    }

    #[test]
    fn only_claude_s_and_copilot_s_logs_are_read() {
        let cwd = Path::new("/w");
        assert!(Transcript::of(registry::CLAUDE_AGENT, cwd, "s").is_some());
        assert!(Transcript::of(registry::COPILOT_AGENT, cwd, "s").is_some());
        assert!(Transcript::of("codex-acp", cwd, "s").is_none());
    }
}
