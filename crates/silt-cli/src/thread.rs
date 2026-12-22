//! Scriptable thread control over the daemon socket (ADR 0220):
//! `silt thread new`, `prompt`, `status`, and `settle`.

use std::io::{self, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use serde_json::json;
use silt_daemon::client::{self, ClientError};
use silt_daemon::paths;
use silt_daemon::protocol::{BusEvent, Mine, Preset, Request, StartOptions, StateChange, ThreadPromptReply, ThreadStatusView};
use silt_proto::{AgentState, StartErrorKind, Visibility, classify_start_error};

use crate::CliError;
use crate::commands;

pub(crate) const EXIT_UNKNOWN_OR_MISSING_AGENT: u8 = 10;
pub(crate) const EXIT_SIGN_IN_REQUIRED: u8 = 11;
pub(crate) const EXIT_PLAN_LIMIT: u8 = 12;
pub(crate) const EXIT_POLICY_OR_SANDBOX: u8 = 13;
pub(crate) const EXIT_PROCESS_FAILED: u8 = 14;
pub(crate) const EXIT_THREAD_SETTLED: u8 = 15;
pub(crate) const EXIT_TIMEOUT: u8 = 124;

/// A CLI failure with an explicit process exit code, so scripts can act on
/// specific failure modes without parsing prose (ADR 0220).
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(crate) struct CodedError {
    pub(crate) code: u8,
    pub(crate) silent: bool,
    pub(crate) message: String,
}

fn coded(code: u8, message: impl Into<String>, silent: bool) -> Exn<CliError> {
    let message = message.into();
    Exn::new(CodedError { code, silent, message: message.clone() }).raise(CliError(message))
}

pub(crate) fn exit_code_for_start(kind: StartErrorKind) -> u8 {
    match kind {
        StartErrorKind::UnknownAgent | StartErrorKind::NotInstalled => EXIT_UNKNOWN_OR_MISSING_AGENT,
        StartErrorKind::SignInRequired => EXIT_SIGN_IN_REQUIRED,
        StartErrorKind::PlanLimit => EXIT_PLAN_LIMIT,
        StartErrorKind::WorkspaceRefused | StartErrorKind::SandboxFailed => EXIT_POLICY_OR_SANDBOX,
        StartErrorKind::StartTimeout => EXIT_TIMEOUT,
        StartErrorKind::ProcessFailed => EXIT_PROCESS_FAILED,
    }
}

pub(crate) fn parse_setting(text: &str) -> Result<(String, String), String> {
    let (key, value) = text.split_once('=').ok_or_else(|| format!("{text:?} is not <key>=<value>"))?;
    let key = key.trim();
    if key.is_empty() {
        return Err(format!("{text:?} has an empty setting key"));
    }
    Ok((key.to_owned(), value.to_owned()))
}

pub(crate) fn parse_preset(text: &str) -> Result<Preset, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "ask" | "ask-before-commands" | "ask_before_commands" => Ok(Preset::AskBeforeCommands),
        "ask-all" | "ask-for-everything" | "ask_for_everything" => Ok(Preset::AskForEverything),
        "auto" => Ok(Preset::Auto),
        "plan" => Ok(Preset::Plan),
        "full" | "full-access" | "full_access" => Ok(Preset::FullAccess),
        other => Err(format!("unknown preset {other:?}; expected ask, ask-all, auto, plan, or full")),
    }
}

pub(crate) fn parse_visibility(text: &str) -> Result<Visibility, String> {
    match text.trim() {
        "private" => Ok(Visibility::Private),
        "org" => Ok(Visibility::Org),
        other => Err(format!("unknown visibility {other:?}; expected private or org")),
    }
}

