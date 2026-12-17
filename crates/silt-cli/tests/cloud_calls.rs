//! Agents starting cloud sessions (ADR 0217): a fake agent calls
//! `silt_cloud`, which the rules refuse or the person allows, and the
//! session starts through the person's own `claude`.

mod common;

use std::fs;

use common::{Machine, Server, eventually, origin};

/// Fields drop in order: the machine stops its daemon before the
/// directories holding its socket go away.
struct World {
    laptop: Machine,
    _server: Server,
    _root: tempfile::TempDir,
}

fn world() -> World {
    let root = common::temp_root("silt-cloud-calls");
    let origin = origin(root.path());
    let server = Server::start(&root.path().join("server"));
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);
    let fake = laptop.fake.with_file_name(format!("silt-fake-agent{}", std::env::consts::EXE_SUFFIX));
    let agents = serde_json::json!([{"id": "v1", "name": "Fake v1", "command": fake}]);
    fs::write(laptop.silt_home.join("agents.json"), agents.to_string()).expect("write agents.json");
    World { laptop, _server: server, _root: root }
}

fn start(machine: &Machine, prompt: &str) -> String {
    let started = machine.web(
        "POST",
        "/api/agents/start",
        Some(serde_json::json!({"clone": machine.repo, "agent": "v1", "prompt": prompt})),
    );
    started.as_str().map(str::to_owned).unwrap_or_else(|| started["thread"].as_str().expect("thread").to_owned())
}

fn history_says(machine: &Machine, thread: &str, words: &str) -> bool {
    let (status, body) = machine.web_answer("GET", &format!("/api/threads/{thread}/history"), None);
    status == "200"
        && serde_json::from_str::<serde_json::Value>(&body).unwrap_or_default()["entries"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["text"].as_str().is_some_and(|text| text.contains(words))))
}

fn calls(machine: &Machine) -> Vec<serde_json::Value> {
    machine.web("GET", "/api/cloud/calls", None).as_array().cloned().unwrap_or_default()
}

