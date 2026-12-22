//! Headless thread control from scripts and agents (ADR 0220):
//! `silt thread new`, `prompt`, `status`, `settle`, and `silt_settle` over MCP.

mod common;

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Output, Stdio};

use common::{Machine, Server, eventually, origin};

struct World {
    laptop: Machine,
    other: Machine,
    _server: Server,
    _root: tempfile::TempDir,
}

fn world() -> World {
    let root = common::temp_root("silt-thread-ctl");
    let origin = origin(root.path());
    let server = Server::start(&root.path().join("server"));
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);
    let other = Machine::new(root.path(), "other", &origin, &server);
    let fake = laptop.fake.with_file_name(format!("silt-fake-agent{}", std::env::consts::EXE_SUFFIX));
    let agents = serde_json::json!([
        {"id": "v1", "name": "Fake v1", "command": fake},
        {"id": "hang", "name": "Fake hang", "command": fake, "env": {"FAKE_ACP_HANG": "1"}},
        {"id": "signin", "name": "Fake signin", "command": fake, "env": {"FAKE_ACP_SIGN_IN": root.path().join("sign-in-token")}}
    ]);
    fs::write(laptop.silt_home.join("agents.json"), agents.to_string()).expect("write agents.json");
    World { laptop, other, _server: server, _root: root }
}

