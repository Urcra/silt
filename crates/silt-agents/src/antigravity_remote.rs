//! Antigravity Remote Agents: conversations that run in Google's cloud,
//! started through the person's own `agy --remote-agent` (ADR 0216). agy
//! has no API for them and `--print` is refused there, so it runs in a
//! pseudo-terminal. The conversation's id comes from a `statusLine` command
//! given for that run alone with `--settings`; nothing is read off the
//! screen but the last lines a failure shows. Silt never writes to agy's
//! terminal, so it never answers agy's prompts for the person.

use std::fmt;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::{Value, json};

use crate::Launch;
use crate::cloud::tail;
use crate::pty::{CURSOR_AT, CursorQuestions};

/// How long agy may take to start the conversation, signing in to its
/// remote project and creating it on the way.
pub const START_TIMEOUT: Duration = Duration::from_secs(90);

/// The first CLI with `--remote-agent`.
pub const SINCE: [u32; 3] = [1, 4, 12];

/// How often the status file is read while agy starts.
const POLL: Duration = Duration::from_millis(150);

#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("could not run agy: {0}")]
    Run(String),
    #[error("Remote Agents need Antigravity CLI 1.4.12 or later, and this agy is {0}")]
    Outdated(String),
    #[error("the task is empty")]
    Task,
    #[error("{0}")]
    Project(String),
    #[error("Silt can't hand agy a status line from {0}: its path holds a quote or a shell character")]
    Unquotable(String),
    #[error("agy started no remote conversation within {}s ({state}); it last showed:\n{screen}", .waited.as_secs())]
    NoConversation { waited: Duration, state: String, screen: String },
    #[error("agy exited before starting a remote conversation; it last showed:\n{0}")]
    Exited(String),
    #[error("agy reported an error before the conversation started; it last showed:\n{0}")]
    Failed(String),
}

/// A remote project, as `--project` takes it: its name or its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectName(String);

impl ProjectName {
    pub fn parse(name: &str) -> Result<Self, RemoteError> {
        let name = name.trim();
        if name.is_empty() || name.len() > 200 || name.chars().any(char::is_control) {
            return Err(RemoteError::Project("a project is named by up to 200 characters, on one line".into()));
        }
        Ok(Self(name.to_owned()))
    }
}

impl fmt::Display for ProjectName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which remote project the conversation opens in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Project {
    /// The machine's own, `CLI Project (<hostname>)`, which agy makes on its
    /// first remote run.
    Default,
    Named(ProjectName),
    /// A new project, named after the folder.
    New,
}

/// A remote conversation's id. It becomes an argument to `agy`, so it is
/// checked as any id from outside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationId(String);

impl ConversationId {
    pub fn parse(id: &str) -> Option<Self> {
        crate::is_safe_id(id).then(|| Self(id.to_owned()))
    }

    /// What the person runs to continue it in their own terminal.
    pub fn continue_command(&self) -> String {
        format!("agy --remote-agent --conversation={}", self.0)
    }
}

impl fmt::Display for ConversationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a status line says, of what Silt needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Empty until the first conversation starts.
    pub conversation: Option<ConversationId>,
    /// `initializing`, `authenticating`, `idle`, `working`, `tool_use`,
    /// `reviewing` or `error`.
    pub state: String,
    /// agy is asking the person to allow a tool.
    pub asking: bool,
}

