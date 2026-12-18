//! Agent accounts (ADR 0230): an agent signed in more than once, each
//! sign-in in a home of its own, which a workspace's rules and defaults
//! pick between, and which a thread records.

mod common;

use std::fs;
use std::path::Path;

use common::{Machine, Server, canonical, git, origin};

fn sessions_in(config: &Path) -> Vec<String> {
    fs::read_dir(config.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|project| fs::read_dir(project.path()).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "jsonl"))
        .filter_map(|path| Some(path.file_stem()?.to_string_lossy().into_owned()))
        .collect()
}

fn said(output: &std::process::Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

#[test]
fn a_work_workspace_runs_its_agent_on_its_own_account_and_the_thread_says_which() {
    let root = common::temp_root("silt-accounts");
    let origin = origin(root.path());
    let server = Server::start(&root.path().join("server"));
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);
    let work = root.path().join("laptop/work");
    git(root.path(), &["clone", "-q", &origin.to_string_lossy(), &work.to_string_lossy()]);
    let work = canonical(&work);

    let added = laptop.silt(&["account", "add", "claude:acme", "--label", "Acme", "--colour", "slate"]);
    assert!(said(&added).contains("added claude:acme"), "{}", said(&added));
    assert!(said(&laptop.run(&["account", "add", "claude:default"])).contains("`default` is each agent's own account"));
    assert!(said(&laptop.run(&["account", "add", "claude:Acme Corp"])).contains("lowercase letters, digits and dashes"));
    let listed = said(&laptop.silt(&["account", "list"]));
    assert!(listed.contains("claude:acme") && listed.contains("Acme"), "{listed}");

    laptop.silt(&["workspace", "new", "Work", "--local", "--folder", &work.to_string_lossy()]);
    laptop.silt(&["workspace", "policy", "Work", "--agents", "claude:acme"]);
    laptop.silt(&["workspace", "account", "Work", "claude:acme"]);
    let in_work = |args: &[&str]| laptop.command(args, &[]).current_dir(&work).output().expect("silt runs");

    let refused = in_work(&["claude", "--account", "default"]);
    assert!(!refused.status.success() && said(&refused).contains("don't allow claude:default"), "{}", said(&refused));

    let ran = in_work(&["claude"]);
    assert!(ran.status.success(), "{}{}", said(&ran), laptop.daemon_log());
    assert!(said(&ran).contains("account acme"), "the run says its account: {}", said(&ran));
    let acme_home = laptop.silt_home.join("accounts/claude/acme");
    assert_eq!(sessions_in(&acme_home).len(), 1, "Claude kept Work's session in Acme's home");
    assert!(sessions_in(&laptop.claude_dir).is_empty(), "and none in the person's own");

    let threads = laptop.web("GET", "/api/threads", None);
    let work_thread = threads
        .as_array()
        .into_iter()
        .flatten()
        .find(|thread| thread["workspace"] == "work")
        .unwrap_or_else(|| panic!("a thread in Work: {threads}"))
        .clone();
    assert!(
        common::eventually(|| {
            laptop
                .web("GET", "/api/threads", None)
                .as_array()
                .into_iter()
                .flatten()
                .any(|thread| thread["id"] == work_thread["id"] && thread["account"] == "acme")
        }),
        "the thread records its account: {}",
        laptop.web("GET", "/api/threads", None)
    );

    // The default workspace runs Claude where it always did.
    let personal = laptop.silt(&["claude"]);
    assert!(!said(&personal).contains("account "), "{}", said(&personal));
    assert_eq!(sessions_in(&laptop.claude_dir).len(), 1);

    let view = laptop.web("GET", "/api/accounts", None);
    let acme = view["accounts"].as_array().into_iter().flatten().find(|account| account["name"] == "acme").cloned();
    let acme = acme.unwrap_or_else(|| panic!("Acme in the accounts: {view}"));
    assert_eq!(acme["default_in"], serde_json::json!(["Work"]), "{view}");
    assert_eq!(acme["colour"], "slate", "{view}");

    let only_default: Vec<&str> =
        view["only_default"].as_array().into_iter().flatten().filter_map(|account| account["agent"].as_str()).collect();
    assert!(only_default.contains(&"codex"), "Codex's own sign-in is listed: {view}");
    assert!(!only_default.contains(&"claude"), "Claude's own is among its accounts instead: {view}");
}

#[test]
fn a_workspaces_agent_home_becomes_an_account_when_the_daemon_starts() {
    let root = common::temp_root("silt-accounts-adopt");
    let origin = origin(root.path());
    let laptop = Machine::without_server(root.path(), "laptop", &origin);
    let home = canonical(&root.path().join("laptop")).join("work-claude");
    fs::create_dir_all(&home).expect("its folder");
    let home_text = home.to_string_lossy().into_owned();

    laptop.silt(&["workspace", "new", "Work", "--local"]);
    laptop.silt(&["workspace", "env", "Work", &format!("CLAUDE_CONFIG_DIR={home_text}")]);
    laptop.silt(&["workspace", "env", "Work", "AWS_PROFILE=acme"]);
    laptop.run(&["daemon", "stop"]);
    laptop.silt(&["daemon", "start"]);
    assert!(common::eventually(|| laptop.silt_home.join("accounts.json").exists()), "{}", laptop.daemon_log());

    let accounts: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(laptop.silt_home.join("accounts.json")).expect("accounts.json")).expect("json");
    assert_eq!(accounts["accounts"][0]["name"], "work", "{accounts}");
    assert_eq!(accounts["accounts"][0]["home"], home_text.as_str(), "{accounts}");
    let workspaces: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(laptop.silt_home.join("workspaces.json")).expect("workspaces.json"))
            .expect("json");
    let work = workspaces["workspaces"].as_array().into_iter().flatten().find(|workspace| workspace["id"] == "work").cloned();
    let work = work.unwrap_or_else(|| panic!("Work: {workspaces}"));
    assert_eq!(work["defaults"]["accounts"]["claude"], "work", "{work}");
    assert!(work["env"].get("CLAUDE_CONFIG_DIR").is_none(), "{work}");
    assert_eq!(work["env"]["AWS_PROFILE"], "acme", "other variables stay: {work}");
}
