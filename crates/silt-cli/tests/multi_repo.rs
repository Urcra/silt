//! Multi-repo projects (ADR 0225): one thread across several repositories,
//! each member at its own folder in the project.

mod common;

use std::fs;
use std::path::Path;

use common::{Machine, canonical, eventually, git, origin};

fn libs(root: &Path) -> std::path::PathBuf {
    let libs = root.join("libs");
    fs::create_dir_all(libs.join("packages/js-sdk")).expect("mkdir");
    fs::create_dir_all(libs.join("packages/other")).expect("mkdir");
    git(&libs, &["init", "-q", "-b", "main"]);
    fs::write(libs.join("packages/js-sdk/index.ts"), "export {}\n").expect("write");
    fs::write(libs.join("packages/other/x.ts"), "x\n").expect("write");
    git(&libs, &["add", "."]);
    git(&libs, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "init"]);
    canonical(&libs)
}

#[test]
fn a_thread_in_a_multi_repo_project_records_every_member() {
    let root = common::temp_root("silt-multi");
    let laptop = Machine::without_server(root.path(), "laptop", &origin(root.path()));
    let libs = libs(root.path());
    let added = |path: &Path| laptop.web("POST", "/api/projects", Some(serde_json::json!({"path": path})));
    let api = added(&laptop.repo).as_str().expect("the clone's project").to_owned();
    let libs_project = added(&libs).as_str().expect("the repository's project").to_owned();

    let folder = root.path().join("checkout");
    let members = serde_json::json!([
        {"path": "api", "source": {"kind": "repository", "project": api}},
        {"path": "sdk", "source": {"kind": "subfolder", "project": libs_project, "subfolder": "packages/js-sdk"}},
    ]);
    let made = laptop.web(
        "POST",
        "/api/projects/multi",
        Some(serde_json::json!({"name": "checkout", "folder": folder, "members": members})),
    );
    let project = made.as_str().expect("its key").to_owned();
    assert!(project.starts_with("silt:multi/"), "{made}");
    let listed = laptop.web("GET", "/api/projects", None);
    let listed = listed.as_array().expect("projects").iter().find(|listed| listed["repo"] == project.as_str()).cloned();
    assert_eq!(listed.expect("listed")["members"].as_array().map(Vec::len), Some(2));

    // While the agent's tool runs, it edits a member as well as the
    // project's folder.
    let flag = root.path().join("in-tool");
    let flag_text = flag.to_string_lossy().into_owned();
    let running = laptop.command(&["claude"], &[("FAKE_IN_TOOL", &flag_text)]).current_dir(&folder).spawn().expect("silt runs");
    assert!(eventually(|| flag.exists()), "the agent's tool started");
    fs::write(folder.join("api/src/lib.rs"), "pub fn shared() {}\n").expect("write");
    fs::write(root.path().join("in-tool.go"), "").expect("write");
    let ran = running.wait_with_output().expect("silt ends");
    assert!(ran.status.success(), "{}\n{}", String::from_utf8_lossy(&ran.stderr), laptop.daemon_log());
    let threads = laptop.web("GET", "/api/threads", None);
    let thread = threads
        .as_array()
        .expect("threads")
        .iter()
        .find(|listed| listed["repo"] == project.as_str())
        .and_then(|listed| listed["id"].as_str())
        .expect("a thread of the project")
        .to_owned();
    let diff = || laptop.web("GET", &format!("/api/threads/{thread}/diff"), None).to_string();
    assert!(eventually(|| diff().contains("+++ b/api/src/lib.rs")), "the member's work: {}", diff());
    let diff = diff();
    assert!(diff.contains("pub fn shared"), "with its text: {diff}");
    assert!(diff.contains("+++ b/src/main.rs"), "and the agent's edit in the project's folder: {diff}");
    assert!(!diff.contains("packages/"), "only the member's subfolder, at its folder: {diff}");
    assert!(fs::symlink_metadata(folder.join("api")).expect("there").file_type().is_symlink(), "the clone, linked");

    // A commit in a member's repository is the thread's, named by its member.
    git(&laptop.repo, &["add", "src/lib.rs"]);
    git(&laptop.repo, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "Share it"]);
    let commits = || laptop.web("GET", &format!("/api/threads/{thread}/commits"), None);
    let by_member = |commits: &serde_json::Value| {
        commits
            .as_array()
            .is_some_and(|commits| commits.iter().any(|commit| commit["member"] == "api" && commit["subject"] == "Share it"))
    };
    assert!(eventually(|| by_member(&commits())), "{}", commits());

    // A thread of its own gets a checkout of the project, with a managed
    // checkout of each repository in it.
    let isolated = laptop.command(&["claude", "--isolated"], &[]).current_dir(&folder).output().expect("silt runs");
    assert!(isolated.status.success(), "{}\n{}", String::from_utf8_lossy(&isolated.stderr), laptop.daemon_log());
    let checkouts: Vec<_> =
        fs::read_dir(folder.join(".silt/checkouts")).expect("checkouts").map(|entry| entry.expect("entry").path()).collect();
    assert_eq!(checkouts.len(), 1, "{checkouts:?}");
    let checkout = &checkouts[0];
    assert!(checkout.join("api/.git").is_file(), "a managed checkout of the clone");
    assert_eq!(fs::read_to_string(checkout.join("sdk/index.ts")).expect("reads"), "export {}\n");
    assert!(fs::read_to_string(checkout.join("src/main.rs")).is_ok_and(|text| text.contains("farewell")), "the agent's edit");
    assert!(
        !laptop.repo.join("src/main.rs").exists()
            || !fs::read_to_string(laptop.repo.join("src/main.rs")).expect("reads").contains("farewell")
    );
}