fn run_silt(machine: &Machine, args: &[&str], stdin: Option<&str>) -> Output {
    let mut cmd = common::silt_command();
    cmd.args(args)
        .current_dir(&machine.repo)
        .env("SILT_HOME", &machine.silt_home)
        .env("CLAUDE_CONFIG_DIR", &machine.claude_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn().expect("spawn silt");
    if let Some(input) = stdin {
        child.stdin.as_mut().expect("stdin").write_all(input.as_bytes()).expect("write stdin");
    }
    child.wait_with_output().expect("wait silt")
}

#[test]
fn thread_new_prompt_status_and_settled_guard() {
    let world = world();
    let laptop = &world.laptop;
    let clone = laptop.repo.to_string_lossy().into_owned();

    // 1. Start a new thread with stdin prompt, setting, title, and --print-id.
    let started = run_silt(
        laptop,
        &[
            "thread",
            "new",
            "--clone",
            &clone,
            "--agent",
            "v1",
            "--setting",
            "model=smart",
            "--preset",
            "full",
            "--isolated",
            "--title",
            "Fix qbittorrent",
            "--prompt-file",
            "-",
            "--print-id",
        ],
        Some("Which model"),
    );
    assert!(
        started.status.success(),
        "thread new failed: stdout={} stderr={}\n{}",
        String::from_utf8_lossy(&started.stdout),
        String::from_utf8_lossy(&started.stderr),
        laptop.daemon_log()
    );
    let thread_id = String::from_utf8_lossy(&started.stdout).trim().to_owned();
    assert!(!thread_id.is_empty());

    // Wait for the agent to finish its first turn via --wait-until idle.
    let waited = run_silt(laptop, &["thread", "status", &thread_id, "--json", "--wait-until", "idle", "--timeout", "30s"], None);
    assert!(
        waited.status.success(),
        "status wait failed: stdout={} stderr={}",
        String::from_utf8_lossy(&waited.stdout),
        String::from_utf8_lossy(&waited.stderr)
    );
    let status: serde_json::Value = serde_json::from_slice(&waited.stdout).expect("status json");
    assert_eq!(status["running"], true);
    assert_eq!(status["state"], "idle");
    assert_eq!(status["settled"], false);
    assert_eq!(status["waiting_on_owner"], false);

    // Check title and model setting recorded in history/thread list.
    let show = run_silt(laptop, &["show", &thread_id], None);
    let show_text = String::from_utf8_lossy(&show.stdout);
    assert!(show_text.contains("Model: smart"), "expected model=smart in show output: {show_text}");

    let threads = laptop.web("GET", "/api/threads", None);
    let found = threads
        .as_array()
        .expect("threads array")
        .iter()
        .find(|t| t["id"].as_str() == Some(thread_id.as_str()))
        .expect("new thread in listing");
    assert_eq!(found["title"].as_str(), Some("Fix qbittorrent"));

    // 2. Prompt an idle thread -> sent.
    let prompted = run_silt(laptop, &["thread", "prompt", &thread_id, "--text", "Which model", "--json"], None);
    assert!(prompted.status.success(), "prompt failed: {}", String::from_utf8_lossy(&prompted.stderr));
    let reply: serde_json::Value = serde_json::from_slice(&prompted.stdout).expect("prompt json");
    assert_eq!(reply["delivery"], "sent");

    let waited = run_silt(laptop, &["thread", "status", &thread_id, "--json", "--wait-until", "idle", "--timeout", "30s"], None);
    assert!(waited.status.success());

    // 3. Stop the agent (daemon restart --now), then prompt -> transparently restarted with kept settings!
    let restarted = run_silt(laptop, &["daemon", "restart", "--now"], None);
    assert!(restarted.status.success(), "restart failed: {}", String::from_utf8_lossy(&restarted.stderr));
    let stopped_status = run_silt(laptop, &["thread", "status", &thread_id, "--json"], None);
    assert!(stopped_status.status.success());
    let stopped_json: serde_json::Value = serde_json::from_slice(&stopped_status.stdout).expect("stopped json");
    assert_eq!(stopped_json["running"], false);
    assert_eq!(stopped_json["state"], "stopped");

    let woken = run_silt(laptop, &["thread", "prompt", &thread_id, "--text", "Which model", "--json"], None);
    assert!(
        woken.status.success(),
        "wake prompt failed: stdout={} stderr={}",
        String::from_utf8_lossy(&woken.stdout),
        String::from_utf8_lossy(&woken.stderr)
    );
    let woken_json: serde_json::Value = serde_json::from_slice(&woken.stdout).expect("woken json");
    assert_eq!(woken_json["delivery"], "started");
    let waited = run_silt(laptop, &["thread", "status", &thread_id, "--json", "--wait-until", "idle", "--timeout", "30s"], None);
    assert!(waited.status.success());

    // 4. Settle the thread, verify prompting is refused with exit code 15, then reopen with --unsettle.
    let settled = run_silt(laptop, &["thread", "settle", &thread_id, "--json"], None);
    assert!(settled.status.success());
    let settled_json: serde_json::Value = serde_json::from_slice(&settled.stdout).expect("settled json");
    assert_eq!(settled_json["settled"], true);

    let refused = run_silt(laptop, &["thread", "prompt", &thread_id, "--text", "Should fail", "--json"], None);
    assert_eq!(refused.status.code(), Some(15), "expected thread_settled exit code 15: {:?}", refused.status.code());
    let refused_json: serde_json::Value = serde_json::from_slice(&refused.stdout).expect("refused json");
    assert_eq!(refused_json["code"], "thread_settled");

    let reopened = run_silt(laptop, &["thread", "prompt", &thread_id, "--text", "Which model", "--unsettle", "--json"], None);
    assert!(reopened.status.success(), "prompt --unsettle failed: {}", String::from_utf8_lossy(&reopened.stderr));
    let after = run_silt(laptop, &["thread", "status", &thread_id, "--json"], None);
    let after_json: serde_json::Value = serde_json::from_slice(&after.stdout).expect("after json");
    assert_eq!(after_json["settled"], false);
}

#[test]
fn thread_new_reports_structured_start_failures() {
    let world = world();
    let laptop = &world.laptop;
    let clone = laptop.repo.to_string_lossy().into_owned();

    // Unknown agent -> exit code 10.
    let unknown = run_silt(laptop, &["thread", "new", "--clone", &clone, "--agent", "no-such-agent", "--json"], None);
    assert_eq!(unknown.status.code(), Some(10));
    let body: serde_json::Value = serde_json::from_slice(&unknown.stdout).expect("unknown json");
    assert_eq!(body["ok"], false);
    assert_eq!(body["code"], "unknown_agent");

    // Sign-in required -> exit code 11.
    let signin =
        run_silt(laptop, &["thread", "new", "--clone", &clone, "--agent", "signin", "--start-timeout", "15s", "--json"], None);
    assert_eq!(
        signin.status.code(),
        Some(11),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&signin.stdout),
        String::from_utf8_lossy(&signin.stderr)
    );
    let body: serde_json::Value = serde_json::from_slice(&signin.stdout).expect("signin json");
    assert_eq!(body["ok"], false);
    assert_eq!(body["code"], "sign_in_required");

    // Hung startup -> exit code 124 (timeout).
    let timed_out =
        run_silt(laptop, &["thread", "new", "--clone", &clone, "--agent", "hang", "--start-timeout", "1s", "--json"], None);
    assert_eq!(timed_out.status.code(), Some(124));
    let body: serde_json::Value = serde_json::from_slice(&timed_out.stdout).expect("timeout json");
    assert_eq!(body["ok"], false);
    assert_eq!(body["code"], "start_timeout");
}

