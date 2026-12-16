//! Workspaces (ADR 0065): a work workspace's rules hold the agents started
//! in it, its threads keep to its own server, and its agents' history tools
//! don't read another workspace's threads.

mod common;

use std::fs;
use std::io::Write as _;
use std::process::{Command, Output, Stdio};

use common::{Machine, Server, canonical, git, origin};

fn threads(machine: &Machine) -> Vec<serde_json::Value> {
    machine.web("GET", "/api/threads", None).as_array().cloned().unwrap_or_default()
}

fn thread_in(machine: &Machine, workspace: &str) -> serde_json::Value {
    threads(machine)
        .into_iter()
        .find(|thread| thread["workspace"] == workspace)
        .unwrap_or_else(|| panic!("a thread in {workspace}: {:?}", threads(machine)))
}

/// The arguments Claude Code's last run got for Silt's MCP server.
fn silt_args(machine: &Machine) -> Vec<String> {
    let config = fs::read_to_string(machine.claude_dir.join("mcp-config.json")).expect("Claude got Silt's MCP server");
    let config: serde_json::Value = serde_json::from_str(&config).expect("json");
    config["mcpServers"]["silt"]["args"]
        .as_array()
        .expect("args")
        .iter()
        .filter_map(|arg| arg.as_str().map(str::to_owned))
        .collect()
}

fn run_token(machine: &Machine) -> String {
    silt_args(machine).into_iter().skip_while(|arg| arg != "--token").nth(1).expect("a run token")
}

/// What `silt mcp` answers a history tool called with `arguments`.
fn mcp_answer(machine: &Machine, thread: &str, token: &str, tool: &str, arguments: serde_json::Value) -> String {
    mcp_answer_with(machine, &["mcp", "--thread", thread, "--token", token], tool, arguments)
}

