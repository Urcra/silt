//! The session driven against a stand-in for `codex app-server` that
//! answers as Codex 0.179.0 did.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream, Lines};
use tokio::sync::mpsc;

use super::*;
use crate::host::Update;

/// The stand-in: what the driver writes, and where Codex's lines go.
struct Codex {
    written: Lines<BufReader<DuplexStream>>,
    says: mpsc::UnboundedSender<Result<Option<Value>, HostError>>,
}

impl Codex {
    /// The next line the driver wrote.
    async fn heard(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.written.next_line()).await.expect("in time");
        serde_json::from_str(&line.expect("read").expect("a line")).expect("json")
    }

    /// The next request, which must be `method`; its id.
    async fn asked(&mut self, method: &str) -> (Value, Value) {
        let request = self.heard().await;
        assert_eq!(request["method"], method, "{request}");
        (request["id"].clone(), request["params"].clone())
    }

    fn say(&self, message: Value) {
        self.says.send(Ok(Some(message))).expect("the driver listens");
    }

    async fn answer(&mut self, method: &str, result: Value) -> Value {
        let (id, params) = self.asked(method).await;
        self.say(json!({"id": id, "result": result}));
        params
    }
}

fn start() -> Start {
    Start {
        program: "/opt/codex/bin/codex".into(),
        args: vec!["app-server".into()],
        env: Vec::new(),
        cwd: "/work".into(),
        mcp: Some(crate::McpStart {
            command: "/bin/silt".into(),
            args: vec!["mcp".into()],
            env: vec![("SILT_HOME".into(), "/data".into())],
        }),
        computer: None,
        servers: Vec::new(),
        load: None,
        sign_in_first: None,
        memory: None,
        instructions: None,
        deny_read: Vec::new(),
        driver: crate::Driver::CodexAppServer,
    }
}

async fn next(events: &mut mpsc::UnboundedReceiver<Event>) -> Event {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.expect("in time").expect("an event");
        if !matches!(event, Event::Milestone(_)) {
            return event;
        }
    }
}

/// A session up to its `Ready`, with what it asked Codex to start.
async fn opened() -> (Codex, mpsc::UnboundedSender<Command>, mpsc::UnboundedReceiver<Event>, Event, Value) {
    let home = tempfile::tempdir().expect("a home");
    std::fs::write(home.path().join("models_cache.json"), include_str!("../../tests/codex-app/models-cache.json"))
        .expect("write");
    let (driver, codex) = tokio::io::duplex(1 << 16);
    let (says, incoming) = mpsc::unbounded_channel();
    let (events, received) = mpsc::unbounded_channel();
    let (commands, commanded) = mpsc::unbounded_channel();
    let shared = Shared { start: start(), events, commands: Arc::new(Mutex::new(Some(commanded))) };
    tokio::spawn(session(shared, Writer::new(driver), incoming));
    let mut codex = Codex { written: BufReader::new(codex).lines(), says };
    let mut received = received;
    let init = codex.answer("initialize", json!({"userAgent": "codex", "codexHome": home.path()})).await;
    assert_eq!(init["clientInfo"]["name"], "silt");
    assert_eq!(codex.heard().await, json!({"method": "initialized"}));
    codex.answer("account/read", json!({"account": {"type": "chatgpt"}, "requiresOpenaiAuth": true})).await;
    let listed: Value = serde_json::from_str(include_str!("../../tests/codex-app/model-list.json")).expect("json");
    codex.answer("model/list", listed).await;
    codex
        .answer(
            "collaborationMode/list",
            json!({"data": [{"name": "Plan", "mode": "plan"}, {"name": "Default", "mode": "default"}]}),
        )
        .await;
    let thread =
        codex.answer("thread/start", json!({"thread": {"id": "t1"}, "model": "gpt-6.3-astra", "reasoningEffort": "low"})).await;
    let ready = next(&mut received).await;
    (codex, commands, received, ready, thread)
}