#[test]
fn agent_settles_its_own_thread_via_mcp_and_syncs_to_other_device() {
    let world = world();
    let laptop = &world.laptop;
    let other = &world.other;
    let clone = laptop.repo.to_string_lossy().into_owned();

    let started = run_silt(
        laptop,
        &["thread", "new", "--clone", &clone, "--agent", "v1", "--preset", "full", "--prompt", "Settle now", "--print-id"],
        None,
    );
    assert!(started.status.success(), "stderr={}", String::from_utf8_lossy(&started.stderr));
    let thread_id = String::from_utf8_lossy(&started.stdout).trim().to_owned();

    let waited =
        run_silt(laptop, &["thread", "status", &thread_id, "--json", "--wait-until", "settled", "--timeout", "30s"], None);
    assert!(
        waited.status.success(),
        "did not settle via MCP: stdout={} stderr={}\n{}",
        String::from_utf8_lossy(&waited.stdout),
        String::from_utf8_lossy(&waited.stderr),
        laptop.daemon_log()
    );
    let status: serde_json::Value = serde_json::from_slice(&waited.stdout).expect("status json");
    assert_eq!(status["settled"], true);

    // Other device connected to the same server sees the thread as settled.
    assert!(
        eventually(|| {
            let out = run_silt(other, &["thread", "status", &thread_id, "--json"], None);
            if !out.status.success() {
                return false;
            }
            let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
            json["settled"] == true
        }),
        "other machine did not observe settled thread {thread_id}\nlaptop:\n{}\nother:\n{}",
        laptop.daemon_log(),
        other.daemon_log()
    );
}

