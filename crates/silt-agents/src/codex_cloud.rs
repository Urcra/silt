//! Codex Cloud threads, started and steered through the person's own
//! `codex` (ADR 0218). Silt never reads Codex's sign-in.
//!
//! `codex exec --cloud --json` prints the same `ThreadEvent` lines a local
//! `codex exec --json` does. They don't carry the prompt, so the transcript
//! Silt keeps of a thread adds a [`user_message`] line before each turn,
//! and an [`exited`] line when `codex` fails.

use std::fmt;
use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::str::FromStr;

use serde_json::{Value, json};

use crate::Launch;

/// The program, as `SILT_CODEX_BIN` may override it.
const COMMAND: &str = "codex";

/// The type of the line Silt writes with the prompt it sent.
pub const USER_MESSAGE: &str = "silt.user_message";
/// The type of the line Silt writes when `codex` exits with an error.
pub const EXITED: &str = "silt.exited";

/// What Codex says when a thread stops for approval or input.
const WAITING: &str = "waiting for approval or user input";

#[derive(Debug, thiserror::Error)]
pub enum CodexCloudError {
    #[error("could not run codex: {0}")]
    Run(String),
    /// Codex's own reason, such as not being signed in with ChatGPT.
    #[error("codex: {0}")]
    Refused(String),
    #[error("the task is empty")]
    Task,
    #[error(
        "the project's clone has no GitHub origin; Codex Cloud starts from a GitHub repository unless you name a saved environment"
    )]
    NoGitHub,
}

/// A Codex Cloud thread: Codex names it by a UUID, and resuming takes only
/// that, so nothing else from a peer becomes an argument to `codex`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CloudThreadId(uuid::Uuid);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid Codex Cloud thread {0:?}: expected a UUID")]
pub struct ParseCloudThreadError(String);

impl FromStr for CloudThreadId {
    type Err = ParseCloudThreadError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // Only the hyphenated form Codex prints, so one thread has one name.
        if text.len() != 36 {
            return Err(ParseCloudThreadError(text.to_owned()));
        }
        uuid::Uuid::parse_str(text).map(Self).map_err(|_| ParseCloudThreadError(text.to_owned()))
    }
}

impl fmt::Display for CloudThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.hyphenated())
    }
}

impl fmt::Debug for CloudThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CloudThreadId({self})")
    }
}

/// A saved Codex Cloud environment, as `--env` takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentId(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid Codex Cloud environment {0:?}: expected letters, digits, '-' and '_'")]
pub struct ParseEnvironmentError(String);

impl FromStr for EnvironmentId {
    type Err = ParseEnvironmentError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let fits = !text.is_empty()
            && text.len() <= 128
            && !text.starts_with('-')
            && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if fits { Ok(Self(text.to_owned())) } else { Err(ParseEnvironmentError(text.to_owned())) }
    }
}

impl fmt::Display for EnvironmentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether `codex` is there to run, as the daemon finds programs.
pub fn installed() -> bool {
    let program = PathBuf::from(Launch::new(COMMAND).program);
    if program.components().count() > 1 {
        return program.is_file();
    }
    let name = format!("{}{}", program.display(), std::env::consts::EXE_SUFFIX);
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(&name).is_file()))
}

/// The arguments starting a thread: the task goes on stdin as `-`, so
/// whatever it starts with can't be taken for a flag.
pub fn start_args(environment: Option<&EnvironmentId>) -> Vec<String> {
    let mut args = vec!["exec".to_owned(), "--cloud".to_owned()];
    if let Some(environment) = environment {
        args.extend(["--env".to_owned(), environment.to_string()]);
    }
    args.extend(["--json".to_owned(), "-".to_owned()]);
    args
}

/// The arguments sending a follow-up: no `--model` or `--env`, which Codex
/// refuses on a resume, as the thread keeps its own.
pub fn resume_args(thread: &CloudThreadId) -> Vec<String> {
    ["exec", "--cloud", "--json", "resume", &thread.to_string(), "-"].map(str::to_owned).to_vec()
}

/// Whether `origin` is a GitHub repository, which is all Codex maps to a
/// project without a saved environment.
pub fn is_github_origin(origin: &str) -> bool {
    let origin = origin.trim();
    // A URL, or git's `[user@]host:path`; anything else is a local path.
    let host = match origin.split_once("://") {
        Some((_, rest)) => rest.split('/').next().unwrap_or_default(),
        None => match origin.split_once(':') {
            Some((host, _)) if !host.contains('/') => host,
            _ => return false,
        },
    };
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split(':').next().unwrap_or_default();
    host.eq_ignore_ascii_case("github.com") || host.eq_ignore_ascii_case("ssh.github.com")
}

