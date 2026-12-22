//! Claude Code's direct driver behind `silt_acp::start`, against a stand-in
//! CLI that answers with Claude Code's own recorded stream-json.

#![cfg(unix)]

use std::time::Duration;

use silt_acp::{Command, Driver, Event, Start, StopReason, Update, start};
use tokio::sync::mpsc;

async fn next(events: &mut mpsc::UnboundedReceiver<Event>) -> Event {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the agent answers")
            .expect("events keep coming");
        if !matches!(event, Event::Milestone(_) | Event::Commands(_)) {
            return event;
        }
    }
}

#[tokio::test]
async fn a_prompt_runs_a_turn_through_claude_code_s_stream_json() {
    let dir = tempfile::tempdir().expect("temp dir");
    let initialize: serde_json::Value =
        serde_json::from_str(include_str!("../src/claude_stream/fixtures/initialize.json")).expect("json");
    std::fs::write(dir.path().join("initialize.jsonl"), format!("{initialize}\n")).expect("write");
    std::fs::write(dir.path().join("turn.jsonl"), include_str!("../src/claude_stream/fixtures/tool.jsonl")).expect("write");
    // Answers `initialize`, then the prompt with the recorded turn, saying
    // whether it was asked for its session's state; then waits for its stdin to close.
    let script = r#"read -r initialize; cat initialize.jsonl
read -r prompt; [ "$CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS" = 1 ] && cat turn.jsonl
cat > /dev/null"#;
    let stand_in = Start {
        program: "sh".into(),
        args: vec!["-c".into(), script.into(), "claude".into(), "--session-id=0e6ac7ea-bc8d-4ae9-9615-13fb1fd6d498".into()],
        env: vec![("PATH".into(), std::env::var("PATH").unwrap_or_default())],
        cwd: dir.path().to_path_buf(),
        mcp: None,
        computer: None,
        servers: Vec::new(),
        load: None,
        sign_in_first: None,
        memory: None,
        instructions: None,
        deny_read: Vec::new(),
        driver: Driver::ClaudeStreamJson,
    };
    let (sender, mut events) = mpsc::unbounded_channel();
    let agent = start(stand_in, sender);
    let Event::Ready { session, loaded, reports_work, steers, .. } = next(&mut events).await else { panic!("ready first") };
    assert_eq!((session.as_str(), loaded, reports_work, steers), ("0e6ac7ea-bc8d-4ae9-9615-13fb1fd6d498", false, true, true));
    agent.send(Command::Prompt { text: "Run cat a.txt".into(), attachments: Vec::new() });
    assert!(matches!(next(&mut events).await, Event::Working));
    let mut said = Vec::new();
    loop {
        match next(&mut events).await {
            Event::TurnEnded { reason } => {
                assert_eq!(reason, StopReason::EndTurn);
                break;
            }
            event => said.push(event),
        }
    }
    assert!(said.iter().any(|event| matches!(event, Event::Update(Update::ToolCall { title, .. }) if title == "cat a.txt")));
    assert!(said.iter().any(|event| matches!(event, Event::Update(Update::AgentText(text)) if text == "hello")));
    assert!(said.iter().any(|event| matches!(event, Event::TurnUsage { .. })));
    agent.send(Command::Stop);
    loop {
        if matches!(next(&mut events).await, Event::Exited) {
            break;
        }
    }
}