pub(crate) fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("duration cannot be empty".into());
    }
    let (digits, unit) = if let Some(n) = text.strip_suffix("ms") {
        (n, 1u64)
    } else if let Some(n) = text.strip_suffix('s') {
        (n, 1_000)
    } else if let Some(n) = text.strip_suffix('m') {
        (n, 60_000)
    } else if let Some(n) = text.strip_suffix('h') {
        (n, 3_600_000)
    } else {
        (text, 1_000)
    };
    let amount: u64 = digits.parse().map_err(|_| format!("invalid duration {text:?}; try e.g. 30s, 2m, 500ms"))?;
    Ok(Duration::from_millis(amount.saturating_mul(unit)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaitTarget {
    Active,
    Idle,
    Working,
    Waiting,
    Stopped,
    Settled,
    Terminal,
}

impl WaitTarget {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "idle" => Ok(Self::Idle),
            "working" => Ok(Self::Working),
            "waiting" => Ok(Self::Waiting),
            "stopped" => Ok(Self::Stopped),
            "settled" => Ok(Self::Settled),
            "terminal" => Ok(Self::Terminal),
            other => Err(format!(
                "unknown wait state {other:?}; expected active, idle, working, waiting, stopped, settled, or terminal"
            )),
        }
    }

    pub(crate) fn matches(self, status: &ThreadStatusView) -> bool {
        match self {
            Self::Active => matches!(status.state, AgentState::Working | AgentState::Idle),
            Self::Idle => status.state == AgentState::Idle,
            Self::Working => status.state == AgentState::Working,
            Self::Waiting => status.waiting_on_owner,
            Self::Stopped => status.state == AgentState::Stopped,
            Self::Settled => status.settled,
            Self::Terminal => {
                status.settled
                    || status.waiting_on_owner
                    || matches!(status.state, AgentState::Idle | AgentState::Error | AgentState::Stopped)
            }
        }
    }
}

pub(crate) struct NewThread {
    pub(crate) clone: Option<PathBuf>,
    pub(crate) chat: bool,
    pub(crate) agent: String,
    pub(crate) settings: Vec<(String, String)>,
    pub(crate) mode: Option<String>,
    pub(crate) preset: Option<Preset>,
    pub(crate) here: bool,
    pub(crate) base: Option<String>,
    pub(crate) visibility: Option<Visibility>,
    pub(crate) workspace: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) labels: Vec<(String, String)>,
    pub(crate) prompt: Option<String>,
    pub(crate) prompt_file: Option<PathBuf>,
    pub(crate) plan: bool,
    pub(crate) print_id: bool,
    pub(crate) json: bool,
    pub(crate) start_timeout: Duration,
    pub(crate) no_wait: bool,
}

pub(crate) fn new(args: NewThread) -> Result<(), Exn<CliError>> {
    let prompt = read_text(args.prompt, args.prompt_file)?;
    let clone = if args.chat {
        None
    } else {
        Some(match args.clone {
            Some(path) => path,
            None => std::env::current_dir().or_raise(|| CliError("cannot read the current directory".into()))?,
        })
    };
    commands::ensure_daemon()?;
    let options = StartOptions {
        base: args.base,
        here: args.here,
        mode: args.mode,
        settings: args.settings,
        preset: args.preset,
        visibility: args.visibility,
        prompt,
        plan: args.plan,
        chat: args.chat,
        workspace: args.workspace,
        title: args.title,
        labels: args.labels,
        ..StartOptions::default()
    };
    let request = Request::AcpStart { thread: None, clone, agent: args.agent, options: Box::new(options) };
    let thread_id: String = match commands::call(&request) {
        Ok(id) => id,
        Err(error) => {
            let message = crate::explain(&error);
            let kind = classify_start_error(&message, false);
            return fail_start(None, kind, message, args.json);
        }
    };

    if args.no_wait {
        return print_started(&thread_id, None, args.print_id, args.json);
    }

    let status = wait_until_started(&thread_id, args.start_timeout)?;
    if let Some(kind) = status.start_error {
        let message = status.error.clone().unwrap_or_else(|| format!("agent failed to start ({kind})"));
        return fail_start(Some(&thread_id), kind, message, args.json);
    }
    if status.state == AgentState::Error || status.state == AgentState::Stopped {
        let message = status.error.clone().unwrap_or_else(|| "agent stopped before becoming ready".to_owned());
        let kind = classify_start_error(&message, false);
        return fail_start(Some(&thread_id), kind, message, args.json);
    }
    if status.state == AgentState::Starting {
        let message = format!("agent did not become ready within {:?}", args.start_timeout);
        return fail_start(Some(&thread_id), StartErrorKind::StartTimeout, message, args.json);
    }

    print_started(&thread_id, Some(&status), args.print_id, args.json)
}

