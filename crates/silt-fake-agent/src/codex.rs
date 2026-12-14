//! A stand-in for Codex and its forks: picks its own id and writes a
//! rollout under its home's `sessions`, in the paginated history Codex
//! writes since 0.175: each record numbered by its `ordinal`, the prompt as
//! an `item_completed` `UserMessage` item. `-c` settings go to the home's
//! `last-config`; `resume <id>` finds that rollout again.
//!
//! `exec --cloud --json` stands in for a Codex Cloud thread (ADR 0218): it
//! prints the `ThreadEvent`s Codex prints, keeps the thread's prompts in the
//! home's `cloud/<thread>`, and its arguments in `last-cloud-args`.
//! `FAKE_CLOUD_ERROR` fails before the thread starts, `FAKE_CLOUD_WAIT`
//! stops it for approval, `FAKE_CLOUD_FAIL` fails its turn, and
//! `FAKE_CLOUD_DELAY_MS` waits between lines; each can also be a file
//! `fake-cloud-error` and so on in the home, for a daemon already running.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::{Failed, Step, Utc, append, cwd, env_dir, env_or, expect_words, has, io, main_rs, read, records, write};

/// Codex, or a fork of it.
pub struct Fork {
    pub command: &'static str,
    pub name: &'static str,
    /// The variables naming its home, the first set winning.
    pub homes: &'static [&'static str],
}

/// Runs as `fork`.
pub fn run(fork: &Fork) -> Step {
    let home = fork
        .homes
        .iter()
        .find_map(|variable| env_dir(variable).ok())
        .ok_or_else(|| Failed(1, format!("{} are unset", fork.homes.join(" and "))))?;
    if env::args().nth(1).as_deref() == Some("exec") && env::args().any(|arg| arg == "--cloud") {
        return cloud(&home);
    }
    let (mut resume, mut id) = (false, String::new());
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "resume" => resume = true,
            "-c" => append(&home.join("last-config"), &format!("{}\n", args.next().unwrap_or_default()))?,
            _ => id = arg,
        }
    }
    let cwd = cwd()?;
    let now = Utc::now();
    if resume {
        let rollout = find_rollout(&home.join("sessions"), &id).ok_or_else(|| Failed(3, format!("no rollout for {id}")))?;
        let text = read(&rollout);
        if !records(&text).iter().any(|record| has(record, "cwd", &cwd.to_string_lossy())) {
            return Err(Failed(3, format!("rollout not restored for {}", cwd.display())));
        }
        expect_words(&text, "rollout")?;
        write(&home.join("last-session"), id.as_bytes())?;
        return turn(
            &rollout,
            now,
            &cwd,
            &env_or("FAKE_SAY", &format!("Continuing in {}", fork.command)),
            "call_2",
            &env_or("FAKE_LINE", &format!("fn {}() {{}}", fork.command)),
            fork,
        );
    }
    let id = uuid::Uuid::new_v4().to_string();
    let dir = home.join("sessions").join(now.year.to_string()).join(format!("{:02}", now.month)).join(format!("{:02}", now.day));
    fs::create_dir_all(&dir).map_err(io)?;
    let rollout = dir.join(format!("rollout-{}-{id}.jsonl", now.file_stamp()));
    line(
        &rollout,
        now,
        "session_meta",
        &json!({"id": id, "timestamp": now.rfc3339(), "cwd": cwd, "originator": "codex_cli_rs", "cli_version": "0.177.4", "source": "cli", "history_mode": "paginated"}),
    )?;
    line(
        &rollout,
        now,
        "turn_context",
        &json!({"cwd": cwd, "approval_policy": "on-request", "sandbox_policy": {"type": "workspace-write"}, "model": "gpt-5.5"}),
    )?;
    turn(&rollout, now, &cwd, "Please add a farewell line to main", "call_1", "fn farewell() {}", fork)
}

fn line(rollout: &Path, now: Utc, kind: &str, payload: &Value) -> Step {
    let ordinal = read(rollout).lines().count();
    append(rollout, &format!("{}\n", json!({"timestamp": now.rfc3339(), "ordinal": ordinal, "type": kind, "payload": payload})))
}

fn turn(rollout: &Path, now: Utc, cwd: &Path, said: &str, call: &str, added: &str, fork: &Fork) -> Step {
    let done = format!("{} says done.", fork.name);
    let arguments = json!({"path": main_rs(cwd)}).to_string();
    line(rollout, now, "event_msg", &json!({"type": "task_started", "turn_id": "t"}))?;
    line(
        rollout,
        now,
        "response_item",
        &json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": said}]}),
    )?;
    line(
        rollout,
        now,
        "event_msg",
        &json!({"type": "item_completed", "turn_id": "t", "item": {"type": "UserMessage", "id": format!("item-{call}"), "content": [{"type": "text", "text": said, "text_elements": []}]}}),
    )?;
    line(
        rollout,
        now,
        "response_item",
        &json!({"type": "function_call", "name": "apply_patch", "arguments": arguments, "call_id": call}),
    )?;
    append(&main_rs(cwd), &format!("{added}\n"))?;
    std::thread::sleep(Duration::from_millis(500));
    line(rollout, now, "response_item", &json!({"type": "function_call_output", "call_id": call, "output": "patched"}))?;
    line(
        rollout,
        now,
        "response_item",
        &json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": done}]}),
    )?;
    line(
        rollout,
        now,
        "event_msg",
        &json!({"type": "item_completed", "turn_id": "t", "item": {"type": "AgentMessage", "id": format!("item-{call}-done"), "content": [{"type": "Text", "text": done}]}}),
    )?;
    line(rollout, now, "event_msg", &json!({"type": "task_complete", "turn_id": "t", "last_agent_message": done}))
}