/// [`mcp_answer`] from `silt` run with `args`.
fn mcp_answer_with(machine: &Machine, args: &[&str], tool: &str, arguments: serde_json::Value) -> String {
    let mut mcp = Command::new(env!("CARGO_BIN_EXE_silt"))
        .args(args)
        .env("SILT_HOME", &machine.silt_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("silt mcp runs");
    {
        let mut stdin = mcp.stdin.take().expect("stdin");
        let call = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
        writeln!(stdin, "{call}").expect("write");
    }
    String::from_utf8_lossy(&mcp.wait_with_output().expect("mcp exits").stdout).into_owned()
}

fn failed_with(output: &Output, said: &str) -> bool {
    !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(said)
}

#[test]
fn a_work_workspace_holds_its_agents_to_its_rules_and_keeps_its_history_apart() {
    let root = common::temp_root("silt-workspaces");
    let origin = origin(root.path());
    let server = Server::start(&root.path().join("server"));
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);
    let work = root.path().join("laptop/work");
    git(root.path(), &["clone", "-q", &origin.to_string_lossy(), &work.to_string_lossy()]);
    let work = canonical(&work);
    let work_text = work.to_string_lossy().into_owned();

    laptop.silt(&["workspace", "new", "Work", "--local", "--folder", &work_text]);
    laptop.silt(&[
        "workspace",
        "policy",
        "Work",
        "--agents",
        "claude,copilot",
        "--max-preset",
        "ask_before_commands",
        "--hide-other-workspaces",
        "on",
        // Where the stand-in agent keeps its logs, which Silt's sandbox would otherwise hide;
        // and no network, which it doesn't need and some test machines can't give a sandbox.
        "--network",
        "none",
        "--paths",
        &format!("{}:rw", laptop.agents.to_string_lossy()),
    ]);
    let listed = String::from_utf8_lossy(&laptop.silt(&["workspace", "list"]).stdout).into_owned();
    assert!(
        listed.contains("Work  [work]")
            && listed.contains("claude, copilot only · at most Ask before commands · other workspaces' files hidden"),
        "{listed}"
    );

    // A personal thread, in the default workspace, as before.
    laptop.silt(&["claude"]);
    #[cfg_attr(
        not(unix),
        expect(unused_variables, reason = "read before Work's sessions exist; used where hooks go over a Unix socket")
    )]
    let personal_session = fs::read_dir(laptop.claude_dir.join("projects"))
        .expect("projects")
        .flatten()
        .flat_map(|project| fs::read_dir(project.path()).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|extension| extension == "jsonl"))
        .and_then(|path| path.file_stem().map(|stem| stem.to_string_lossy().into_owned()))
        .expect("the personal session");

    let in_work = |args: &[&str]| laptop.command(args, &[]).current_dir(&work).output().expect("silt runs");
    let which = String::from_utf8_lossy(&in_work(&["workspace", "which"]).stdout).into_owned();
    assert!(which.starts_with("Work (by rule folder ") && which.contains("this machine only"), "{which}");
    assert!(
        failed_with(&in_work(&["codex"]), "Codex isn't allowed in Work: your rules allow claude, copilot"),
        "an agent the rules don't name is refused"
    );
    assert!(
        failed_with(
            &in_work(&["claude", "--dangerously-skip-permissions"]),
            "--dangerously-skip-permissions stops Claude Code asking before it acts, which Work doesn't allow"
        ),
        "skipping permissions is refused under a cap"
    );

    // A plugin on in Work: its runs' calls are kept with their thread (ADR 0093).
    assert!(laptop.silt(&["plugin", "enable", "silt.ssh-commands", "--workspace", "work"]).status.success());
    assert!(laptop.silt(&["plugin", "set", "silt.ssh-commands", "targets", r#"["car-*.fleet.test"]"#]).status.success());
    assert!(laptop.silt(&["plugin", "environment", "silt.ssh-commands", "lab", "car-*.fleet.test"]).status.success());
    let ran = in_work(&["claude"]);
    let said = String::from_utf8_lossy(&ran.stderr).into_owned();
    assert!(ran.status.success(), "{said}");
    let settings = fs::read_to_string(laptop.agents.join("logs/claude-settings")).expect("Claude got settings");
    let settings: serde_json::Value = serde_json::from_str(&settings).expect("json");
    assert_eq!(settings["permissions"]["disableBypassPermissionsMode"], "disable", "{settings}");
    let unsandboxed = run_token(&laptop);
    assert!(!said.contains("sandboxed: "), "hiding other workspaces asks only for the agent's own sandbox: {said}");
    assert_eq!(settings["sandbox"]["enabled"], true, "{settings}");
    assert_eq!(settings["sandbox"]["failIfUnavailable"], true, "{settings}");
    let denied = settings["sandbox"]["filesystem"]["denyRead"].to_string();
    let silt_home = laptop.silt_home.to_string_lossy().replace('\\', "/");
    assert!(denied.contains(&silt_home), "Silt's data is out of the sandbox's reach: {denied}");
    assert!(settings["hooks"]["Stop"].is_array(), "the hooks are still there: {settings}");

    laptop.silt(&["workspace", "policy", "Work", "--silt-sandbox", "on"]);
    // The stand-in's log folder, given to agents as a person gives one a
    // variable: Silt's sandbox passes the shell's others by an allowlist.
    fs::write(laptop.silt_home.join("agent-env"), "FAKE_LOG_DIR\n").expect("writes agent-env");
    let ran = in_work(&["claude"]);
    let said = String::from_utf8_lossy(&ran.stderr).into_owned();
    let sandboxed = ran.status.success();
    if sandboxed {
        // Silt's own sandbox is the wall (ADR 0093); the agent's own isn't forced on inside it.
        assert!(said.contains("sandboxed: no network"), "{said}");
        let settings = fs::read_to_string(laptop.agents.join("logs/claude-settings")).expect("Claude got settings");
        let settings: serde_json::Value = serde_json::from_str(&settings).expect("json");
        assert!(settings["sandbox"].is_null(), "{settings}");
    } else {
        assert!(said.contains("Work runs its agents in Silt's sandbox, which this machine can't make (your rules): "), "{said}");
    }
    laptop.silt(&["workspace", "policy", "Work", "--silt-sandbox", "off"]);

    let work_thread = thread_in(&laptop, "work");
    let personal = thread_in(&laptop, "default");
    assert_eq!(work_thread["local_only"], true, "Work keeps its threads on this machine: {work_thread}");
    assert!(personal["server"].is_string(), "the default workspace syncs as before: {personal}");

    // The work agent's history tools, with its run's token, don't reach the personal thread.
    let args = silt_args(&laptop);
    let token = run_token(&laptop);
    let work_id = work_thread["id"].as_str().expect("id");
    let personal_id = personal["id"].as_str().expect("id");
    let own = mcp_answer(&laptop, work_id, &token, "silt_history_read", serde_json::json!({}));
    assert!(!own.contains("no thread matches"), "it reads its own thread: {own}");
    let other = mcp_answer(&laptop, work_id, &token, "silt_history_read", serde_json::json!({"thread": personal_id}));
    assert!(other.contains("no thread matches"), "another workspace's thread is out of reach: {other}");
    let forged = mcp_answer(&laptop, work_id, "not-a-token", "silt_history_read", serde_json::json!({}));
    assert!(forged.contains("this run's token isn't known here"), "{forged}");

    // Nor can its run's channel send hooks for the personal thread's session (ADR 0093).
    #[cfg(unix)]
    {
        assert!(laptop.silt(&["daemon", "start"]).status.success());
        let mut hook = Command::new(env!("CARGO_BIN_EXE_silt"))
            .args(["hook", "UserPromptSubmit"])
            .env("SILT_HOME", &laptop.silt_home)
            .env("SILT_RUN_SOCKET", silt_daemon::paths::agents_socket_in(&laptop.silt_home))
            .env("SILT_RUN_TOKEN", &token)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("silt hook runs");
        let input =
            serde_json::json!({"session_id": personal_session, "hook_event_name": "UserPromptSubmit", "prompt": "from Work"});
        writeln!(hook.stdin.take().expect("stdin"), "{input}").expect("write");
        let said = String::from_utf8_lossy(&hook.wait_with_output().expect("hook exits").stderr).into_owned();
        assert!(said.contains("a run's hooks speak for its own thread's sessions only"), "{said}");
    }

    // A terminal run's token can't show the person anything, even through a server offering the tools (ADR 0068).
    let page = serde_json::json!({"title": "Page", "kind": "html", "content": "<p>hi</p>"});
    let shown = mcp_answer_with(&laptop, &["mcp", "--thread", work_id, "--token", &token, "--ui"], "silt_artifact", page.clone());
    assert!(shown.contains("only an agent the web UI runs"), "{shown}");
    let forged = mcp_answer_with(&laptop, &["mcp", "--thread", work_id, "--token", "not-a-token", "--ui"], "silt_artifact", page);
    assert!(forged.contains("this run's token isn't known here"), "{forged}");

    // The plugin on in Work is a sandbox extension: a run outside the sandbox
    // reaches the car itself (#555).
    let arguments = serde_json::json!({"target": "car-1.fleet.test", "command": "uptime"});
    let outside = mcp_answer(&laptop, work_id, &unsandboxed, "ssh_commands_run", arguments.clone());
    assert!(outside.contains("isn't sandboxed"), "{outside}");
    if !sandboxed {
        return;
    }
    // In the sandbox, it waits for the person on a change, and its run hears how they answered (ADR 0093).
    let said = std::thread::scope(|scope| {
        let call = scope.spawn(|| mcp_answer(&laptop, work_id, &token, "ssh_commands_run", arguments.clone()));
        let mut waiting = None;
        let listed = common::eventually(|| {
            let listed = String::from_utf8_lossy(&laptop.silt(&["approvals"]).stdout).into_owned();
            waiting = listed
                .lines()
                .find(|line| line.contains("silt.ssh-commands run in lab"))
                .and_then(|line| line.split_whitespace().next().map(str::to_owned));
            waiting.is_some()
        });
        assert!(listed, "the call waits for the person");
        let id = waiting.expect("listed");
        assert!(laptop.silt(&["approve", &id, "--reject"]).status.success());
        call.join().expect("the call ends")
    });
    assert!(said.contains("Refused: the person rejected it"), "{said}");
    // Kept with the run's own thread.
    let run_thread = args.iter().skip_while(|arg| *arg != "--thread").nth(1).cloned().expect("the run's thread");
    let access = String::from_utf8_lossy(&laptop.silt(&["access", "show", &run_thread]).stdout).into_owned();
    assert!(access.contains("silt.ssh-commands run in lab  refused"), "{access}");
}

#[test]
fn an_org_claims_its_projects_on_its_members_machines() {
    let root = common::temp_root("silt-claims");
    let origin = origin(root.path());
    let server = Server::start(&root.path().join("server"));
    server.admin(&["user", "admin", "owner"]);
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);
    git(&laptop.repo, &["remote", "set-url", "origin", "https://github.com/acme/app.git"]);

    laptop.silt(&["org", "name", "Acme"]);
    assert!(laptop.stdout(&["org", "claim", "github.com/acme/*"]).contains("the org claims github.com/acme/*"));
    assert!(failed_with(&laptop.run(&["org", "claim", "github.com/acme/app"]), "overlap"), "one server's claims don't overlap");
    assert!(
        common::eventually(|| {
            let listed = laptop.stdout(&["workspace", "list"]);
            listed.contains("\nAcme  [") && listed.contains("claims remote github.com/acme/*")
        }),
        "the next fetch makes the org's workspace: {}",
        laptop.stdout(&["workspace", "list"])
    );
    let which = laptop.stdout(&["workspace", "which"]);
    assert!(which.starts_with("Acme (its org claims github.com/acme/*)"), "{which}");
    assert!(
        failed_with(&laptop.run(&["workspace", "assign", "default"]), "is claimed by Acme's server"),
        "a claimed project stays in the org's workspace"
    );
    assert!(failed_with(&laptop.run(&["workspace", "remove", "Acme"]), "is the workspace of"), "the org's workspace stays");
    assert!(laptop.run(&["project", "home", "local"]).status.success(), "a claimed project may stay on this machine");

    // Ask before commands outside Silt's sandbox, Full access in it (ADR 0172).
    laptop.silt(&["org", "policy", "--max-preset", "ask_before_commands", "--max-preset-sandboxed", "full_access"]);
    assert!(
        common::eventually(|| laptop.stdout(&["workspace", "which"]).contains("in sandbox   any, up to Full access")),
        "{}",
        laptop.stdout(&["workspace", "which"])
    );
    assert!(
        failed_with(
            &laptop.run(&["claude", "--dangerously-skip-permissions"]),
            "--dangerously-skip-permissions stops Claude Code asking before it acts, which Acme doesn't allow"
        ),
        "outside a sandbox, the outside cap holds"
    );

    // Its admins see each member's machines, and whether they run the current policy.
    assert!(
        common::eventually(|| {
            let members = laptop.stdout(&["org", "members"]);
            members.contains("owner (admin, you)") && members.contains("laptop: runs the current policy")
        }),
        "{}",
        laptop.stdout(&["org", "members"])
    );
    assert!(laptop.stdout(&["org", "invite", "--days", "2"]).contains("/signup?invite="));

    // What the admins preselect fills the org's workspace, until its member changes it.
    laptop.silt(&["org", "defaults", "--agent", "claude-acp", "--preset", "plan"]);
    let acme_defaults = || {
        let saved = fs::read_to_string(laptop.silt_home.join("workspaces.json")).unwrap_or_default();
        let saved: serde_json::Value = serde_json::from_str(&saved).unwrap_or_default();
        saved["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|workspace| workspace["name"] == "Acme")
            .map(|workspace| workspace["defaults"].clone())
    };
    assert!(
        common::eventually(
            || acme_defaults().is_some_and(|defaults| defaults["agent"] == "claude-acp" && defaults["preset"] == "plan")
        ),
        "{:?}",
        acme_defaults()
    );
    assert!(laptop.stdout(&["org", "members"]).contains("invite …"), "listed by its last characters");

    laptop.silt(&["org", "unclaim", "github.com/acme/*"]);
    assert!(
        common::eventually(|| laptop.stdout(&["workspace", "which"]).starts_with("Default")),
        "unclaimed, it goes back under the person's rules: {}",
        laptop.stdout(&["workspace", "which"])
    );
    assert!(laptop.stdout(&["workspace", "list"]).contains("\nAcme  ["), "the org's workspace stays while they're a member");
}

#[test]
fn leaving_an_org_frees_its_workspace_at_once_and_the_server_hears_later() {
    let root = common::temp_root("silt-leave");
    let origin = origin(root.path());
    let mut server = Server::start(&root.path().join("server"));
    server.admin(&["user", "admin", "owner"]);
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);
    git(&laptop.repo, &["remote", "set-url", "origin", "https://github.com/acme/app.git"]);
    laptop.silt(&["org", "name", "Acme"]);
    laptop.silt(&["org", "claim", "github.com/acme/*"]);
    let desk = Machine::new_for(root.path(), "desk", "bob", &origin, &server);
    git(&desk.repo, &["remote", "set-url", "origin", "https://github.com/acme/app.git"]);
    for machine in [&laptop, &desk] {
        assert!(
            common::eventually(|| machine.stdout(&["workspace", "which"]).starts_with("Acme (its org claims")),
            "{}",
            machine.stdout(&["workspace", "which"])
        );
    }

    // An admin removes Bob: his machine hears it at its next fetch, and the workspace is his own.
    laptop.silt(&["org", "remove", "bob"]);
    assert!(
        common::eventually(|| !desk.stdout(&["workspace", "list"]).contains("the org's workspace")),
        "{}",
        desk.stdout(&["workspace", "list"])
    );
    let which = desk.stdout(&["workspace", "which"]);
    assert!(which.starts_with("Acme (by rule remote github.com/acme/*)") && which.contains("this machine only"), "{which}");

    // The laptop leaves with the server down: at once here, and the server hears when it's back.
    server.stop();
    let said = laptop.stdout(&["org", "leave"]);
    assert!(said.starts_with("left Acme"), "{said}");
    let which = laptop.stdout(&["workspace", "which"]);
    assert!(which.starts_with("Acme (by rule remote github.com/acme/*)"), "{which}");
    assert!(laptop.silt(&["workspace", "remove", "Acme"]).status.success(), "it's the person's own to remove");
    assert!(server.admin(&["user", "list"]).lines().any(|line| line.starts_with("owner") && !line.contains("disabled")));
    server.run();
    assert!(
        common::eventually(|| server
            .admin(&["user", "list"])
            .lines()
            .any(|line| line.starts_with("owner") && line.contains("disabled"))),
        "the server hears the leave: {}",
        server.admin(&["user", "list"])
    );
}