#[test]
fn thread_labels_filter_in_log_search_and_sync_across_devices() {
    let world = world();
    let laptop = &world.laptop;
    let other = &world.other;
    let clone = laptop.repo.to_string_lossy().into_owned();

    let watcher = run_silt(
        laptop,
        &[
            "thread",
            "new",
            "--clone",
            &clone,
            "--agent",
            "v1",
            "--preset",
            "full",
            "--title",
            "Daily watcher",
            "--label",
            "origin=nuc-watcher",
            "--label",
            "day=2026-12-15",
            "--prompt",
            "Which model",
            "--print-id",
        ],
        None,
    );
    assert!(watcher.status.success(), "watcher failed: {}", String::from_utf8_lossy(&watcher.stderr));
    let watcher_id = String::from_utf8_lossy(&watcher.stdout).trim().to_owned();

    let triage = run_silt(
        laptop,
        &[
            "thread",
            "new",
            "--clone",
            &clone,
            "--agent",
            "v1",
            "--preset",
            "full",
            "--title",
            "Storage full",
            "--label",
            "origin=nuc-triage",
            "--label",
            "key=storage",
            "--prompt",
            "Which model",
            "--print-id",
        ],
        None,
    );
    assert!(triage.status.success(), "triage failed: {}", String::from_utf8_lossy(&triage.stderr));
    let triage_id = String::from_utf8_lossy(&triage.stdout).trim().to_owned();

    // Mutate labels with `silt thread label`.
    let labeled = run_silt(laptop, &["thread", "label", &triage_id, "severity=high", "--json"], None);
    assert!(labeled.status.success(), "label add failed: {}", String::from_utf8_lossy(&labeled.stderr));
    let labeled_json: serde_json::Value = serde_json::from_slice(&labeled.stdout).expect("label json");
    assert_eq!(labeled_json["labels"]["severity"], "high");

    let removed = run_silt(laptop, &["thread", "label", &triage_id, "--remove", "severity", "--json"], None);
    assert!(removed.status.success());
    let removed_json: serde_json::Value = serde_json::from_slice(&removed.stdout).expect("remove json");
    assert!(removed_json["labels"].get("severity").is_none());

    // Filter via `silt log --label ... --unsettled --json`.
    let log_out =
        run_silt(laptop, &["log", "--label", "origin=nuc-triage", "--label", "key=storage", "--unsettled", "--json"], None);
    assert!(log_out.status.success(), "log failed: {}", String::from_utf8_lossy(&log_out.stderr));
    let listed: Vec<serde_json::Value> = serde_json::from_slice(&log_out.stdout).expect("log json");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"].as_str(), Some(triage_id.as_str()));
    assert_eq!(listed[0]["labels"]["origin"], "nuc-triage");
    assert_eq!(listed[0]["labels"]["key"], "storage");

    // Settle triage -> excluded by --unsettled.
    assert!(run_silt(laptop, &["thread", "settle", &triage_id], None).status.success());
    let after_settle =
        run_silt(laptop, &["log", "--label", "origin=nuc-triage", "--label", "key=storage", "--unsettled", "--json"], None);
    let listed_after: Vec<serde_json::Value> = serde_json::from_slice(&after_settle.stdout).expect("log json");
    assert!(listed_after.is_empty(), "settled thread should be excluded by --unsettled");

    // Wait for labels to sync to the server and be searchable from the other device with no text query!
    assert!(
        eventually(|| {
            let out = run_silt(other, &["search", "--label", "origin=nuc-watcher", "--since", "7d"], None);
            if !out.status.success() {
                return false;
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            stdout.contains(&watcher_id[watcher_id.len() - 12..]) && !stdout.contains(&triage_id[triage_id.len() - 12..])
        }),
        "other machine did not find watcher thread via label-only search\nlaptop:\n{}\nother:\n{}",
        laptop.daemon_log(),
        other.daemon_log()
    );
}

#[test]
fn supervised_daemon_exits_cleanly_once_idle_instead_of_spawning_detached() {
    let root = common::temp_root("silt-supervised");
    let silt_home = root.path().join("home");
    let repo = root.path().join("repo");
    fs::create_dir_all(&silt_home).expect("home");
    fs::create_dir_all(&repo).expect("repo");
    common::git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("src_main.rs"), "fn main() {}\n").expect("write");
    common::git(&repo, &["add", "."]);
    common::git(&repo, &["commit", "-m", "init"]);

    let fake =
        PathBuf::from(env!("CARGO_BIN_EXE_silt")).with_file_name(format!("silt-fake-agent{}", std::env::consts::EXE_SUFFIX));
    let agents = serde_json::json!([{"id": "v1", "name": "Fake v1", "command": fake}]);
    fs::write(silt_home.join("agents.json"), agents.to_string()).expect("write agents.json");

    // Run daemon in foreground as systemd does, with SILT_SUPERVISED=systemd.
    let mut daemon = common::silt_command();
    daemon
        .args(["daemon", "run"])
        .env("SILT_HOME", &silt_home)
        .env("SILT_SUPERVISED", "systemd")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = daemon.spawn().expect("spawn supervised daemon");

    let run = |args: &[&str]| {
        common::silt_command()
            .args(args)
            .current_dir(&repo)
            .env("SILT_HOME", &silt_home)
            .stdin(Stdio::null())
            .output()
            .expect("run silt")
    };

    assert!(
        eventually(|| {
            let out = run(&["daemon", "status"]);
            out.status.success() && String::from_utf8_lossy(&out.stdout).trim().starts_with("running")
        }),
        "supervised daemon did not come up"
    );

    // While idle, `silt daemon restart` asks the supervised daemon to exit cleanly without spawning another.
    let restarted = run(&["daemon", "restart"]);
    assert!(
        restarted.status.success(),
        "supervised restart failed: stdout={} stderr={}",
        String::from_utf8_lossy(&restarted.stdout),
        String::from_utf8_lossy(&restarted.stderr)
    );
    assert!(
        String::from_utf8_lossy(&restarted.stdout).contains("restarting under supervisor"),
        "expected supervisor message: {}",
        String::from_utf8_lossy(&restarted.stdout)
    );

    // The foreground daemon exits cleanly with status 0, and no rogue detached daemon is left behind.
    let exited = eventually(|| child.try_wait().expect("try_wait").is_some());
    assert!(exited, "supervised daemon did not exit cleanly");
    let status = child.wait().expect("wait daemon");
    assert!(status.success(), "supervised daemon exited with {status}");
    let after = run(&["daemon", "status"]);
    let after_out = String::from_utf8_lossy(&after.stdout);
    assert_eq!(after_out.trim(), "not running", "no detached daemon should have been spawned: {after_out}");
}