fn fail_start(thread: Option<&str>, kind: StartErrorKind, message: String, as_json: bool) -> Result<(), Exn<CliError>> {
    if as_json {
        println!(
            "{}",
            json!({
                "ok": false,
                "thread": thread,
                "code": kind.as_str(),
                "error": message,
            })
        );
        return Err(coded(exit_code_for_start(kind), message, true));
    }
    Err(coded(exit_code_for_start(kind), format!("{} ({})", message, kind.as_str()), false))
}

fn print_started(thread_id: &str, status: Option<&ThreadStatusView>, print_id: bool, as_json: bool) -> Result<(), Exn<CliError>> {
    if as_json {
        println!(
            "{}",
            json!({
                "ok": true,
                "thread": thread_id,
                "status": status,
            })
        );
    } else if print_id {
        println!("{thread_id}");
    } else if let Some(status) = status {
        let agent = status.agent.as_deref().unwrap_or("agent");
        println!("{thread_id}  {agent}  {}", status.state);
    } else {
        println!("{thread_id}");
    }
    Ok(())
}

fn wait_until_started(thread_id: &str, timeout: Duration) -> Result<ThreadStatusView, Exn<CliError>> {
    let (mut events, _topics) = client::events(&paths::socket_path(), vec![format!("thread:{thread_id}"), "threads".to_owned()])
        .or_raise(|| CliError("could not subscribe to daemon events".into()))?;
    let deadline = Instant::now() + timeout;
    loop {
        let status: ThreadStatusView = commands::call(&Request::ThreadStatus { thread: thread_id.to_owned() })?;
        if status.state != AgentState::Starting || status.start_error.is_some() {
            return Ok(status);
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(status);
        };
        match events.recv_timeout(remaining) {
            Ok(Some(event)) => {
                if relevant_for(&event, thread_id) {
                    continue;
                }
            }
            Ok(None) => return Err(commands::fail("lost connection to the Silt daemon")),
            Err(ClientError::TimedOut) => return Ok(status),
            Err(error) => return Err(commands::fail(error.to_string())),
        }
    }
}

pub(crate) struct PromptThread {
    pub(crate) thread: String,
    pub(crate) text: Option<String>,
    pub(crate) file: Option<PathBuf>,
    pub(crate) steer: bool,
    pub(crate) plan: bool,
    pub(crate) unsettle: bool,
    pub(crate) agent: Option<String>,
    pub(crate) json: bool,
}