/// The thread a `thread.started` line names.
pub fn thread_started(line: &str) -> Option<CloudThreadId> {
    let value: Value = serde_json::from_str(line).ok()?;
    if value.get("type")?.as_str()? != "thread.started" {
        return None;
    }
    value.get("thread_id")?.as_str()?.parse().ok()
}

/// The line Silt writes with the prompt it sent.
pub fn user_message(text: &str) -> String {
    json!({ "type": USER_MESSAGE, "text": text }).to_string()
}

/// The line Silt writes when `codex` exits with an error.
pub fn exited(error: &str, thread: &CloudThreadId) -> String {
    json!({ "type": EXITED, "error": error, "thread": thread.to_string() }).to_string()
}

/// What `codex` said on stderr, as one reason: its `Error: ` lines, else
/// its last line.
pub fn reason(stderr: &str) -> String {
    let errors: Vec<&str> =
        stderr.lines().filter_map(|line| line.trim().strip_prefix("Error: ")).filter(|line| !line.is_empty()).collect();
    if !errors.is_empty() {
        return errors.join("; ");
    }
    stderr.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or("codex exited without saying why").to_owned()
}

/// What a notice of Silt's says of how a turn ended, with how to go on when
/// the thread waits for the person.
pub fn stopped_notice(error: &str, thread: Option<&str>) -> String {
    if error.contains(WAITING) {
        let resume = thread.map_or_else(|| "codex resume --cloud".to_owned(), |thread| format!("codex resume --cloud {thread}"));
        return format!("Codex Cloud is waiting for approval or input. Open it in an interactive client to continue: {resume}");
    }
    format!("Codex Cloud stopped: {error}")
}

/// A `codex exec --cloud --json` running: its thread, and the lines it
/// prints until its turn ends.
pub struct Running {
    pub thread: CloudThreadId,
    /// `thread.started`, and whatever came before it.
    pub first: Vec<String>,
    child: Child,
    stdout: BufReader<ChildStdout>,
    stderr: std::thread::JoinHandle<String>,
}

impl Running {
    /// The next line it prints; none once it stops printing.
    pub fn next_line(&mut self) -> Option<String> {
        next_line(&mut self.stdout)
    }

    /// Waits for it to exit: its reason when it failed.
    pub fn finish(mut self) -> Result<(), String> {
        let status = self.child.wait().map_err(|error| error.to_string())?;
        let stderr = self.stderr.join().unwrap_or_default();
        if status.success() { Ok(()) } else { Err(reason(&stderr)) }
    }

