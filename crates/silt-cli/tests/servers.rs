//! One machine signed in to two servers (ADR 0032): each thread syncs with
//! its own server, and nothing of it reaches the other.

mod common;

use std::collections::HashSet;
use std::time::Duration;

use common::{Machine, Server, eventually, origin};

/// Fields drop in order: the machines stop their daemons before the
/// directories holding their sockets go away.
struct World {
    laptop: Machine,
    work_peer: Machine,
    oss_peer: Machine,
    work: Server,
    oss: Server,
    _root: tempfile::TempDir,
}

fn world() -> World {
    let root = common::temp_root("silt-servers");
    let origin = origin(root.path());
    let work = Server::start(&root.path().join("work"));
    let oss = Server::start(&root.path().join("oss"));
    let laptop = Machine::new(root.path(), "laptop", &origin, &work);
    let code = oss.pairing_code();
    laptop.silt(&["auth", "login", "--server", &oss.url, "--code", &code, "--name", "laptop"]);
    let work_peer = Machine::new(root.path(), "work-peer", &origin, &work);
    let oss_peer = Machine::new(root.path(), "oss-peer", &origin, &oss);
    World { laptop, work_peer, oss_peer, work, oss, _root: root }
}

fn threads(machine: &Machine) -> HashSet<String> {
    machine.try_stdout(&["log"]).lines().filter_map(|line| line.split_whitespace().next().map(str::to_owned)).collect()
}

/// Records a thread with the fake agent and returns it.
fn record(machine: &Machine) -> String {
    let before = threads(machine);
    machine.silt(&["claude"]);
    threads(machine).difference(&before).next().expect("a new thread").clone()
}

#[test]
fn each_thread_syncs_with_its_own_server_only() {
    let world = world();
    let laptop = &world.laptop;
    let status = laptop.stdout(&["auth", "status"]);
    let (work_at, oss_at) = (status.find(&world.work.url), status.find(&world.oss.url));
    assert!(work_at.is_some_and(|work| oss_at.is_some_and(|oss| work < oss)), "both, the first the default: {status}");

    let at_work = record(laptop);
    assert!(eventually(|| threads(&world.work_peer).contains(&at_work)), "the work server has the thread");

    // The Default workspace keeps the work server (ADR 0172): signed out of
    // it, a new thread waits here, and goes there once signed in again.
    laptop.silt(&["auth", "logout", "--server", &world.work.url]);
    let waiting = record(laptop);
    let code = world.work.pairing_code();
    laptop.silt(&["auth", "login", "--server", &world.work.url, "--code", &code, "--name", "laptop"]);
    assert!(eventually(|| threads(&world.work_peer).contains(&waiting)), "the work server has the thread made signed out");

    // A project sent to the open-source server syncs only there.
    laptop.silt(&["project", "home", &world.oss.url]);
    let in_the_open = record(laptop);
    assert!(eventually(|| threads(&world.oss_peer).contains(&in_the_open)), "the open-source server has the third thread");

    std::thread::sleep(Duration::from_secs(4));
    assert!(!threads(&world.oss_peer).contains(&at_work), "the work thread never reached the open-source server");
    assert!(!threads(&world.oss_peer).contains(&waiting), "nor the one made signed out");
    assert!(!threads(&world.work_peer).contains(&in_the_open), "the open-source thread never reached work");

    // What belongs to no thread comes from both, each saying where from.
    let servers = |path: &str| -> HashSet<String> {
        laptop
            .web("GET", path, None)
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["server"].as_str().map(str::to_owned))
            .collect()
    };
    let both: HashSet<String> = [world.work.url.clone(), world.oss.url.clone()].into();
    assert!(eventually(|| servers("/api/projects") == both), "the project as each server has it: {:?}", servers("/api/projects"));
    let asked = format!("/api/projects?server={}", world.oss.url);
    assert_eq!(servers(&asked), [world.oss.url.clone()].into(), "one server, when named");
}