pub(crate) fn prompt(args: PromptThread) -> Result<(), Exn<CliError>> {
    let text = read_text(args.text, args.file)?.ok_or_else(|| commands::fail("give --text or --file"))?;
    commands::ensure_daemon()?;
    let request = Request::ThreadPrompt {
        thread: args.thread.clone(),
        text,
        steer: args.steer,
        plan: args.plan,
        unsettle: args.unsettle,
        agent: args.agent,
    };
    match commands::call::<ThreadPromptReply>(&request) {
        Ok(reply) => {
            if args.json {
                println!("{}", serde_json::to_string(&reply).unwrap_or_default());
            } else {
                println!("{}  {}", reply.thread, reply.delivery);
            }
            Ok(())
        }
        Err(error) => {
            let message = crate::explain(&error);
            if message.contains("thread_settled:") {
                let clean = message.split("thread_settled:").nth(1).map(str::trim).unwrap_or(&message).to_owned();
                if args.json {
                    println!(
                        "{}",
                        json!({
                            "ok": false,
                            "thread": args.thread,
                            "code": "thread_settled",
                            "error": clean,
                        })
                    );
                    return Err(coded(EXIT_THREAD_SETTLED, clean, true));
                }
                return Err(coded(EXIT_THREAD_SETTLED, clean, false));
            }
            if args.json {
                println!(
                    "{}",
                    json!({
                        "ok": false,
                        "thread": args.thread,
                        "error": message,
                    })
                );
                return Err(coded(1, message, true));
            }
            Err(error)
        }
    }
}

pub(crate) fn status(
    thread: String,
    as_json: bool,
    wait_until: Option<WaitTarget>,
    timeout: Duration,
) -> Result<(), Exn<CliError>> {
    commands::ensure_daemon()?;
    let initial: ThreadStatusView = commands::call(&Request::ThreadStatus { thread: thread.clone() })?;
    let canonical = initial.thread.clone();
    let final_status = match wait_until {
        None => initial,
        Some(target) if target.matches(&initial) => initial,
        Some(target) => {
            let (mut events, _topics) =
                client::events(&paths::socket_path(), vec![format!("thread:{canonical}"), "threads".to_owned()])
                    .or_raise(|| CliError("could not subscribe to daemon events".into()))?;
            let deadline = Instant::now() + timeout;
            loop {
                let current: ThreadStatusView = commands::call(&Request::ThreadStatus { thread: canonical.clone() })?;
                if target.matches(&current) {
                    break current;
                }
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    if as_json {
                        println!("{}", serde_json::to_string(&current).unwrap_or_default());
                        return Err(coded(EXIT_TIMEOUT, "timed out waiting for thread state", true));
                    }
                    return Err(coded(
                        EXIT_TIMEOUT,
                        format!("timed out after {:?} waiting for thread {} (currently {})", timeout, canonical, current.state),
                        false,
                    ));
                };
                match events.recv_timeout(remaining) {
                    Ok(Some(event)) => {
                        if relevant_for(&event, &canonical) {
                            continue;
                        }
                    }
                    Ok(None) => return Err(commands::fail("lost connection to the Silt daemon")),
                    Err(ClientError::TimedOut) => {
                        let current: ThreadStatusView = commands::call(&Request::ThreadStatus { thread: canonical.clone() })?;
                        if target.matches(&current) {
                            break current;
                        }
                        if as_json {
                            println!("{}", serde_json::to_string(&current).unwrap_or_default());
                            return Err(coded(EXIT_TIMEOUT, "timed out waiting for thread state", true));
                        }
                        return Err(coded(
                            EXIT_TIMEOUT,
                            format!(
                                "timed out after {:?} waiting for thread {} (currently {})",
                                timeout, canonical, current.state
                            ),
                            false,
                        ));
                    }
                    Err(error) => return Err(commands::fail(error.to_string())),
                }
            }
        }
    };

    if as_json {
        println!("{}", serde_json::to_string(&final_status).unwrap_or_default());
    } else {
        let agent = final_status.agent.as_deref().unwrap_or("-");
        let mut flags = Vec::new();
        if final_status.waiting_on_owner {
            flags.push("waiting_on_owner");
        }
        if final_status.settled {
            flags.push("settled");
        }
        if final_status.queued > 0 {
            flags.push("queued");
        }
        let extra = if flags.is_empty() { String::new() } else { format!("  [{}]", flags.join(", ")) };
        println!("{}  {}  {}{}", final_status.thread, agent, final_status.state, extra);
        if let Some(error) = &final_status.error {
            println!("error: {error}");
        }
    }
    Ok(())
}

