//! What GitHub Copilot CLI says beside ACP v1 (checked against 1.0.126):
//! its session's own events, sent as `github.com/copilot/sessionEvent`
//! notifications to a client whose `initialize` asks for them by type, and
//! the structured result of its shell tools.

use agent_client_protocol::v1::schema::{InitializeRequest, InitializeResponse};
use serde_json::{Value, json};

pub(crate) const EVENTS_METHOD: &str = "github.com/copilot/sessionEvent";
const KEY: &str = "github.com/copilot";

/// The session events Silt asks for: when a subagent starts and ends, the
/// notice that a shell left running ended, and when the session has
/// nothing left under way.
const EVENTS: [&str; 5] = ["subagent.started", "subagent.completed", "subagent.failed", "system.notification", "session.idle"];

pub(crate) fn is_copilot(init: &InitializeResponse) -> bool {
    init.agent_info.as_ref().is_some_and(|info| info.name == "Copilot")
}

/// Silt's v1 `initialize` with Copilot's events asked for. Copilot answers
/// Silt's v2 `initialize` in v1 having read none of its capabilities, which
/// v2 names otherwise, and takes them from a second `initialize`.
pub(crate) fn initialize() -> Result<InitializeRequest, serde_json::Error> {
    let mut request = crate::v1::initialize()?;
    request.client_capabilities.meta = json!({ KEY: { "events": EVENTS } }).as_object().cloned();
    Ok(request)
}

/// What a session event tells of work left running beside the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionEvent {
    /// The subagent `agent` runs, for the tool call `call`: started by it,
    /// or woken again by a message.
    SubagentStarted { agent: String, call: String },
    /// The subagent the tool call `call` started went idle, as `status`.
    SubagentEnded { call: String, status: &'static str },
    /// The subagent `agent` went idle after a run a message woke it for,
    /// which no other event ends.
    SubagentIdle { agent: String },
    /// The shell `shell` ended; a detached one's notice has no exit code.
    ShellEnded { shell: String, code: Option<i64> },
    /// Nothing is under way in the session, attached work included.
    Idle,
}

/// The event a `github.com/copilot/sessionEvent` notification is, of those
/// Silt follows.
pub(crate) fn session_event(params: &Value) -> Option<SessionEvent> {
    let data = params.get("data")?;
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    match params.get("type")?.as_str()? {
        // A subagent's events carry its id; the session's own don't.
        "session.idle" => params.get("agentId").is_none().then_some(SessionEvent::Idle),
        "subagent.started" => {
            Some(SessionEvent::SubagentStarted { agent: text(params, "agentId")?, call: text(data, "toolCallId")? })
        }
        "subagent.completed" => {
            let cancelled = data.get("cancelled").and_then(Value::as_bool) == Some(true);
            let status = if cancelled { "stopped" } else { "completed" };
            Some(SessionEvent::SubagentEnded { call: text(data, "toolCallId")?, status })
        }
        "subagent.failed" => Some(SessionEvent::SubagentEnded { call: text(data, "toolCallId")?, status: "failed" }),
        "system.notification" => {
            let kind = data.get("kind")?;
            match kind.get("type")?.as_str()? {
                "shell_completed" | "shell_detached_completed" => Some(SessionEvent::ShellEnded {
                    shell: text(kind, "shellId")?,
                    code: kind.get("exitCode").and_then(Value::as_i64),
                }),
                "agent_idle" => Some(SessionEvent::SubagentIdle { agent: text(kind, "agentId")? }),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The shell a tool's raw result says exited, and its exit code:
/// `contents: [{"type": "shell_exit", "shellId": "0", "exitCode": 0}]`.
pub(crate) fn shell_exit(raw_output: Option<&Value>) -> Option<(String, Option<i64>)> {
    let exit = raw_output?
        .get("contents")?
        .as_array()?
        .iter()
        .find(|content| content.get("type").and_then(Value::as_str) == Some("shell_exit"))?;
    Some((exit.get("shellId")?.as_str()?.to_owned(), exit.get("exitCode").and_then(Value::as_i64)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_initialize_asks_for_copilot_s_events_as_v1_names_capabilities() {
        let sent = serde_json::to_value(initialize().expect("a request")).expect("json");
        assert_eq!(sent["protocolVersion"], 1);
        assert_eq!(sent["clientCapabilities"]["_meta"]["github.com/copilot"]["events"], json!(EVENTS));
        assert!(sent["clientCapabilities"]["elicitation"]["form"].is_object(), "{sent}");
    }

    /// As Copilot 1.0.126 sent them, cut to what is read.
    #[test]
    fn session_events_tell_of_subagents_and_shells() {
        let started = json!({"sessionId": "s", "type": "subagent.started", "agentId": "960d1d26", "data": {
            "toolCallId": "toolu_alpha", "agentName": "explore", "agentDisplayName": "alpha", "executionMode": "background"}});
        assert_eq!(
            session_event(&started),
            Some(SessionEvent::SubagentStarted { agent: "960d1d26".into(), call: "toolu_alpha".into() })
        );
        let completed = json!({"sessionId": "s", "type": "subagent.completed", "agentId": "960d1d26", "data": {
            "toolCallId": "toolu_alpha", "agentName": "explore", "totalToolCalls": 1}});
        assert_eq!(
            session_event(&completed),
            Some(SessionEvent::SubagentEnded { call: "toolu_alpha".into(), status: "completed" })
        );
        let failed =
            json!({"type": "subagent.failed", "agentId": "960d1d26", "data": {"toolCallId": "toolu_alpha", "error": "x"}});
        assert_eq!(session_event(&failed), Some(SessionEvent::SubagentEnded { call: "toolu_alpha".into(), status: "failed" }));
        let detached = json!({"type": "system.notification", "data": {
            "content": "<system_notification>\nDetached shell \"Run\" (shellId: 0) has completed.\n</system_notification>",
            "kind": {"type": "shell_detached_completed", "shellId": "0", "description": "Run", "startedAt": 1797299628525.0}}});
        assert_eq!(session_event(&detached), Some(SessionEvent::ShellEnded { shell: "0".into(), code: None }));
        let attached = json!({"type": "system.notification", "data": {
            "kind": {"type": "shell_completed", "shellId": "1", "exitCode": 2, "description": "Run"}}});
        assert_eq!(session_event(&attached), Some(SessionEvent::ShellEnded { shell: "1".into(), code: Some(2) }));
        let idle = json!({"type": "system.notification", "data": {"kind": {"type": "agent_idle", "agentId": "960d1d26"}}});
        assert_eq!(session_event(&idle), Some(SessionEvent::SubagentIdle { agent: "960d1d26".into() }));
        assert_eq!(session_event(&json!({"type": "assistant.turn_start", "data": {"turnId": "0"}})), None);
        let settled = json!({"sessionId": "s", "type": "session.idle", "data": {"mode": "interactive"}});
        assert_eq!(session_event(&settled), Some(SessionEvent::Idle));
    }

    #[test]
    fn a_shell_tool_s_raw_result_names_the_shell_that_exited() {
        let read = json!({"content": "DONE\n<shellId: 0 completed with exit code 3>", "contents": [
            {"type": "shell_exit", "shellId": "0", "exitCode": 3, "cwd": "/w", "outputPreview": "DONE\n"}],
            "structuredContent": {"shellId": "0"}});
        assert_eq!(shell_exit(Some(&read)), Some(("0".into(), Some(3))));
        let started =
            json!({"content": "<command started in background with shellId: 1>", "structuredContent": {"shellId": "1"}});
        assert_eq!(shell_exit(Some(&started)), None);
        assert_eq!(shell_exit(None), None);
    }
}
