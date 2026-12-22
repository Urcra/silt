//! Claude Code driven through its stream-json and control messages, as its
//! Agent SDK speaks them (ADR 0236). The protocol follows Anthropic's
//! MIT-licensed `claude-agent-sdk-python`; what Silt makes of each message
//! follows Claude's ACP adapter, so the daemon hears what it heard from it.

mod session;
mod tools;

use std::time::Duration;

use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::mpsc;

use self::session::{Out, Session};
use crate::host::{Command, Event, HostError, Shared, Start};

/// The variables the CLI starts with besides the agent's own: it says when
/// its session works and stops, and why it couldn't start, as a result.
pub(crate) const ENV: [(&str, &str); 2] =
    [("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1"), ("CLAUDE_CODE_STARTUP_FAILURE_RESULTS", "1")];

/// How long a prompt waits on Claude Code to take the modes and settings
/// asked for before it.
const SETTLING: Duration = Duration::from_secs(30);

/// The session with the agent, until it ends or Silt stops it.
pub(crate) async fn serve(shared: Shared, stdin: ChildStdin, stdout: ChildStdout) -> Result<(), HostError> {
    let Shared { start, events, commands } = shared;
    let mut writer = crate::jsonl::Writer::new(stdin);
    let mut reader = crate::jsonl::Reader::new(stdout);
    let (mut session, first) = Session::new(start.cwd.clone(), &start.args, cli());
    let mut receiver: Option<mpsc::UnboundedReceiver<Command>> = None;
    let mut settling: Option<tokio::time::Instant> = None;
    let mut pending = first;
    loop {
        for out in pending.drain(..) {
            match out {
                Out::Send(line) => writer.send(&line).await?,
                Out::Fail(error) => return Err(error),
                Out::Event(event) => {
                    let opened = matches!(event, Event::Ready { .. });
                    if events.send(event).is_err() {
                        return Ok(());
                    }
                    // Commands are read once the session is up, as ACP's are.
                    if opened && receiver.is_none() {
                        receiver = commands.lock().expect("lock").take();
                        if receiver.is_none() {
                            return Ok(());
                        }
                    }
                }
            }
        }
        settling = match (session.holding(), settling) {
            (false, _) => None,
            (true, None) => Some(tokio::time::Instant::now() + SETTLING),
            (true, held) => held,
        };
        tokio::select! {
            line = reader.next() => match line? {
                Some(message) => pending = session.read(&message),
                None => return Ok(()),
            },
            command = next(&mut receiver) => match command {
                None | Some(Command::Stop) => return Ok(()),
                Some(command) => pending = session.command(command),
            },
            () = until(settling) => pending = session.settle(),
        }
    }
}

async fn next(receiver: &mut Option<mpsc::UnboundedReceiver<Command>>) -> Option<Command> {
    match receiver {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

async fn until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// The CLI a sign-in runs, found as the direct driver finds it.
fn cli() -> String {
    std::env::var("SILT_CLAUDE_BIN").ok().filter(|bin| !bin.is_empty()).unwrap_or_else(|| "claude".to_owned())
}

/// The arguments the CLI starts with: stream-json both ways, permissions
/// asked over the control messages, and what Silt gives every Claude Code
/// session it starts, as its adapter's options gave it before.
pub(crate) fn args(start: &Start) -> Vec<String> {
    let mut args: Vec<String> = [
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-prompt-tool=stdio",
        "--include-partial-messages",
        // Its echo of each prompt it takes in says a steer went into the turn.
        "--replay-user-messages",
        "--prompt-suggestions",
        "--setting-sources=user,project,local",
        // Offered as a mode, which the workspace's rules decide on.
        "--allow-dangerously-skip-permissions",
    ]
    .map(str::to_owned)
    .to_vec();
    args.push(match &start.load {
        Some(session) => format!("--resume={session}"),
        None => format!("--session-id={}", uuid::Uuid::new_v4()),
    });
    let servers: serde_json::Map<String, serde_json::Value> = start
        .servers()
        .map(|(name, mcp)| {
            let env: serde_json::Map<String, serde_json::Value> =
                mcp.env.iter().map(|(name, value)| (name.clone(), value.clone().into())).collect();
            let server = serde_json::json!({
                "type": "stdio",
                "command": mcp.command.to_string_lossy(),
                "args": mcp.args,
                "env": env,
            });
            (name.to_owned(), server)
        })
        .collect();
    if !servers.is_empty() {
        args.extend(["--mcp-config".to_owned(), serde_json::json!({"mcpServers": servers}).to_string()]);
    }
    args.push(format!("--disallowedTools={}", crate::CLAUDE_TOOLS_OFF.join(",")));
    if let Some(instructions) = &start.instructions {
        args.push(format!("--append-system-prompt={instructions}"));
    }
    if let Some(settings) = crate::claude_settings(start) {
        args.extend(["--settings".to_owned(), settings.to_string()]);
    }
    args
}

/// Whether the agent's end says it had no session to resume, as Claude Code
/// says of one made on another machine.
pub(crate) fn not_resumed(said: &str) -> bool {
    said.contains("No conversation found with session ID")
}

/// `start` as a new session instead of the one it resumed: the daemon primes
/// it with the thread's conversation, as it does any session not loaded.
pub(crate) fn fresh(mut start: Start) -> Start {
    start.load = None;
    let session = format!("--session-id={}", uuid::Uuid::new_v4());
    for arg in &mut start.args {
        if arg.starts_with("--resume=") {
            arg.clone_from(&session);
        }
    }
    start
}

#[cfg(test)]
mod tests;