pub(crate) fn settle(thread: String, unsettle: bool, as_json: bool) -> Result<(), Exn<CliError>> {
    commands::ensure_daemon()?;
    let settled = !unsettle;
    let mine: Mine = commands::call(&Request::ThreadState {
        thread: thread.clone(),
        change: StateChange { pinned: None, snooze: None, settled: Some(settled), seen: false, reviewed_turn: None },
    })?;
    if as_json {
        println!("{}", json!({ "thread": thread, "settled": mine.settled }));
    } else if mine.settled {
        println!("thread {thread} settled");
    } else {
        println!("thread {thread} unsettled");
    }
    Ok(())
}

pub(crate) fn label(thread: String, set: Vec<(String, String)>, remove: Vec<String>, as_json: bool) -> Result<(), Exn<CliError>> {
    if set.is_empty() && remove.is_empty() {
        return Err(commands::fail("give at least one <key>=<value> label or --remove <key>"));
    }
    commands::ensure_daemon()?;
    let labels: std::collections::BTreeMap<String, String> =
        commands::call(&Request::ThreadLabel { thread: thread.clone(), set, remove })?;
    if as_json {
        println!("{}", json!({ "thread": thread, "labels": labels }));
    } else if labels.is_empty() {
        println!("{thread}  (no labels)");
    } else {
        let pairs: Vec<String> = labels.iter().map(|(k, v)| format!("{k}={v}")).collect();
        println!("{thread}  {}", pairs.join(" "));
    }
    Ok(())
}

fn read_text(text: Option<String>, file: Option<PathBuf>) -> Result<Option<String>, Exn<CliError>> {
    if text.is_some() && file.is_some() {
        return Err(commands::fail("give either text or a file, not both"));
    }
    if let Some(text) = text {
        return Ok(Some(text));
    }
    let Some(path) = file else {
        return Ok(None);
    };
    if path.as_os_str() == "-" {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf).or_raise(|| CliError("could not read prompt from stdin".into()))?;
        Ok(Some(buf))
    } else {
        let content = std::fs::read_to_string(&path).or_raise(|| CliError(format!("could not read {}", path.display())))?;
        Ok(Some(content))
    }
}

fn relevant_for(event: &BusEvent, thread_id: &str) -> bool {
    match event {
        BusEvent::Agent { thread, .. } | BusEvent::Thread { thread, .. } | BusEvent::Queue { thread } => thread == thread_id,
        BusEvent::Threads | BusEvent::Approvals | BusEvent::Lagged => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_parse_units() {
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("2m").unwrap(), Duration::from_secs(120));
        assert_eq!(parse_duration("1h").unwrap(), Duration::from_secs(3600));
        assert_eq!(parse_duration("45").unwrap(), Duration::from_secs(45));
        assert!(parse_duration("").is_err());
    }

    #[test]
    fn wait_targets_match_expected_states() {
        let base = ThreadStatusView {
            run: None,
            model: None,
            context: None,
            thread: "t".into(),
            running: true,
            agent: Some("Claude".into()),
            agent_id: Some("claude-acp".into()),
            state: AgentState::Working,
            waiting_on_owner: false,
            start_error: None,
            error: None,
            queued: 0,
            settled: false,
        };
        assert!(WaitTarget::Active.matches(&base));
        assert!(WaitTarget::Working.matches(&base));
        assert!(!WaitTarget::Idle.matches(&base));
        assert!(!WaitTarget::Terminal.matches(&base));

        let idle = ThreadStatusView { state: AgentState::Idle, ..base.clone() };
        assert!(WaitTarget::Active.matches(&idle));
        assert!(WaitTarget::Idle.matches(&idle));
        assert!(WaitTarget::Terminal.matches(&idle));

        let settled = ThreadStatusView { settled: true, ..base };
        assert!(WaitTarget::Settled.matches(&settled));
        assert!(WaitTarget::Terminal.matches(&settled));
    }
}