/// The rollout `rollout-*-<id>.jsonl` anywhere under `dir`.
fn find_rollout(dir: &Path, id: &str) -> Option<PathBuf> {
    let suffix = format!("-{id}.jsonl");
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_rollout(&path, id) {
                return Some(found);
            }
        } else if entry.file_name().to_str().is_some_and(|name| name.starts_with("rollout-") && name.ends_with(&suffix)) {
            return Some(path);
        }
    }
    None
}

/// `codex exec --cloud [--env ID] --json [resume <thread>] -`.
fn cloud(home: &Path) -> Step {
    use std::io::{Read as _, Write as _};
    let args: Vec<String> = env::args().skip(1).collect();
    append(&home.join("last-cloud-args"), &format!("{}\n", args.join(" ")))?;
    let resuming = args.iter().position(|arg| arg == "resume");
    if !args.iter().any(|arg| arg == "--json") || args.last().map(String::as_str) != Some("-") {
        return Err(Failed(2, "Error: the fake expects --json and the prompt on stdin".into()));
    }
    if resuming.is_some() && args.iter().any(|arg| arg == "--env" || arg == "--model" || arg == "-m") {
        return Err(Failed(1, "Error: Cloud resume uses the thread's saved environment and model".into()));
    }
    let control = |name: &str| {
        env::var(format!("FAKE_CLOUD_{}", name.to_ascii_uppercase()))
            .ok()
            .or_else(|| fs::read_to_string(home.join(format!("fake-cloud-{name}"))).ok().map(|text| text.trim().to_owned()))
    };
    if let Some(error) = control("error") {
        return Err(Failed(1, format!("Error: {error}")));
    }
    let mut prompt = String::new();
    std::io::stdin().read_to_string(&mut prompt).map_err(io)?;
    let threads = home.join("cloud");
    let thread = match resuming {
        Some(at) => {
            let thread = args.get(at + 1).cloned().unwrap_or_default();
            if uuid::Uuid::parse_str(&thread).is_err() {
                return Err(Failed(1, "Error: remote resume requires a thread UUID".into()));
            }
            if !threads.join(&thread).exists() {
                return Err(Failed(1, format!("Error: Cloud thread {thread} was not found")));
            }
            thread
        }
        None => uuid::Uuid::new_v4().to_string(),
    };
    fs::create_dir_all(&threads).map_err(io)?;
    append(&threads.join(&thread), &format!("{}\n", json!({ "prompt": prompt })))?;
    let delay = Duration::from_millis(control("delay_ms").and_then(|delay| delay.parse().ok()).unwrap_or(0));
    let mut out = std::io::stdout();
    let mut say = |event: Value| -> Step {
        writeln!(out, "{event}").and_then(|()| out.flush()).map_err(io)?;
        std::thread::sleep(delay);
        Ok(())
    };
    say(json!({"type": "thread.started", "thread_id": thread}))?;
    say(json!({"type": "turn.started"}))?;
    say(json!({"type": "item.completed", "item": {"id": "item_0", "type": "reasoning", "text": "Reading the repository"}}))?;
    let command = json!({"id": "item_1", "type": "command_execution", "command": "bash -lc 'cargo test'", "aggregated_output": "", "exit_code": null, "status": "in_progress"});
    say(json!({"type": "item.started", "item": command}))?;
    let mut ran = command.clone();
    ran["aggregated_output"] = json!("test result: ok");
    ran["exit_code"] = json!(0);
    ran["status"] = json!("completed");
    say(json!({"type": "item.completed", "item": ran}))?;
    if control("wait").is_some() {
        return Err(Failed(
            1,
            format!(
                "Error: Cloud thread {thread} is waiting for approval or user input. Open it in an interactive client to continue."
            ),
        ));
    }
    if let Some(error) = control("fail") {
        say(json!({"type": "turn.failed", "error": {"message": error}}))?;
        return Err(Failed(1, String::new()));
    }
    say(
        json!({"type": "item.completed", "item": {"id": "item_2", "type": "file_change", "changes": [{"path": "src/main.rs", "kind": "update"}], "status": "completed"}}),
    )?;
    let said = env_or("FAKE_SAY", &format!("Codex Cloud did: {}", prompt.trim()));
    say(json!({"type": "item.completed", "item": {"id": "item_3", "type": "agent_message", "text": said}}))?;
    say(
        json!({"type": "turn.completed", "usage": {"input_tokens": 1000, "cached_input_tokens": 0, "output_tokens": 200, "reasoning_output_tokens": 0}}),
    )
}