#[cfg(unix)]
#[tokio::test]
async fn automation_recovers_lost_replies_and_invalidates_the_old_run() {
    use silt_client::{
        Client, Endpoint,
        automation::{Create, Operation, Outcome},
    };
    use std::{os::unix::net::UnixStream, time::Duration};
    use uuid::Uuid;
    let world = world();
    let machine = &world.laptop;
    machine.silt(&["daemon", "start"]);
    let endpoint = || Endpoint::Home(machine.silt_home.clone());
    let timeout = Duration::from_secs(30);
    let client = Client::connect(endpoint(), timeout).await.unwrap();
    let create = Operation::Create(Create {
        workspace: "default".into(),
        agent: "v1".into(),
        title: Some("SDK test".into()),
        labels: [("source".into(), "sdk".into())].into(),
        settings: Default::default(),
    });
    let lose_reply = |id: Uuid, work: &Operation| {
        let socket = silt_daemon::paths::socket_path_in(&machine.silt_home);
        let mut stream = UnixStream::connect(socket).unwrap();
        writeln!(stream, "{}", serde_json::json!({"request":"automation_execute","operation":id,"work":work})).unwrap();
    };
    async fn recovered(client: &Client, id: Uuid) -> Outcome {
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let receipt = client.reconcile(id).await.unwrap();
                if !matches!(receipt.result, Outcome::Unknown) {
                    return receipt.result;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("daemon records receipt")
    }
    let id = Uuid::new_v4();
    lose_reply(id, &create);
    drop(client);
    let client = Client::connect(endpoint(), timeout).await.unwrap();
    let created = recovered(&client, id).await;
    let Outcome::Created { thread } = created else { panic!("{created:?}") };
    assert!(matches!(client.execute(id,create).await.unwrap().result,Outcome::Created{thread:t} if t==thread));
    assert_eq!(client.find_by_label("default", "source", "sdk").await.unwrap().len(), 1);
    let idle = || machine.silt(&["thread", "status", &thread, "--wait-until", "idle", "--timeout", "30s"]);
    idle();
    let (events, status) = client.observe(&thread).await.unwrap();
    let run = status.run.unwrap();
    let dispatch = Uuid::new_v4();
    let prompt = Operation::Prompt { thread: thread.clone(), dispatch, text: "Which model".into() };
    assert!(matches!(client.execute(id, prompt.clone()).await.unwrap().result, Outcome::Conflict));
    let pid = Uuid::new_v4();
    lose_reply(pid, &prompt);
    drop(client);
    let client = Client::connect(endpoint(), timeout).await.unwrap();
    assert!(matches!(recovered(&client,pid).await,Outcome::Delivered{run:r,..} if r==run));
    assert!(matches!(client.execute(pid,prompt).await.unwrap().result,Outcome::Delivered{run:r,..} if r==run));
    idle();
    let transcript = machine.stdout(&["show", &thread]);
    assert_eq!(transcript.matches("Which model").count(), 1, "{transcript}");
    assert_eq!(client.dispatch(dispatch).await.unwrap().unwrap().run_id, run);
    machine.silt(&["daemon", "restart", "--now"]);
    let mut events = events;
    tokio::time::timeout(timeout, async { while events.next().await.is_ok() {} }).await.unwrap();
    machine.silt(&["thread", "status", &thread, "--json"]);
    let client = Client::connect(endpoint(), timeout).await.unwrap();
    assert!(matches!(client.reconcile(pid).await.unwrap().result,Outcome::Delivered{run:r,..} if r==run));
    assert!(client.dispatch(dispatch).await.unwrap().is_none());
    assert!(!client.observe(&thread).await.unwrap().1.running);
    client.set_settled(&thread, true).await.unwrap();
    assert!(client.observe(&thread).await.unwrap().1.settled);
    client.set_settled(&thread, false).await.unwrap();

    let next = Operation::Prompt { thread: thread.clone(), dispatch: Uuid::new_v4(), text: "Hello again".into() };
    let result = client.execute(Uuid::new_v4(), next).await.unwrap().result;
    assert!(matches!(result,Outcome::Delivered{run:r,..} if r!=run), "{result:?}");
    assert!(client.dispatch(dispatch).await.unwrap().is_none());
}

#[tokio::test]
async fn automation_keeps_owner_wait_queue_and_settlement_distinct() {
    use silt_client::{
        Client, Endpoint,
        automation::{Create, Outcome, Uuid},
    };
    let world = world();
    let m = &world.laptop;
    m.silt(&["daemon", "start"]);
    let client = Client::connect(Endpoint::Home(m.silt_home.clone()), std::time::Duration::from_secs(30)).await.unwrap();
    let create = Create {
        agent: "signin".into(),
        workspace: "default".into(),
        title: None,
        labels: Default::default(),
        settings: Default::default(),
    };
    let result = client.create_unprompted(Uuid::new_v4(), create).await.unwrap().result;
    let Outcome::Created { thread } = result else { panic!("{result:?}") };
    m.silt(&["thread", "status", &thread, "--wait-until", "waiting", "--timeout", "15s"]);
    let status = client.status(&thread).await.unwrap();
    assert!(status.waiting_on_owner && !status.settled);
    assert_eq!(status.queued, 0);
    assert_eq!(status.start_error, Some(silt_proto::StartErrorKind::SignInRequired));
    m.silt(&["thread", "prompt", &thread, "--text", "explicitly queue this"]);
    assert_eq!(client.status(&thread).await.unwrap().queued, 1);
    let refused = client.prompt(&thread, Uuid::new_v4(), Uuid::new_v4(), "new assignment").await.unwrap();
    assert!(matches!(refused.result, Outcome::Rejected { .. }));
    assert_eq!(client.status(&thread).await.unwrap().queued, 1);
    client.set_settled(&thread, true).await.unwrap();
    assert!(client.status(&thread).await.unwrap().settled);
    client.labels(&thread, &[("sdk".into(), "waiting".into())], &[]).await.unwrap();
    let matches = client.find_by_label("default", "sdk", "waiting").await.unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].id, thread);
    assert!(client.find_by_label("other", "sdk", "waiting").await.unwrap().is_empty());
}