#[tokio::test]
async fn a_thread_opens_with_silts_servers_and_codexs_settings() {
    let (_codex, _commands, _events, ready, thread) = opened().await;
    assert_eq!(
        thread["config"]["mcp_servers.silt"],
        json!({"command": "/bin/silt", "args": ["mcp"], "env": {"SILT_HOME": "/data"}})
    );
    assert_eq!((&thread["approvalsReviewer"], &thread["sandbox"]), (&json!("auto_review"), &json!("workspace-write")));
    let Event::Ready { session, loaded, modes, settings, reports_work, steers, .. } = ready else { panic!("{ready:?}") };
    assert_eq!((session.as_str(), loaded, reports_work, steers), ("t1", false, true, true));
    assert_eq!(modes.map(|modes| modes.current), Some("agent".to_owned()));
    let ids: Vec<&str> = settings.iter().map(|setting| setting.id.as_str()).collect();
    assert_eq!(ids, ["mode", "model", "reasoning_effort", "context_window", "collaboration_mode"]);
    assert_eq!(settings[3].current, "272000", "the model's default, from Codex's models cache");
}

#[tokio::test]
async fn a_prompt_runs_a_turn_whose_permission_and_steer_go_back_to_codex() {
    let (mut codex, commands, mut events, _ready, _thread) = opened().await;
    commands.send(Command::SetSetting { id: "model".into(), value: "gpt-6.2-sol".into() }).expect("sent");
    assert!(matches!(next(&mut events).await, Event::Settings(settings) if settings[1].current == "gpt-6.2-sol"));
    commands.send(Command::Prompt { text: "make hello.txt".into(), attachments: Vec::new() }).expect("sent");
    let turn = codex.answer("turn/start", json!({"turn": {"id": "u1", "status": "inProgress"}})).await;
    assert_eq!(turn["input"], json!([{"type": "text", "text": "make hello.txt", "text_elements": []}]));
    assert_eq!(turn["model"], "gpt-6.2-sol", "the setting goes with the turn");
    assert!(matches!(next(&mut events).await, Event::Working));

    codex.say(json!({"method": "turn/started", "params": {"threadId": "t1", "turn": {"id": "u1"}}}));
    let change = json!({"type": "fileChange", "id": "exec-1", "status": "inProgress",
        "changes": [{"path": "/work/hello.txt", "kind": {"type": "add"}, "diff": "hi\n"}]});
    codex.say(json!({"method": "item/started", "params": {"threadId": "t1", "turnId": "u1", "item": change}}));
    let approval: Value = serde_json::from_str(include_str!("../../tests/codex-app/file-change-approval.json")).expect("json");
    codex.say(json!({"method": "item/fileChange/requestApproval", "id": 0, "params": approval}));
    assert!(
        matches!(next(&mut events).await, Event::Update(Update::ToolCall { id, title, .. }) if id == "exec-1" && title == "Write hello.txt")
    );
    let Event::Permission(permission) = next(&mut events).await else { panic!("a permission") };
    assert_eq!((permission.tool_call_id.as_str(), permission.title.as_str()), ("exec-1", "Write hello.txt"));
    commands.send(Command::Answer { id: permission.id, option: Some("allow_once".into()) }).expect("sent");
    assert_eq!(codex.heard().await, json!({"id": 0, "result": {"decision": "accept"}}));

    commands.send(Command::Steer("and say done".into())).expect("sent");
    let steer = codex.answer("turn/steer", json!({"turnId": "u1"})).await;
    assert_eq!(steer["expectedTurnId"], "u1");
    assert!(matches!(next(&mut events).await, Event::Steered { outcome: crate::Steered::Injected, .. }));

    let mut done = change;
    done["status"] = json!("completed");
    codex.say(json!({"method": "item/completed", "params": {"threadId": "t1", "turnId": "u1", "item": done}}));
    codex.say(json!({"method": "turn/completed", "params": {"threadId": "t1", "turn": {"id": "u1", "status": "completed"}}}));
    assert!(
        matches!(next(&mut events).await, Event::Update(Update::ToolUpdate { status: Some(status), .. }) if status == "completed")
    );
    assert!(matches!(next(&mut events).await, Event::TurnEnded { reason: StopReason::EndTurn }));

    // No turn runs: the steer is the daemon's to send as a prompt.
    commands.send(Command::Steer("later".into())).expect("sent");
    assert!(matches!(next(&mut events).await, Event::Steered { outcome: crate::Steered::PromptRequired, .. }));
}