/// A bare repository of `libs`, for each machine to clone.
fn libs_origin(root: &Path) -> std::path::PathBuf {
    let seed = libs(&root.join("libs-seed"));
    let origin = root.join("libs.git");
    git(root, &["clone", "-q", "--bare", &seed.to_string_lossy(), &origin.to_string_lossy()]);
    origin
}

#[test]
fn a_multi_repo_thread_continues_on_another_machine_with_each_members_commits() {
    let root = common::temp_root("silt-multi-handoff");
    let origin = origin(root.path());
    let server = common::Server::start(&root.path().join("server"));
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);
    let home = Machine::new(root.path(), "home", &origin, &server);
    let libs_origin = libs_origin(root.path());
    let clone_libs = |name: &str| {
        let dir = root.path().join(name).join("libs");
        git(root.path(), &["clone", "-q", &libs_origin.to_string_lossy(), &dir.to_string_lossy()]);
        canonical(&dir)
    };
    let (laptop_libs, home_libs) = (clone_libs("laptop"), clone_libs("home"));
    let added = |machine: &Machine, path: &Path| {
        machine.web("POST", "/api/projects", Some(serde_json::json!({"path": path}))).as_str().expect("a project").to_owned()
    };
    let api = added(&laptop, &laptop.repo);
    let libs_project = added(&laptop, &laptop_libs);
    let folder = root.path().join("laptop-checkout");
    let members = serde_json::json!([
        {"path": "api", "source": {"kind": "repository", "project": api}},
        {"path": "sdk", "source": {"kind": "subfolder", "project": libs_project, "subfolder": "packages/js-sdk"}},
    ]);
    let made = laptop.web(
        "POST",
        "/api/projects/multi",
        Some(serde_json::json!({"name": "checkout", "folder": folder, "members": members})),
    );
    let project = made.as_str().expect("its key").to_owned();

    let flag = root.path().join("in-tool");
    let flag_text = flag.to_string_lossy().into_owned();
    let running = laptop.command(&["claude"], &[("FAKE_IN_TOOL", &flag_text)]).current_dir(&folder).spawn().expect("silt runs");
    assert!(eventually(|| flag.exists()), "the agent's tool started");
    fs::write(folder.join("api/src/lib.rs"), "pub fn shared() {}\n").expect("write");
    fs::write(root.path().join("in-tool.go"), "").expect("write");
    assert!(running.wait_with_output().expect("silt ends").status.success());
    git(&laptop.repo, &["add", "src/lib.rs"]);
    git(&laptop.repo, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "Share it"]);
    let shared = git(&laptop.repo, &["rev-parse", "HEAD"]).trim().to_owned();
    let thread = laptop
        .web("GET", "/api/threads", None)
        .as_array()
        .expect("threads")
        .iter()
        .find(|listed| listed["repo"] == project.as_str())
        .and_then(|listed| listed["id"].as_str())
        .expect("a thread of the project")
        .to_owned();
    let commits = || laptop.web("GET", &format!("/api/threads/{thread}/commits"), None).to_string();
    assert!(eventually(|| commits().contains(&shared)), "{}", commits());

    // At home, with its own clones, the project gets a folder and the thread goes on there.
    added(&home, &home.repo);
    added(&home, &home_libs);
    let known = || home.web("GET", "/api/projects", None).to_string().contains(&project);
    assert!(eventually(known), "the server lists the project");
    let home_folder = root.path().join("home-checkout");
    assert!(
        eventually(|| {
            let (status, _) = home.web_answer(
                "PUT",
                "/api/projects/multi/folder",
                Some(serde_json::json!({"repo": project, "folder": home_folder})),
            );
            status.starts_with('2')
        }),
        "the project is kept here once listed"
    );
    assert!(eventually(|| home.try_stdout(&["log"]).contains(&thread[thread.len() - 12..])), "the thread reached home");
    home.silt(&["resume", &thread]);
    let checkouts: Vec<_> =
        fs::read_dir(home_folder.join(".silt/checkouts")).expect("checkouts").map(|entry| entry.expect("entry").path()).collect();
    assert_eq!(checkouts.len(), 1, "{checkouts:?}");
    let checkout = &checkouts[0];
    assert_eq!(fs::read_to_string(checkout.join("api/src/lib.rs")).expect("reads"), "pub fn shared() {}\n");
    assert_eq!(git(&checkout.join("api"), &["rev-parse", "HEAD"]).trim(), shared, "at the member's commit, from its bundle");
    assert_eq!(fs::read_to_string(checkout.join("sdk/index.ts")).expect("reads"), "export {}\n");
}