/// What the fake `claude` was asked to do in the cloud, a JSON object each.
fn cloud_log(machine: &Machine) -> Vec<serde_json::Value> {
    fs::read_to_string(machine.agents.join("logs/claude-cloud"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Sets the Default workspace's cloud rules.
fn cloud_rules(machine: &Machine, rules: serde_json::Value) {
    let mut workspaces = machine.web("GET", "/api/workspaces", None);
    let default_id = workspaces["default"].as_str().expect("default").to_owned();
    let list = workspaces["workspaces"].as_array_mut().expect("workspaces");
    for entry in list.iter_mut() {
        if entry["workspace"]["id"] == default_id {
            entry["workspace"]["policy"]["cloud"] = rules.clone();
        }
    }
    let saved: Vec<serde_json::Value> = list.iter().map(|entry| entry["workspace"].clone()).collect();
    machine.web("PUT", "/api/workspaces", Some(serde_json::json!({"default": default_id, "workspaces": saved})));
}

#[test]
fn another_vendors_agent_is_refused_by_default_and_nothing_starts() {
    let world = world();
    let laptop = &world.laptop;
    let caller = start(laptop, "Cloud task: Rewrite the retry backoff with jitter, and open a draft PR.");
    assert!(
        eventually(|| history_says(laptop, &caller, "only Anthropic's agents")),
        "the call fails at once with the rule's reason: {:#?}\n{}",
        calls(laptop),
        laptop.daemon_log()
    );
    let made = calls(laptop);
    assert_eq!(made.len(), 1, "a refused call is recorded: {made:#?}");
    assert_eq!(made[0]["state"], "refused");
    assert_eq!(made[0]["caller"], caller.as_str());
    assert_eq!(made[0]["caller_agent"], "Fake v1");
    assert!(made[0]["approval"].is_null());
    assert!(cloud_log(laptop).is_empty(), "nothing ran claude --cloud");
}

#[test]
fn the_person_allows_each_call_and_the_session_starts_through_their_claude() {
    let world = world();
    let laptop = &world.laptop;
    cloud_rules(laptop, serde_json::json!({"other_vendors": true}));
    let caller = start(laptop, "Cloud task: Rewrite the retry backoff with jitter, and open a draft PR.");
    assert!(
        eventually(|| calls(laptop).first().is_some_and(|call| call["state"] == "asking")),
        "the call waits for the person: {:#?}\n{}",
        calls(laptop),
        laptop.daemon_log()
    );
    assert!(cloud_log(laptop).is_empty(), "nothing starts before the person allows it");
    let id = calls(laptop)[0]["id"].as_str().expect("an id").to_owned();
    assert!(calls(laptop)[0]["repo"].as_str().is_some_and(|repo| !repo.is_empty()), "it names the project");

    let (status, body) = laptop.web_answer(
        "POST",
        &format!("/api/cloud/calls/{id}/answer"),
        Some(serde_json::json!({"allow": true, "words": "Go ahead"})),
    );
    assert_eq!(status, "200", "{body}");
    assert!(
        eventually(|| calls(laptop).first().is_some_and(|call| call["state"] == "running")),
        "the session starts: {:#?}\n{}",
        calls(laptop),
        laptop.daemon_log()
    );
    let call = &calls(laptop)[0];
    assert_eq!(call["session"], "session_01FAKECLOUD");
    assert_eq!(call["url"], "https://claude.ai/code/session_01FAKECLOUD");
    assert_eq!(call["approval"], "person");
    assert_eq!(call["words"], "Go ahead");

    let ran = cloud_log(laptop);
    assert_eq!(ran.len(), 1, "{ran:#?}");
    let task = ran[0]["task"].as_str().unwrap_or_default();
    assert!(task.starts_with("Rewrite the retry backoff with jitter, and open a draft PR."), "{task}");
    assert!(task.contains("Sent through Silt by Fake v1"), "the session hears who sent it: {task}");
    assert!(task.contains("they approved starting this session"), "{task}");

    assert!(
        eventually(|| history_says(laptop, &caller, "session_01FAKECLOUD")),
        "the caller hears of the session, waiting or later: {}",
        laptop.daemon_log()
    );
    let launches = laptop.web("GET", "/api/cloud", None);
    assert!(
        launches.as_array().is_some_and(|launches| launches.iter().any(|launch| launch["id"] == "session_01FAKECLOUD")),
        "it's listed with the cloud sessions this machine started: {launches:#?}"
    );
    let (refused, said) =
        laptop.web_answer("POST", &format!("/api/cloud/calls/{id}/answer"), Some(serde_json::json!({"allow": true})));
    assert_ne!(refused, "200", "an answered call isn't answered again: {said}");
}

#[test]
fn a_usage_limit_stops_calls_to_that_cloud_instead_of_retrying() {
    let world = world();
    let laptop = &world.laptop;
    cloud_rules(laptop, serde_json::json!({"other_vendors": true, "unattended": true}));
    fs::write(laptop.agents.join("logs/cloud-error"), "Claude usage limit reached. Your limit resets at 5pm.").expect("write");
    let first = start(laptop, "Cloud task: Rewrite the retry backoff with jitter.");
    assert!(
        eventually(|| calls(laptop).first().is_some_and(|call| call["state"] == "failed")),
        "unattended, the call goes at once and fails: {:#?}\n{}",
        calls(laptop),
        laptop.daemon_log()
    );
    let call = &calls(laptop)[0];
    assert_eq!(call["approval"], "unattended");
    assert_eq!(call["usage_limit"], true);
    assert_eq!(cloud_log(laptop).len(), 1, "it was tried once");
    assert!(eventually(|| history_says(laptop, &first, "don't retry")), "{}", laptop.daemon_log());

    let second = start(laptop, "Cloud task: Write the changelog entry.");
    assert!(
        eventually(|| history_says(laptop, &second, "usage limit")),
        "a later call is refused while the hold lasts: {:#?}\n{}",
        calls(laptop),
        laptop.daemon_log()
    );
    assert_eq!(cloud_log(laptop).len(), 1, "nothing ran claude again");
    assert_eq!(calls(laptop).last().map(|call| call["state"].clone()), Some(serde_json::json!("refused")));
}