#[tokio::test]
async fn a_new_context_window_resumes_the_thread_with_it_before_the_next_turn() {
    let (mut codex, commands, mut events, _ready, _thread) = opened().await;
    commands.send(Command::SetSetting { id: "context_window".into(), value: "872000".into() }).expect("sent");
    assert!(matches!(next(&mut events).await, Event::Settings(settings) if settings[3].current == "872000"));
    commands.send(Command::Prompt { text: "hi".into(), attachments: Vec::new() }).expect("sent");
    codex.answer("thread/unsubscribe", json!({"status": "unsubscribed"})).await;
    codex.answer("thread/loaded/list", json!({"data": ["t1"]})).await;
    codex.answer("thread/loaded/list", json!({"data": []})).await;
    let resumed = codex.answer("thread/resume", json!({"thread": {"id": "t1"}})).await;
    assert_eq!((&resumed["threadId"], &resumed["config"]["model_context_window"]), (&json!("t1"), &json!(872_000)));
    codex.answer("turn/start", json!({"turn": {"id": "u1"}})).await;
    assert!(matches!(next(&mut events).await, Event::Working));

    // Once applied, the next turn goes straight on.
    codex.say(json!({"method": "turn/completed", "params": {"threadId": "t1", "turn": {"id": "u1", "status": "interrupted"}}}));
    assert!(matches!(next(&mut events).await, Event::TurnEnded { reason: StopReason::Cancelled }));
    commands.send(Command::Prompt { text: "again".into(), attachments: Vec::new() }).expect("sent");
    codex.asked("turn/start").await;
}

#[tokio::test]
async fn a_cancel_ends_the_command_its_turn_left_running_and_an_interrupt_keeps_it() {
    let (mut codex, commands, mut events, _ready, _thread) = opened().await;
    let command = |id: &str, process: &str| {
        json!({"type": "commandExecution", "id": id, "command": "/bin/bash -lc 'sleep 90'", "cwd": "/work",
            "processId": process, "status": "inProgress", "commandActions": [], "aggregatedOutput": null})
    };
    for (turn, cancels) in [("u1", true), ("u2", false)] {
        commands.send(Command::Prompt { text: "sleep".into(), attachments: Vec::new() }).expect("sent");
        codex.answer("turn/start", json!({"turn": {"id": turn}})).await;
        assert!(matches!(next(&mut events).await, Event::Working));
        let (item, process) = if cancels { ("exec-1", "6912") } else { ("exec-2", "7001") };
        codex
            .say(json!({"method": "item/started", "params": {"threadId": "t1", "turnId": turn, "item": command(item, process)}}));
        assert!(matches!(next(&mut events).await, Event::Update(Update::ToolCall { .. })));

        commands.send(if cancels { Command::Cancel } else { Command::Interrupt }).expect("sent");
        let (id, _) = codex.asked("turn/interrupt").await;
        codex.say(
            json!({"method": "turn/completed", "params": {"threadId": "t1", "turn": {"id": turn, "status": "interrupted"}}}),
        );
        codex.say(json!({"id": id, "result": {}}));
        let Event::Update(Update::ToolUpdate { status, task, .. }) = next(&mut events).await else { panic!("the command's end") };
        assert!(matches!(next(&mut events).await, Event::TurnEnded { reason: StopReason::Cancelled }));
        if cancels {
            assert_eq!((status.as_deref(), task), (Some("failed"), None), "stopped, not in the background");
            let listed = json!({"data": [{"itemId": "exec-1", "processId": "6912", "command": "sleep 90", "cwd": "/work"}]});
            codex.answer("thread/backgroundTerminals/list", listed).await;
            let ended = codex.answer("thread/backgroundTerminals/terminate", json!({"terminated": true})).await;
            assert_eq!(ended, json!({"threadId": "t1", "processId": "6912"}));
        } else {
            assert_eq!(task.map(|news| (news.kind, news.status)), Some((Some("background".to_owned()), "running".to_owned())));
        }
    }
    // The interrupt ended nothing: the next request is the next turn.
    commands.send(Command::Prompt { text: "again".into(), attachments: Vec::new() }).expect("sent");
    codex.asked("turn/start").await;
}