/// The status, from the JSON agy gives a `statusLine` command on stdin.
pub fn status(json: &str) -> Option<Status> {
    let value: Value = serde_json::from_str(json).ok()?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default();
    Some(Status {
        conversation: ConversationId::parse(text("conversation_id")),
        state: text("agent_state").to_owned(),
        asking: value.get("tool_confirmation_pending").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// The one line the status command keeps of agy's JSON: only what [`status`]
/// reads, so the rest (the person's email, quota) is never written down.
pub fn status_line(json: &str) -> Option<String> {
    let status = status(json)?;
    Some(
        json!({
            "conversation_id": status.conversation.map(|id| id.0).unwrap_or_default(),
            "agent_state": status.state,
            "tool_confirmation_pending": status.asking,
        })
        .to_string(),
    )
}

/// How a start stands, from the last status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Waiting,
    /// The conversation exists, so the task reached it: agy names one only
    /// once it starts, and `-i` starts it with the task.
    Started {
        conversation: ConversationId,
        asking: bool,
    },
    Failed,
}

pub fn progress(status: &Status) -> Progress {
    match (&status.conversation, status.state.as_str()) {
        (_, "error") => Progress::Failed,
        (None, _) | (Some(_), "initializing" | "authenticating") => Progress::Waiting,
        (Some(conversation), _) => Progress::Started { conversation: conversation.clone(), asking: status.asking },
    }
}

/// Whether `version` (what `agy --version` printed) has Remote Agents.
/// One Silt can't read is let through, and agy says for itself.
pub fn has_remote_agents(version: &str) -> bool {
    let number = |part: &str| part.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok();
    version
        .split_whitespace()
        .find_map(|word| {
            let mut parts = word.trim_start_matches('v').splitn(3, '.');
            Some([number(parts.next()?)?, number(parts.next()?)?, number(parts.next()?)?])
        })
        .is_none_or(|found| found >= SINCE)
}

/// The command agy runs for its status line, with `sh -c` (`cmd /c` on
/// Windows): `silt agy-status <file>`. A path is quoted only when it must
/// be, and one holding what either shell would expand is refused.
pub fn status_command(silt: &Path, file: &Path) -> Result<String, RemoteError> {
    let quoted = |path: &Path| {
        let text = path.to_string_lossy();
        let expands = |ch: char| matches!(ch, '"' | '$' | '`' | '%') || ch.is_control() || (ch == '\\' && !cfg!(windows));
        if text.chars().any(expands) {
            return Err(RemoteError::Unquotable(text.into_owned()));
        }
        let plain = text.chars().all(|ch| ch.is_ascii_alphanumeric() || "/\\:._-+=,@".contains(ch));
        Ok(if plain { text.into_owned() } else { format!("\"{text}\"") })
    };
    Ok(format!("{} agy-status {}", quoted(silt)?, quoted(file)?))
}

/// agy's arguments: a remote session in `project` whose status line runs
/// `status_command`, started with `task`. Joined to its flag, a task that
/// starts with `-` isn't another flag.
pub fn args(project: &Project, task: &str, status_command: &str) -> Vec<String> {
    let mut args = vec!["--remote-agent".to_owned()];
    match project {
        Project::Default => {}
        Project::Named(name) => args.push(format!("--project={name}")),
        Project::New => args.push("--new-project".to_owned()),
    }
    let settings = json!({"statusLine": {"type": "command", "command": status_command}});
    args.extend(["--settings".to_owned(), settings.to_string(), format!("--prompt-interactive={task}")]);
    args
}

/// A remote conversation agy started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub conversation: ConversationId,
    /// agy was asking the person to allow a tool when Silt let go.
    pub asking: bool,
}

/// Starts a remote conversation from the clone at `cwd`, with `task` as its
/// first prompt. `silt` is the program agy's status line runs. Once the
/// conversation exists, agy is ended: the conversation runs on in the cloud
/// *(unverified, #888)*.
pub fn start(cwd: &Path, silt: &Path, project: &Project, task: &str, timeout: Duration) -> Result<Started, RemoteError> {
    if task.trim().is_empty() {
        return Err(RemoteError::Task);
    }
    let launch = Launch::new("agy");
    if let Ok(output) = Command::new(&launch.program).arg("--version").output() {
        let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !has_remote_agents(&version) {
            return Err(RemoteError::Outdated(version));
        }
    }
    let dir = tempfile::Builder::new().prefix("silt-agy-").tempdir().map_err(|error| RemoteError::Run(error.to_string()))?;
    let file = dir.path().join("status.jsonl");
    let command_line = status_command(silt, &file)?;
    let pty = native_pty_system()
        .openpty(PtySize { rows: 50, cols: 200, pixel_width: 0, pixel_height: 0 })
        .map_err(|error| RemoteError::Run(error.to_string()))?;
    let mut command = CommandBuilder::new(&launch.program);
    command.args(args(project, task, &command_line));
    command.cwd(cwd);
    command.env("TERM", "xterm-256color");
    let mut child = pty.slave.spawn_command(command).map_err(|error| RemoteError::Run(error.to_string()))?;
    drop(pty.slave);
    let mut reader = pty.master.try_clone_reader().map_err(|error| RemoteError::Run(error.to_string()))?;
    let mut writer = pty.master.take_writer().map_err(|error| RemoteError::Run(error.to_string()))?;
    let screen = Arc::new(Mutex::new(Vec::new()));
    let (shown, closed) = (screen.clone(), Arc::new(Mutex::new(false)));
    let ended = closed.clone();
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        let mut questions = CursorQuestions::default();
        while let Ok(read @ 1..) = reader.read(&mut buffer) {
            if questions.asked(&buffer[..read]) {
                let _ = writer.write_all(CURSOR_AT).and_then(|()| writer.flush());
            }
            shown.lock().expect("not poisoned").extend_from_slice(&buffer[..read]);
        }
        *ended.lock().expect("not poisoned") = true;
    });
    let screen_now = || tail(&screen.lock().expect("not poisoned"));
    let deadline = Instant::now() + timeout;
    let mut last = None;
    let outcome = loop {
        let latest = std::fs::read_to_string(&file).ok().and_then(|text| text.lines().rev().find_map(status));
        if let Some(latest) = latest {
            match progress(&latest) {
                Progress::Started { conversation, asking } => break Ok(Started { conversation, asking }),
                Progress::Failed => break Err(RemoteError::Failed(screen_now())),
                Progress::Waiting => last = Some(latest.state),
            }
        }
        let exited = matches!(child.try_wait(), Ok(Some(_))) || *closed.lock().expect("not poisoned");
        if exited {
            // What agy printed last may still be on its way from the pty.
            let drained = Instant::now() + Duration::from_secs(1);
            while !*closed.lock().expect("not poisoned") && Instant::now() < drained {
                std::thread::sleep(Duration::from_millis(20));
            }
            break Err(RemoteError::Exited(screen_now()));
        }
        if Instant::now() >= deadline {
            let state = last.map_or_else(|| "it ran no status line".to_owned(), |state| format!("its state was {state}"));
            break Err(RemoteError::NoConversation { waited: timeout, state, screen: screen_now() });
        }
        std::thread::sleep(POLL);
    };
    let _ = child.kill();
    let _ = child.wait();
    outcome
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn reads_only_what_it_needs_of_a_status() {
        let json = r#"{"cwd":"/w","conversation_id":"8d0f-11","agent_state":"working","email":"a@b.c",
            "tool_confirmation_pending":false,"quota":{"x":1}}"#;
        let status = status(json).expect("a status");
        assert_eq!(status.conversation, ConversationId::parse("8d0f-11"));
        assert_eq!(status.state, "working");
        let line = status_line(json).expect("a line");
        assert!(!line.contains("a@b.c") && !line.contains("quota"), "{line}");
        assert_eq!(super::status(&line), Some(status));
        assert_eq!(super::status("not json"), None);
    }

    #[test]
    fn a_conversation_id_is_checked_as_an_argument() {
        for bad in ["", "-c", "a b", "../x", "id;rm"] {
            assert_eq!(ConversationId::parse(bad), None, "{bad:?}");
        }
        let id = ConversationId::parse("4b0e9a52-1c2d-4e5f-8a9b-0c1d2e3f4a5b").expect("a uuid");
        assert_eq!(id.continue_command(), "agy --remote-agent --conversation=4b0e9a52-1c2d-4e5f-8a9b-0c1d2e3f4a5b");
    }

    #[test]
    fn started_once_a_conversation_is_named_past_sign_in() {
        let at =
            |id: &str, state: &str, asking: bool| Status { conversation: ConversationId::parse(id), state: state.into(), asking };
        assert_eq!(progress(&at("", "initializing", false)), Progress::Waiting);
        assert_eq!(progress(&at("", "idle", false)), Progress::Waiting);
        assert_eq!(progress(&at("c1", "authenticating", false)), Progress::Waiting);
        assert_eq!(progress(&at("", "error", false)), Progress::Failed);
        let started = |asking| Progress::Started { conversation: ConversationId::parse("c1").expect("an id"), asking };
        assert_eq!(progress(&at("c1", "working", false)), started(false));
        assert_eq!(progress(&at("c1", "idle", false)), started(false));
        assert_eq!(progress(&at("c1", "tool_use", true)), started(true));
    }

    #[test]
    fn knows_which_versions_have_remote_agents() {
        assert!(has_remote_agents("1.4.12"));
        assert!(has_remote_agents("agy v1.5.24 (abc)"));
        assert!(!has_remote_agents("1.4.11"));
        assert!(!has_remote_agents("0.9.0"));
        assert!(has_remote_agents("unknown"));
    }

    #[test]
    fn the_task_and_project_stay_single_arguments() {
        let args = args(&Project::Named(ProjectName::parse("My project").expect("a name")), "-p fix it", "silt agy-status /t/s");
        assert_eq!(args[0], "--remote-agent");
        assert_eq!(args[1], "--project=My project");
        assert_eq!(args[2], "--settings");
        let settings: Value = serde_json::from_str(&args[3]).expect("JSON");
        assert_eq!(settings, json!({"statusLine": {"type": "command", "command": "silt agy-status /t/s"}}));
        assert_eq!(args[4], "--prompt-interactive=-p fix it");
        assert_eq!(super::args(&Project::New, "t", "c")[1], "--new-project");
        assert_eq!(super::args(&Project::Default, "t", "c").len(), 4);
        assert!(ProjectName::parse(" ").is_err() && ProjectName::parse("a\nb").is_err());
    }

    #[test]
    fn the_status_command_quotes_only_what_it_must() {
        let command = status_command(Path::new("/usr/bin/silt"), Path::new("/tmp/silt-agy-1/status.jsonl")).expect("plain");
        assert_eq!(command, "/usr/bin/silt agy-status /tmp/silt-agy-1/status.jsonl");
        let spaced = status_command(Path::new("/Users/A B/silt"), Path::new("/t/s")).expect("quoted");
        assert_eq!(spaced, "\"/Users/A B/silt\" agy-status /t/s");
        for bad in ["/a\"b", "/a$b", "/a`b", "/a%b%"] {
            assert!(matches!(status_command(&PathBuf::from(bad), Path::new("/t")), Err(RemoteError::Unquotable(_))), "{bad}");
        }
    }

    #[test]
    fn refuses_an_empty_task() {
        let started = start(Path::new("/"), Path::new("silt"), &Project::Default, " ", Duration::ZERO);
        assert!(matches!(started, Err(RemoteError::Task)));
    }
}