/// A paused server hears nothing from this machine, which keeps its
/// sign-in, and catches up once it's resumed (ADR 0237).
#[test]
fn a_paused_server_gets_nothing_until_it_is_resumed() {
    let world = world();
    let laptop = &world.laptop;
    let before = record(laptop);
    assert!(eventually(|| threads(&world.work_peer).contains(&before)), "the work server has the thread");

    laptop.silt(&["auth", "pause", "--server", &world.work.url]);
    let status = laptop.stdout(&["auth", "status"]);
    assert!(status.contains(&format!("paused {} as", world.work.url)), "{status}");
    let during = record(laptop);
    let shown = laptop.web("GET", "/api/status", None);
    let work = shown["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|server| server["url"] == world.work.url.as_str())
        .expect("the paused server is still listed")
        .clone();
    assert!(work["paused_ms"].is_i64(), "{work}");
    assert!(work["threads"].as_u64().is_some_and(|threads| threads >= 2), "both threads, and its memory: {work}");

    std::thread::sleep(Duration::from_secs(4));
    assert!(!threads(&world.work_peer).contains(&during), "the paused server never heard of it");
    assert!(!threads(&world.oss_peer).contains(&during), "nor did it go to the other server instead");

    laptop.web("POST", "/api/servers/pause", Some(serde_json::json!({"server": world.work.url, "paused": false})));
    assert!(eventually(|| threads(&world.work_peer).contains(&during)), "it catches up once resumed");
    assert!(!laptop.stdout(&["auth", "status"]).contains("paused "), "and is synced with again");
}

/// Stops the daemon `silt auth` started in this `SILT_HOME` when the test
/// ends, passed or failed, before its folder is removed.
struct StopsDaemon(std::path::PathBuf);

impl Drop for StopsDaemon {
    fn drop(&mut self) {
        let _ = common::silt_command().args(["daemon", "stop"]).env("SILT_HOME", &self.0).output();
    }
}

/// `silt auth login` with no code waits for the device to be approved in
/// the browser, then saves the sign-in.
#[test]
fn signing_in_by_approving_the_device_in_the_browser() {
    use std::io::BufRead as _;

    let root = common::temp_root("silt-auth");
    let server = Server::start(&root.path().join("server"));
    let silt_home = root.path().join("silt-home");
    let _stops = StopsDaemon(silt_home.clone());
    let mut login = common::silt_command()
        .args(["auth", "login", "--server", &server.url, "--no-browser", "--name", "laptop"])
        .env("SILT_HOME", &silt_home)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("login runs");
    let mut code = String::new();
    for line in std::io::BufReader::new(login.stderr.take().expect("stderr")).lines() {
        let line = line.expect("a line");
        if let Some(at) = line.find("shows the code ") {
            code = line[at + "shows the code ".len()..].trim_end_matches('.').to_owned();
        }
        if !code.is_empty() {
            break;
        }
    }
    assert!(!code.is_empty(), "the login printed the code to check");

    let browser = common::HostedBrowser::sign_in(&server, "owner", root.path().join("jar"));
    let approved = std::process::Command::new("curl")
        .args(["-s", "-o", "/dev/null", "-w", "%{http_code}", "-b"])
        .arg(&browser.jar)
        .args(["--data-urlencode", &format!("code={code}"), "--data-urlencode", "action=approve"])
        .arg(format!("{}/device", server.url))
        .output()
        .expect("curl runs");
    assert_eq!(String::from_utf8_lossy(&approved.stdout), "200", "the device is approved");

    assert!(login.wait().expect("waits").success(), "the login signed in");
    let status = common::silt_command().args(["auth", "status"]).env("SILT_HOME", &silt_home).output().expect("status runs");
    let said = String::from_utf8_lossy(&status.stdout);
    assert!(status.status.success() && said.contains(&server.url), "signed in to the server: {said}");
}

#[test]
fn a_project_kept_on_this_machine_syncs_nowhere_until_moved_to_a_server() {
    let world = world();
    let laptop = &world.laptop;
    let said = laptop.stdout(&["project", "home", "local"]);
    assert!(said.contains("stay on this machine only"), "{said}");
    let kept = record(laptop);
    let line = laptop.log_line(&kept).expect("listed here");
    assert!(line.contains("this machine only"), "{line}");

    std::thread::sleep(Duration::from_secs(4));
    assert!(!threads(&world.work_peer).contains(&kept), "nothing reached the default server");
    assert!(!threads(&world.oss_peer).contains(&kept), "nothing reached the other server");
    let refused = laptop.run(&["thread", "share", &kept, "someone"]);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success() && said.contains("stays on this machine only"), "a thread kept here isn't shared: {said}");

    let said = laptop.stdout(&["project", "home", &world.oss.url]);
    assert!(said.contains("1 threads kept on this machine now sync there"), "{said}");
    assert!(eventually(|| threads(&world.oss_peer).contains(&kept)), "the moved thread reaches the server chosen");
    assert!(!laptop.log_line(&kept).expect("listed here").contains("this machine only"));
    std::thread::sleep(Duration::from_secs(4));
    assert!(!threads(&world.work_peer).contains(&kept), "and only that server");
}

#[test]
fn a_server_taking_only_its_orgs_policy_gets_no_threads_until_it_takes_them() {
    let world = world();
    world.oss.admin(&["sync", "--threads", "off", "--agent-status", "off"]);
    let laptop = &world.laptop;
    laptop.silt(&["project", "home", &world.oss.url]);
    // Machines learn of a change with their next listing, every few seconds.
    std::thread::sleep(Duration::from_secs(4));
    let kept = record(laptop);

    std::thread::sleep(Duration::from_secs(4));
    assert!(!threads(&world.oss_peer).contains(&kept), "the server takes only the policy");
    let log = laptop.daemon_log();
    assert!(!log.contains("could not register a thread"), "the machine doesn't try: {log}");

    world.oss.admin(&["sync", "--threads", "on"]);
    assert!(eventually(|| threads(&world.oss_peer).contains(&kept)), "taken once threads are on");
}