    /// Ends it, as when the daemon stops: the thread runs on in the cloud.
    pub fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn next_line(stdout: &mut BufReader<ChildStdout>) -> Option<String> {
    let mut line = String::new();
    loop {
        line.clear();
        match stdout.read_line(&mut line) {
            Ok(0) | Err(_) => return None,
            Ok(_) if line.trim().is_empty() => {}
            Ok(_) => return Some(line.trim_end().to_owned()),
        }
    }
}

/// Starts a thread for the clone at `cwd` with `task`, waiting until Codex
/// names it. A failure before then is Codex's reason.
pub fn start(cwd: &Path, task: &str, environment: Option<&EnvironmentId>) -> Result<Running, CodexCloudError> {
    if task.trim().is_empty() {
        return Err(CodexCloudError::Task);
    }
    run(cwd, &start_args(environment), task)
}

/// Sends `message` to `thread` as its next turn, waiting until Codex has
/// taken it up.
pub fn resume(cwd: &Path, thread: &CloudThreadId, message: &str) -> Result<Running, CodexCloudError> {
    if message.trim().is_empty() {
        return Err(CodexCloudError::Task);
    }
    run(cwd, &resume_args(thread), message)
}

fn run(cwd: &Path, args: &[String], prompt: &str) -> Result<Running, CodexCloudError> {
    run_program(&Launch::new(COMMAND).program, cwd, args, prompt)
}

fn run_program(program: &std::ffi::OsStr, cwd: &Path, args: &[String], prompt: &str) -> Result<Running, CodexCloudError> {
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| CodexCloudError::Run(error.to_string()))?;
    if let Some(mut stdin) = child.stdin.take() {
        // Codex may refuse before it reads the prompt, as when it isn't signed
        // in; its reason then comes from its exit, not this write.
        match stdin.write_all(prompt.as_bytes()) {
            Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
                return Err(CodexCloudError::Run(error.to_string()));
            }
            _ => {}
        }
    }
    let mut stderr = child.stderr.take().ok_or_else(|| CodexCloudError::Run("no stderr".into()))?;
    let stderr = std::thread::spawn(move || {
        let mut said = String::new();
        let _ = stderr.read_to_string(&mut said);
        said
    });
    let mut stdout = BufReader::new(child.stdout.take().ok_or_else(|| CodexCloudError::Run("no stdout".into()))?);
    let mut first = Vec::new();
    while let Some(line) = next_line(&mut stdout) {
        let started = thread_started(&line);
        first.push(line);
        if let Some(thread) = started {
            return Ok(Running { thread, first, child, stdout, stderr });
        }
    }
    let status = child.wait().map_err(|error| CodexCloudError::Run(error.to_string()))?;
    let said = stderr.join().unwrap_or_default();
    Err(CodexCloudError::Refused(if status.success() && said.trim().is_empty() {
        "codex named no thread".to_owned()
    } else {
        reason(&said)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

    #[test]
    fn a_thread_is_a_uuid_and_nothing_else() {
        let thread: CloudThreadId = THREAD.parse().expect("a thread");
        assert_eq!(thread.to_string(), THREAD);
        for text in ["", "-p", "session_01ABC", "0199a21381c078008aa1bbab2a035a53", &format!("{THREAD} --model x"), "../x"] {
            assert!(text.parse::<CloudThreadId>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn an_environment_is_one_word_that_isn_t_a_flag() {
        assert_eq!("env_abc-1".parse::<EnvironmentId>().map(|id| id.to_string()), Ok("env_abc-1".into()));
        for text in ["", "--model", "a b", "a/b", "a;b"] {
            assert!(text.parse::<EnvironmentId>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn the_task_and_message_go_on_stdin() {
        assert_eq!(start_args(None), ["exec", "--cloud", "--json", "-"]);
        let environment = "env_1".parse().expect("an environment");
        assert_eq!(start_args(Some(&environment)), ["exec", "--cloud", "--env", "env_1", "--json", "-"]);
        let thread = THREAD.parse().expect("a thread");
        assert_eq!(resume_args(&thread), ["exec", "--cloud", "--json", "resume", THREAD, "-"]);
    }

    #[test]
    fn only_github_origins_map_to_a_project() {
        for origin in [
            "https://github.com/Urcra/silt",
            "https://github.com/Urcra/silt.git",
            "git@github.com:Urcra/silt.git",
            "ssh://git@ssh.github.com:443/Urcra/silt.git",
            "https://token@GitHub.com/a/b",
        ] {
            assert!(is_github_origin(origin), "{origin}");
        }
        for origin in
            ["https://gitlab.com/a/b", "/srv/git/silt", "github.com/a/b", "git@github.com.evil:a/b", "https://github.com.evil/a"]
        {
            assert!(!is_github_origin(origin), "{origin}");
        }
    }

    #[test]
    fn names_the_thread_codex_started() {
        let line = format!(r#"{{"type":"thread.started","thread_id":"{THREAD}"}}"#);
        assert_eq!(thread_started(&line).map(|thread| thread.to_string()), Some(THREAD.to_owned()));
        assert_eq!(thread_started(r#"{"type":"thread.started","thread_id":"-p"}"#), None);
        assert_eq!(thread_started(r#"{"type":"turn.started"}"#), None);
    }

    /// A codex that refuses before reading its prompt still gives its own
    /// reason, not the broken pipe the prompt met.
    #[cfg(unix)]
    #[test]
    fn a_refusal_before_the_prompt_is_read_says_codex_s_reason() {
        let args = ["-c".to_owned(), "echo 'Error: Sign in with ChatGPT and reopen Codex to use Cloud.' >&2; exit 1".to_owned()];
        let prompt = "x".repeat(1 << 20);
        let refused = run_program(std::ffi::OsStr::new("sh"), Path::new("."), &args, &prompt);
        assert!(
            matches!(&refused, Err(CodexCloudError::Refused(reason)) if reason == "Sign in with ChatGPT and reopen Codex to use Cloud."),
            "{:?}",
            refused.err()
        );
    }

    #[test]
    fn says_codex_s_reason_and_how_to_go_on() {
        assert_eq!(
            reason("warning: x\nError: Sign in with ChatGPT and reopen Codex to use Cloud.\n"),
            "Sign in with ChatGPT and reopen Codex to use Cloud."
        );
        assert_eq!(reason("something broke\n\n"), "something broke");
        let waiting =
            format!("Cloud thread {THREAD} is waiting for approval or user input. Open it in an interactive client to continue.");
        assert!(stopped_notice(&waiting, Some(THREAD)).ends_with(&format!("codex resume --cloud {THREAD}")));
        assert_eq!(stopped_notice("usage limit reached", None), "Codex Cloud stopped: usage limit reached");
    }
}
