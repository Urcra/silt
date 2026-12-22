//! The driver's translation, read from Claude Code 2.1.346's own stream-json,
//! recorded from `claude --input-format stream-json --output-format
//! stream-json --verbose` with the flags `args` gives.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::session::{Out, Session};
use crate::host::{Command, Event, McpStart, Start, StopReason, TaskNews, Update};

const SESSION: &str = "0e6ac7ea-bc8d-4ae9-9615-13fb1fd6d498";

fn lines(fixture: &str) -> Vec<Value> {
    fixture.lines().map(|line| serde_json::from_str(line).expect("a JSON line")).collect()
}

/// A session up, as Claude Code answered `initialize`.
fn session() -> Session {
    let args = vec![format!("--session-id={SESSION}")];
    let (mut session, first) = Session::new(PathBuf::from("/tmp/claude-rec-repo"), &args, "claude".to_owned());
    let [Out::Send(initialize)] = &first[..] else { panic!("initialize first: {first:?}") };
    assert_eq!(initialize["request"]["subtype"], "initialize");
    let answer: Value = serde_json::from_str(include_str!("fixtures/initialize.json")).expect("json");
    let ready = events(session.read(&answer));
    assert!(matches!(&ready[..], [Event::Milestone(_), Event::Ready { .. }, Event::Commands(_)]), "{ready:?}");
    session
}

fn events(out: Vec<Out>) -> Vec<Event> {
    out.into_iter()
        .filter_map(|out| match out {
            Out::Event(event) => Some(event),
            _ => None,
        })
        .collect()
}

fn sent(out: &[Out]) -> Vec<Value> {
    out.iter()
        .filter_map(|out| match out {
            Out::Send(line) => Some(line.clone()),
            _ => None,
        })
        .collect()
}

/// What reading all of `fixture` comes out as.
fn read_all(session: &mut Session, fixture: &str) -> Vec<Event> {
    lines(fixture).iter().flat_map(|line| events(session.read(line))).collect()
}

fn prompt(session: &mut Session, text: &str) -> Vec<Out> {
    session.command(Command::Prompt { text: text.to_owned(), attachments: Vec::new() })
}

fn updates(events: &[Event]) -> Vec<&Update> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Update(update) => Some(update),
            _ => None,
        })
        .collect()
}

