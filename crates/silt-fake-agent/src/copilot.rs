//! GitHub Copilot CLI over ACP as 1.0.126 was recorded, behind
//! `FAKE_ACP_COPILOT`. It names itself Copilot, and sends its session's
//! events (`github.com/copilot/sessionEvent`) of the types a v1
//! `initialize` asked for: a v2 one's capabilities it never reads, as
//! Copilot doesn't. Its prompts:
//!
//! - `Copilot asked` answers with the events and the forms it was asked for.
//! - `Copilot build` runs a command that exits with 3. A steer
//!   (`FAKE_ACP_STEERING=injected`) takes the turn from it: its call is
//!   answered as moved to the background, and a read of the shell gives its
//!   output and exit once it ends.
//! - `Copilot agents` starts the subagents alpha and beta in the
//!   background: each call is answered at once, beta acts first, each one's
//!   calls and words are tagged with its id, and the prompt is answered
//!   once both are done.
//! - `Copilot detached` leaves a shell running and answers. Once the shell
//!   ends, it says so in an event with no exit code, reads it, which gives
//!   its exit, 2, and says how it went, in a turn of its own.

use std::sync::Mutex;
use std::time::Duration;

use agent_client_protocol::v1::schema::{InitializeRequest, PromptResponse, SessionId, SessionNotification, StopReason};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Client, Result, UntypedMessage};
use serde_json::{Value, json};

use crate::steering;

static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static FORMS: Mutex<bool> = Mutex::new(false);

pub(crate) fn on() -> bool {
    std::env::var_os("FAKE_ACP_COPILOT").is_some()
}

/// Keeps what an `initialize` asks for, as v1 names a client's capabilities.
pub(crate) fn asked(initialize: &InitializeRequest) {
    let raw = serde_json::to_value(initialize).unwrap_or_default();
    let events = raw.pointer("/clientCapabilities/_meta/github.com~1copilot/events").and_then(Value::as_array);
    *EVENTS.lock().expect("lock") = events.into_iter().flatten().filter_map(|kind| kind.as_str().map(str::to_owned)).collect();
    *FORMS.lock().expect("lock") = raw.pointer("/clientCapabilities/elicitation/form").is_some();
}

/// Whether `prompt` is one of its own.
pub(crate) fn takes(prompt: &str) -> bool {
    on() && prompt.contains("Copilot ")
}

struct Session<'a> {
    connection: &'a ConnectionTo<Client>,
    id: &'a SessionId,
}

impl Session<'_> {
    fn update(&self, update: Value) -> Result<()> {
        let update = serde_json::from_value(update).map_err(agent_client_protocol::Error::into_internal_error)?;
        self.connection.send_notification(SessionNotification::new(self.id.clone(), update))
    }

    fn say(&self, text: &str, agent: Option<&str>) -> Result<()> {
        let mut update = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}});
        if let Some(agent) = agent {
            update["_meta"] = tagged(agent);
        }
        self.update(update)
    }

    /// Sends a session event, to a client that asked for its type.
    fn event(&self, kind: &str, agent: Option<&str>, data: Value) -> Result<()> {
        if !EVENTS.lock().expect("lock").iter().any(|asked| asked == kind) {
            return Ok(());
        }
        let mut params =
            json!({"sessionId": self.id.to_string(), "type": kind, "timestamp": "2026-12-15T01:53:59.271Z", "data": data});
        if let Some(agent) = agent {
            params["agentId"] = json!(agent);
        }
        self.connection.send_notification(UntypedMessage::new("github.com/copilot/sessionEvent", params)?)
    }

    fn settled(&self) -> Result<()> {
        self.event("assistant.idle", None, json!({}))?;
        self.event("session.idle", None, json!({"mode": "interactive"}))
    }

    /// A shell tool's answer: its words, and what it gives beside them.
    fn shell_answered(&self, call: &str, shell: &str, words: &str, exit: Option<i64>, agent: Option<&str>) -> Result<()> {
        let mut raw = json!({"content": words, "detailedContent": words, "structuredContent": {"shellId": shell}});
        if let Some(code) = exit {
            raw["contents"] =
                json!([{"type": "shell_exit", "shellId": shell, "exitCode": code, "cwd": "/w", "outputPreview": ""}]);
        }
        let mut update = json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": words}}], "rawOutput": raw});
        if let Some(agent) = agent {
            update["_meta"] = tagged(agent);
        }
        self.update(update)
    }
}