#[test]
fn a_session_offers_the_adapter_s_modes_and_settings_and_changes_them_over_control_messages() {
    let args = vec![format!("--resume={SESSION}")];
    let (mut session, _) = Session::new(PathBuf::from("/c"), &args, "claude".to_owned());
    let answer: Value = serde_json::from_str(include_str!("fixtures/initialize.json")).expect("json");
    let ready = events(session.read(&answer));
    let Some(Event::Ready { session: id, loaded, modes, settings, reports_work, steers, .. }) = ready.get(1) else {
        panic!("ready: {ready:?}")
    };
    assert_eq!((id.as_str(), *loaded, *reports_work, *steers), (SESSION, true, true, true));
    let modes = modes.as_ref().expect("modes");
    let ids: Vec<&str> = modes.available.iter().map(|mode| mode.id.as_str()).collect();
    assert_eq!(ids, ["default", "acceptEdits", "plan", "auto", "bypassPermissions"]);
    assert_eq!(modes.current, "default");
    let kinds: Vec<(&str, Option<&str>)> =
        settings.iter().map(|setting| (setting.id.as_str(), setting.category.as_deref())).collect();
    assert_eq!(kinds, [("mode", Some("mode")), ("model", Some("model")), ("effort", Some("thought_level"))]);
    let models: Vec<&str> = settings[1].choices.iter().map(|choice| choice.id.as_str()).collect();
    assert_eq!(models, ["default", "opus", "fable", "sonnet", "haiku"]);
    let Some(Event::Commands(commands)) = ready.get(2) else { panic!("commands: {ready:?}") };
    let names: Vec<&str> = commands.iter().map(|command| command.name.as_str()).collect();
    assert_eq!(names, ["compact", "engineering:code-review", "context", "mcp"], "`clear` is left out, as the adapter does");

    let asked = sent(&session.command(Command::SetMode("plan".into())));
    assert_eq!(asked[0]["request"], json!({"subtype": "set_permission_mode", "mode": "plan"}));
    // A prompt waits for the mode to be taken.
    assert!(sent(&prompt(&mut session, "plan it")).is_empty());
    let request = asked[0]["request_id"].clone();
    let taken = session.read(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": request, "response": {"mode": "plan"}}}));
    assert_eq!(sent(&taken)[0]["type"], "user", "the prompt goes once the mode is taken");
    assert!(matches!(&events(taken)[..], [Event::ModeChanged(mode), Event::Settings(_)] if mode == "plan"));

    let asked = sent(&session.command(Command::SetSetting { id: "model".into(), value: "haiku".into() }));
    assert_eq!(asked[0]["request"], json!({"subtype": "set_model", "model": "haiku"}));
    let asked = sent(&session.command(Command::SetSetting { id: "effort".into(), value: "default".into() }));
    assert_eq!(asked[0]["request"], json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": null}}));
    let refused = events(session.command(Command::SetSetting { id: "model".into(), value: "gpt".into() }));
    assert!(matches!(&refused[..], [Event::Refused(_)]));
}

/// A custom command, `/compact` and `/context`, run one after another, as
/// Claude Code runs them over stream-json: each is Claude Code's to run.
#[test]
fn slash_commands_run_as_claude_code_s_own() {
    let mut session = session();
    // Its `init` says which commands work only in its own terminal.
    let init = json!({"type": "system", "subtype": "init", "terminal_slash_commands": ["context"]});
    let listed = events(session.read(&init));
    let Some(Event::Commands(commands)) = listed.last() else { panic!("listed again: {listed:?}") };
    let names: Vec<&str> = commands.iter().map(|command| command.name.as_str()).collect();
    assert_eq!(names, ["compact", "engineering:code-review", "mcp"]);

    let mcp = sent(&prompt(&mut session, "/mcp:silt:design-system tokens"));
    assert_eq!(
        mcp[0]["message"]["content"][0]["text"], "/silt:design-system (MCP) tokens",
        "an MCP prompt by the name Claude Code gives it"
    );
    let sent = sent(&prompt(&mut session, "/hello Ada"));
    assert_eq!(sent[0]["message"]["content"][0]["text"], "/hello Ada", "Claude Code runs it, not Silt");

    let said = read_all(&mut session, include_str!("fixtures/slash.jsonl"));
    let text: String = updates(&said)
        .into_iter()
        .filter_map(|update| match update {
            Update::AgentText(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        text, "HELLO Ada## Context Usage\n\n**Model:** claude-haiku-5-5  \n**Tokens:** 27.1k / 1m (3%)",
        "the command's answer and /context's output, not the compaction's summary"
    );
    let ended = said.iter().filter(|event| matches!(event, Event::TurnEnded { reason: StopReason::EndTurn })).count();
    assert_eq!(ended, 3);
    let contexts: Vec<u64> = said
        .iter()
        .filter_map(|event| match event {
            Event::Context { used, .. } => Some(*used),
            _ => None,
        })
        .collect();
    assert_eq!(
        contexts,
        [32_555, 32_555, 10_068, 10_068, 10_068],
        "/hello's request and its turn's end, the compaction's and its turn's, then /context's, whose synthetic message used none"
    );
}

/// The context is told as each of the agent's own requests starts, not
/// only as the turn ends, as Claude's adapter told it after each request;
/// a subagent's requests aren't the session's context. Recorded from a turn
/// of three requests that left a subagent in the background, and the turn
/// its end woke.
#[test]
fn the_context_is_told_as_each_of_the_agent_s_requests_starts() {
    let args = vec![format!("--session-id={SESSION}")];
    let (mut session, _) = Session::new(PathBuf::from("/tmp/claude-ctx-repo"), &args, "claude".to_owned());
    let answer: Value = serde_json::from_str(include_str!("fixtures/initialize.json")).expect("json");
    let opened = session.read(&answer);
    let asked = sent(&opened);
    let window = asked.iter().find(|line| line["request"]["subtype"] == "get_context_usage").expect("the window asked for");
    // Claude Code answers it without a request to the model.
    let told = events(session.read(&json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": window["request_id"],
        "response": {"model": "claude-haiku-5-5", "totalTokens": 27_417, "rawMaxTokens": 1_000_000},
    }})));
    assert!(told.is_empty(), "nothing to tell before a request: {told:?}");
    prompt(&mut session, "Run echo one, then an Agent");
    let said = read_all(&mut session, include_str!("fixtures/context.jsonl"));
    let contexts: Vec<(u64, u64)> = said
        .iter()
        .filter_map(|event| match event {
            Event::Context { used, size, .. } => Some((*used, *size)),
            _ => None,
        })
        .collect();
    assert_eq!(
        contexts,
        [
            (32_039, 1_000_000),
            (32_143, 1_000_000),
            (32_664, 1_000_000),
            // The turn's end tells it again; the subagent's 19,072 and 22,524 aren't told.
            (32_664, 1_000_000),
            (33_412, 1_000_000),
            (33_412, 1_000_000),
        ],
        "each request's prompt once, as Claude Code's /context counts it"
    );
    let first_text = said.iter().position(|event| matches!(event, Event::Update(_))).expect("updates");
    let first_context = said.iter().position(|event| matches!(event, Event::Context { .. })).expect("context");
    assert!(first_context < first_text, "told as the request starts");
}

#[test]
fn a_tool_call_is_announced_once_with_its_input_and_ends_with_its_output() {
    let mut session = session();
    let asked = prompt(&mut session, "Run cat a.txt");
    assert!(matches!(&events(asked)[..], [Event::Working, Event::Milestone(_)]));
    let said = read_all(&mut session, include_str!("fixtures/tool.jsonl"));
    let updates = updates(&said);
    let [
        Update::ToolCall { id, title, kind, input, .. },
        Update::ToolUpdate { id: ended, status, output, .. },
        Update::AgentText(text),
    ] = &updates[..]
    else {
        panic!("one call, its end and the answer: {updates:#?}")
    };
    assert_eq!((title.as_str(), kind.as_str()), ("cat a.txt", "execute"));
    assert_eq!(input.as_ref().map(|input| &input["command"]), Some(&json!("cat a.txt")));
    assert_eq!(id, ended);
    assert_eq!((status.as_deref(), output.as_deref()), (Some("completed"), Some("hello")));
    assert_eq!(text, "hello", "streamed, and not said again by the whole message");
    let end = &said[said.len() - 3..];
    assert!(
        matches!(end, [
            Event::TurnUsage { output: 102, cache_read: 45_519, by_model, .. },
            Event::Context { used: 32_158, size: 1_000_000, .. },
            Event::TurnEnded { reason: StopReason::EndTurn },
        ] if by_model[0].model == "claude-haiku-5-5"),
        "{end:#?}"
    );
}

#[test]
fn a_subagent_s_work_is_recorded_inside_the_call_that_started_it() {
    let mut session = session();
    prompt(&mut session, "Use the Agent tool");
    let said = read_all(&mut session, include_str!("fixtures/subagent.jsonl"));
    let parent = "toolu_01DexUiyJ7tRMnKjX5cUWWU1";
    let updates = updates(&said);
    assert!(
        matches!(updates[0], Update::ToolCall { id, title, kind, .. } if id == parent && title == "List directory files" && kind == "think")
    );
    let news = |status: &str| Update::ToolUpdate {
        id: parent.into(),
        status: None,
        output: None,
        title: None,
        input: None,
        task: Some(Box::new(TaskNews {
            id: Some("ae267aeec7413531f".into()),
            kind: Some("subagent".into()),
            status: status.into(),
        })),
        images: Vec::new(),
    };
    assert_eq!(updates[1], &news("running"));
    let inside: Vec<&Update> = updates
        .iter()
        .filter_map(|update| match update {
            Update::Within { parent: of, update } if of == parent => Some(&**update),
            _ => None,
        })
        .collect();
    assert!(matches!(inside[0], Update::ToolCall { title, .. } if title == "ls"), "{inside:#?}");
    assert!(matches!(inside[1], Update::ToolUpdate { output: Some(output), .. } if output == "a.txt\nb.txt"));
    assert!(matches!(inside[2], Update::AgentText(text) if text.contains("a.txt")));
    assert!(updates.contains(&&news("completed")));
    let reported = updates.iter().find_map(|update| match update {
        Update::ToolUpdate { id, status: Some(status), output, .. } if id == parent => Some((status.as_str(), output.as_deref())),
        _ => None,
    });
    assert_eq!(
        reported,
        Some(("completed", Some("The `ls` command listed two files: `a.txt` and `b.txt`."))),
        "the subagent's report, without the frame Claude Code puts around it"
    );
    assert!(matches!(said.last(), Some(Event::TurnEnded { reason: StopReason::EndTurn })));
}

#[test]
fn a_permission_is_asked_of_the_person_and_answered_with_claude_code_s_own_suggestions() {
    let mut session = session();
    prompt(&mut session, "Write b.txt");
    let fixture = lines(include_str!("fixtures/permission.jsonl"));
    let at = fixture.iter().position(|line| line["type"] == "control_request").expect("a can_use_tool");
    let before: Vec<Event> = fixture[..=at].iter().flat_map(|line| events(session.read(line))).collect();
    let Some(Event::Permission(permission)) = before.last() else { panic!("asked: {before:#?}") };
    assert_eq!(permission.title, "Write b.txt");
    assert_eq!(permission.tool_kind.as_deref(), Some("edit"));
    assert_eq!(permission.tool_call_id, "toolu_01AjncLU4817bUQPq4gFLksF");
    assert_eq!(permission.locations, [Path::new("/tmp/claude-rec-repo/b.txt")]);
    let kinds: Vec<&str> = permission.option_kinds.iter().map(|(_, kind)| kind.as_str()).collect();
    assert_eq!(kinds, ["allow_once", "allow_always", "reject_once"]);

    let answer = sent(&session.command(Command::Answer { id: permission.id, option: Some("allow_always".into()) }));
    assert_eq!(
        answer,
        [json!({"type": "control_response", "response": {
            "subtype": "success",
            "request_id": fixture[at]["request_id"],
            "response": {
                "behavior": "allow",
                "updatedInput": {"file_path": "/tmp/claude-rec-repo/b.txt", "content": "x\n"},
                "updatedPermissions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}],
            },
        }})]
    );
    let after: Vec<Event> = fixture[at + 1..].iter().flat_map(|line| events(session.read(line))).collect();
    assert!(matches!(updates(&after)[0], Update::ToolUpdate { status: Some(status), .. } if status == "completed"));
}

#[test]
fn a_steer_goes_into_the_turn_and_is_told_once_claude_code_takes_it_in() {
    let mut session = session();
    prompt(&mut session, "Run sleep 6");
    let fixture = include_str!("fixtures/steer.jsonl");
    let mut said = read_all(&mut session, &fixture.lines().take(13).collect::<Vec<_>>().join("\n"));
    let steer = sent(&session.command(Command::Steer("Also end your reply with the word BANANA.".into())));
    let uuid = steer[0]["uuid"].as_str().expect("an id").to_owned();
    let rest = fixture.lines().skip(13).collect::<Vec<_>>().join("\n").replace("3962da75-3401-44bf-99e5-0febf2b0d596", &uuid);
    said.extend(read_all(&mut session, &rest));
    let steered: Vec<&Event> = said.iter().filter(|event| matches!(event, Event::Steered { .. })).collect();
    assert!(
        matches!(steered[..], [Event::Steered { text, outcome: crate::Steered::Injected }] if text.ends_with("BANANA.")),
        "{steered:?}"
    );
    let ended: Vec<&Event> = said.iter().filter(|event| matches!(event, Event::TurnEnded { .. })).collect();
    assert_eq!(ended.len(), 1, "the steer joined the turn");
    let answer: String = updates(&said)
        .into_iter()
        .filter_map(|update| match update {
            Update::AgentText(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answer, "ok\n\nBANANA");
}

/// Claude Code takes a steer in only at the turn's next request. A turn of
/// text alone has none, so Claude Code runs the steer as a turn of its own
/// right after, which is what's told. Recorded from a story asked for with
/// no tools, steered as it was written.
#[test]
fn a_steer_the_turn_ended_before_starts_a_turn_of_its_own() {
    let mut session = session();
    prompt(&mut session, "Write a story");
    let fixture = include_str!("fixtures/steer_after.jsonl");
    let mut said = read_all(&mut session, &fixture.lines().take(6).collect::<Vec<_>>().join("\n"));
    let steer = sent(&session.command(Command::Steer("End the story with the word BANANA.".into())));
    let uuid = steer[0]["uuid"].as_str().expect("an id").to_owned();
    let rest = fixture.lines().skip(6).collect::<Vec<_>>().join("\n").replace("5deb1b62-d59e-45ae-8d07-fe13c26b3682", &uuid);
    said.extend(read_all(&mut session, &rest));
    let told: Vec<&Event> =
        said.iter().filter(|event| matches!(event, Event::Steered { .. } | Event::TurnEnded { .. } | Event::Working)).collect();
    assert!(
        matches!(
            told[..],
            [
                Event::TurnEnded { .. },
                Event::Steered { outcome: crate::Steered::StartedNewTurn, .. },
                Event::Working,
                Event::TurnEnded { .. },
            ]
        ),
        "{told:?}"
    );
}

/// Claude Code holds a prompt that starts with `/` until the turn ends,
/// however long, and sent to run at once, a command such as `/compact` or
/// a custom one ends the work: the daemon sends it as the next prompt.
#[test]
fn a_command_steer_is_the_next_prompt() {
    let mut session = session();
    prompt(&mut session, "Run sleep 4 three times");
    for text in ["/hello Ada", "  /compact", "/goals"] {
        let out = session.command(Command::Steer(text.into()));
        assert!(sent(&out).is_empty(), "not sent to Claude Code: {out:?}");
        assert!(
            matches!(&events(out)[..], [Event::Steered { text: said, outcome: crate::Steered::PromptRequired }] if said == text),
            "{text}"
        );
    }
}

/// `/goal` is set at once and the work goes on toward it. Sent to run at
/// once, Claude Code ends the request it came into and goes on: that
/// request's end isn't the turn's. Recorded from three `sleep 4` calls,
/// steered after the first.
#[test]
fn a_goal_steer_is_set_at_once_and_the_turn_goes_on() {
    let mut session = session();
    prompt(&mut session, "Run sleep 4 three times");
    let fixture = include_str!("fixtures/goal.jsonl");
    let mut said = read_all(&mut session, &fixture.lines().take(10).collect::<Vec<_>>().join("\n"));
    let steer = sent(&session.command(Command::Steer("/goal the file a.txt says hi".into())));
    assert_eq!(steer[0]["priority"], "now");
    let uuid = steer[0]["uuid"].as_str().expect("an id").to_owned();
    let rest = fixture.lines().skip(10).collect::<Vec<_>>().join("\n").replace("c2a79d37-b47c-4761-90b1-e319967416b6", &uuid);
    said.extend(read_all(&mut session, &rest));
    let told: Vec<&Event> =
        said.iter().filter(|event| matches!(event, Event::Steered { .. } | Event::TurnEnded { .. } | Event::Working)).collect();
    assert!(
        matches!(
            told[..],
            [Event::Steered { outcome: crate::Steered::Injected, .. }, Event::TurnEnded { reason: StopReason::EndTurn }]
        ),
        "one turn, the goal in it: {told:?}"
    );
    let calls = updates(&said).iter().filter(|update| matches!(update, Update::ToolCall { .. })).count();
    assert_eq!(calls, 4, "the first sleep, the goal's check and the two sleeps left");
}

#[test]
fn a_cancel_interrupts_the_turn_and_stops_what_runs_beside_it() {
    let mut session = session();
    prompt(&mut session, "Run sleep 40");
    let fixture = lines(include_str!("fixtures/interrupt.jsonl"));
    let started = fixture.iter().position(|line| line["subtype"] == "task_started").expect("a task");
    for line in &fixture[..=started] {
        session.read(line);
    }
    let asked = sent(&session.command(Command::Cancel));
    let subtypes: Vec<&Value> = asked.iter().map(|line| &line["request"]["subtype"]).collect();
    assert_eq!(subtypes, ["interrupt", "stop_task"]);
    assert_eq!(asked[1]["request"]["task_id"], "b8z7b3gsm");
    let said: Vec<Event> = fixture[started + 1..].iter().flat_map(|line| events(session.read(line))).collect();
    assert!(matches!(said.last(), Some(Event::TurnEnded { reason: StopReason::Cancelled })), "{said:#?}");
    assert!(matches!(updates(&said)[0], Update::ToolUpdate { status: Some(status), .. } if status == "failed"));
}

#[test]
fn a_session_signed_out_asks_for_a_sign_in_with_claude_code_s_own_cli() {
    let mut session = session();
    prompt(&mut session, "hi");
    let said = read_all(&mut session, include_str!("fixtures/signed_out.jsonl"));
    assert!(updates(&said).is_empty(), "Claude Code's 'Not logged in' isn't its answer: {said:#?}");
    let Some(Event::SignIn(methods)) = said.iter().find(|event| matches!(event, Event::SignIn(_))) else {
        panic!("a sign-in: {said:#?}")
    };
    assert!(
        matches!(&methods[0].how, crate::SignInHow::Program { program, args, .. } if program == "claude" && args == &["auth", "login", "--claudeai"])
    );
    assert!(matches!(said.last(), Some(Event::TurnEnded { reason: StopReason::Error })));
}

#[test]
fn the_cli_starts_with_what_silt_gives_every_claude_code_session() {
    let start = Start {
        program: "claude".into(),
        args: Vec::new(),
        env: Vec::new(),
        cwd: "/work".into(),
        mcp: Some(McpStart {
            command: "/bin/silt".into(),
            args: vec!["mcp".into()],
            env: vec![("SILT_HOME".into(), "/data".into())],
        }),
        computer: None,
        servers: Vec::new(),
        load: Some(SESSION.into()),
        sign_in_first: None,
        memory: Some("/data/memory".into()),
        instructions: Some("# Memory everywhere".into()),
        deny_read: vec!["/data/sandbox-sign-ins/claude-code/.credentials.json".into()],
        driver: crate::Driver::Acp,
    }
    .for_driver(crate::Driver::ClaudeStreamJson);
    let args = &start.args;
    let has = |arg: &str| args.iter().any(|given| given == arg);
    for flag in ["--input-format", "--output-format", "--verbose", "--permission-prompt-tool=stdio", "--replay-user-messages"] {
        assert!(has(flag), "{flag}: {args:?}");
    }
    assert!(has(&format!("--resume={SESSION}")));
    assert!(has("--disallowedTools=Artifact,ArtifactData,ArtifactComments"));
    assert!(has("--append-system-prompt=# Memory everywhere"));
    let after = |flag: &str| -> Value {
        let at = args.iter().position(|given| given == flag).expect(flag);
        serde_json::from_str(&args[at + 1]).expect("json")
    };
    assert_eq!(
        after("--mcp-config"),
        json!({"mcpServers": {"silt": {"type": "stdio", "command": "/bin/silt", "args": ["mcp"], "env": {"SILT_HOME": "/data"}}}})
    );
    let settings = after("--settings");
    assert_eq!(settings["autoMemoryDirectory"], "/data/memory");
    assert_eq!(settings["permissions"]["deny"][0], "Read(//data/sandbox-sign-ins/claude-code/.credentials.json)");

    let fresh = super::fresh(start);
    assert!(fresh.load.is_none());
    assert!(
        fresh.args.iter().any(|arg| arg.starts_with("--session-id="))
            && !fresh.args.iter().any(|arg| arg.starts_with("--resume"))
    );
}