fn tagged(agent: &str) -> Value {
    json!({"github.com/copilot": {"agentId": agent}})
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

pub(crate) async fn prompt(
    connection: &ConnectionTo<Client>,
    id: &SessionId,
    prompt: &str,
    responder: Responder<PromptResponse>,
) -> Result<()> {
    let session = Session { connection, id };
    if prompt.contains("Copilot asked") {
        let events = EVENTS.lock().expect("lock").join(", ");
        let forms = *FORMS.lock().expect("lock");
        session.say(&format!("Asked for: {events}; forms: {forms}"), None)?;
        session.settled()?;
        return responder.respond(PromptResponse::new(StopReason::EndTurn));
    }
    if prompt.contains("Copilot build") {
        return build(&session, responder).await;
    }
    if prompt.contains("Copilot agents") {
        return agents(&session, responder).await;
    }
    detached(&session, responder).await
}

async fn build(session: &Session<'_>, responder: Responder<PromptResponse>) -> Result<()> {
    let command = "sleep 3; echo BUILT; exit 3";
    session.update(json!({"sessionUpdate": "tool_call", "toolCallId": "build-1", "title": command, "kind": "execute",
        "status": "pending", "rawInput": {"command": command, "description": "Build", "mode": "sync", "initial_wait": 60}}))?;
    let mut steers = Vec::new();
    let ran = steering::long(|steer| {
        if steers.is_empty() {
            let moved = "<command with shellId: 0 moved to background for a new user message. It is still running. You will be automatically notified when it completes. Read the new message and act on it; use read_bash with shellId 0 if you need this command's output.>";
            session.shell_answered("build-1", "0", moved, None, None)?;
            session.update(json!({"sessionUpdate": "tool_call", "toolCallId": "read-1", "title": "Reading shell output",
                "kind": "read", "status": "pending", "rawInput": {"shellId": "0", "delay": 20}}))?;
        }
        steers.push(steer.to_owned());
        Ok(())
    })
    .await?;
    if matches!(ran, steering::Ran::Killed) {
        session.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "build-1", "status": "failed"}))?;
        return responder.respond(PromptResponse::new(StopReason::Cancelled));
    }
    let exited = "BUILT\n<shellId: 0 completed with exit code 3>";
    session.shell_answered(if steers.is_empty() { "build-1" } else { "read-1" }, "0", exited, Some(3), None)?;
    let heard: String = steers.iter().map(|steer| format!(" Heard while the command ran: {steer}")).collect();
    session.say(&format!("The build exited with 3.{heard}"), None)?;
    session.settled()?;
    responder.respond(PromptResponse::new(StopReason::EndTurn))
}

async fn agents(session: &Session<'_>, responder: Responder<PromptResponse>) -> Result<()> {
    let subagents = [("alpha", "task-alpha", "agent-alpha", "1"), ("beta", "task-beta", "agent-beta", "2")];
    for (name, call, _, _) in subagents {
        session.update(
            json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": format!("Run {name}"), "kind": "other",
            "status": "pending", "rawInput": {"agent_type": "explore", "name": name, "description": format!("Run {name}"),
                "mode": "background", "prompt": format!("Run `echo {name}` and report the output.")}}),
        )?;
    }
    for (name, call, agent, _) in subagents {
        session.event(
            "subagent.started",
            Some(agent),
            json!({"toolCallId": call, "agentName": "explore", "agentDisplayName": name, "executionMode": "background"}),
        )?;
    }
    for (_, call, agent, _) in subagents {
        let words = format!(
            "Agent started in background with agent_id: {agent}. You'll be notified when it completes. Tell the user you're waiting and end your response, or continue unrelated work until notified."
        );
        session.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": words}}]}))?;
    }
    session.say("started", None)?;
    session.event("assistant.idle", None, json!({}))?;
    pause(300).await;
    for (name, _, agent, _) in subagents.iter().rev() {
        let command = format!("echo {name}");
        session.update(json!({"sessionUpdate": "tool_call", "toolCallId": format!("run-{name}"), "title": command,
            "kind": "execute", "status": "pending", "rawInput": {"command": command, "description": "Run it"},
            "_meta": tagged(agent)}))?;
    }
    pause(300).await;
    for (name, call, agent, shell) in subagents {
        let words = format!("{name}\n<shellId: {shell} completed with exit code 0>");
        session.shell_answered(&format!("run-{name}"), shell, &words, Some(0), Some(agent))?;
        session.say(&format!("It printed {name}."), Some(agent))?;
        session.event(
            "subagent.completed",
            Some(agent),
            json!({"toolCallId": call, "agentName": "explore", "agentDisplayName": name}),
        )?;
        session.event(
            "system.notification",
            None,
            json!({"content": "<system_notification>\nAgent has finished processing and is now idle.\n</system_notification>",
                "kind": {"type": "agent_idle", "agentId": agent, "agentType": "explore", "displayName": name}}),
        )?;
        pause(300).await;
    }
    session.say("Both finished: alpha and beta.", None)?;
    session.settled()?;
    responder.respond(PromptResponse::new(StopReason::EndTurn))
}

async fn detached(session: &Session<'_>, responder: Responder<PromptResponse>) -> Result<()> {
    let command = "sleep 1; echo DETACHED; exit 2";
    session.update(json!({"sessionUpdate": "tool_call", "toolCallId": "shell-1", "title": command, "kind": "execute",
        "status": "pending", "rawInput": {"command": command, "description": "Run it detached", "mode": "async", "detach": true}}))?;
    session.shell_answered("shell-1", "0", "<command started in detached background with shellId: 0>", None, None)?;
    session.say("started", None)?;
    session.settled()?;
    responder.respond(PromptResponse::new(StopReason::EndTurn))?;
    pause(1000).await;
    session.event(
        "system.notification",
        None,
        json!({"content": "<system_notification>\nDetached shell \"Run it detached\" (shellId: 0) has completed.\n</system_notification>",
            "kind": {"type": "shell_detached_completed", "shellId": "0", "description": "Run it detached", "startedAt": 1_797_299_628_525.0}}),
    )?;
    session
        .update(json!({"sessionUpdate": "tool_call", "toolCallId": "read-1", "title": "Reading shell output", "kind": "read",
        "status": "pending", "rawInput": {"shellId": "0", "delay": 0}}))?;
    let words = "Output:\nDETACHED\n<detached command with shellId: 0 completed with exit code 2>";
    session.shell_answered("read-1", "0", words, Some(2), None)?;
    pause(300).await;
    session.say("The detached command failed with exit code 2.", None)?;
    session.settled()
}
