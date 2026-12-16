//! A multi-repo project's checkout, whose members are repositories of their
//! own (ADR 0225). A subfolder member is a link, which these make as Unix
//! does.
#![cfg(unix)]

use std::path::Path;

use silt_git::{MemberPlace, Repo, write_members};
use silt_types::MemberPath;

fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .status()
        .expect("runs git");
    assert!(status.success(), "git {args:?}");
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("has a parent")).expect("makes dirs");
    std::fs::write(path, text).expect("writes");
}

fn repository(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).expect("makes dir");
    git(dir, &["init", "-q", "-b", "main"]);
    for (path, text) in files {
        write(&dir.join(path), text);
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

#[test]
fn a_checkout_routes_each_path_to_the_member_that_has_it() {
    let tmp = tempfile::tempdir().expect("temp dir");
    let root = silt_os::canonicalize(tmp.path()).expect("canonical");
    let (checkout, folders, libs) = (root.join("checkout"), root.join("folders"), root.join("libs"));
    std::fs::create_dir_all(&checkout).expect("makes dir");
    Repo::init_folder(&checkout, &folders).expect("records the checkout without git");
    write(&checkout.join("PLAN.md"), "the plan\n");
    let api = checkout.join("api");
    repository(&api, &[("src/main.rs", "fn main() {}\n"), (".gitignore", "target/\n")]);
    write(&api.join("target/debug/out"), "built\n");
    write(&api.join("src/new.rs"), "// new\n");
    write(&api.join("src/main.rs"), "fn main() { changed() }\n");
    repository(&libs, &[("packages/js-sdk/index.ts", "export {}\n"), ("packages/other/x.ts", "x\n")]);
    std::os::unix::fs::symlink(libs.join("packages/js-sdk"), checkout.join("sdk")).expect("links");
    let member = |path: &str| MemberPath::new(path).expect("valid");
    write_members(
        &checkout,
        &[
            MemberPlace { path: member("api"), dir: api.clone(), within: None },
            MemberPlace { path: member("sdk"), dir: libs.clone(), within: Some("packages/js-sdk".into()) },
        ],
    )
    .expect("writes");

    let repo = Repo::discover_in(&checkout, &folders).expect("discovers the checkout");
    assert_eq!(repo.members().len(), 2);
    let listed = repo.worktree_files().expect("lists");
    assert_eq!(listed, ["PLAN.md", "api/.gitignore", "api/src/main.rs", "api/src/new.rs", "sdk/index.ts"]);
    assert_eq!(repo.worktree_files_under("sdk").expect("lists"), ["sdk/index.ts"]);

    let ignored = repo.ignored(&["api/target/debug/out".into(), "api/src/new.rs".into(), "PLAN.md".into()]).expect("asks");
    assert_eq!(ignored.into_iter().collect::<Vec<_>>(), ["api/target/debug/out"]);
    let differing = repo.differing_from_head().expect("asks");
    assert!(differing.contains("api/src/main.rs") && !differing.contains("sdk/index.ts"), "{differing:?}");

    let (_, inside) = repo.filters_for("sdk/index.ts").expect("filters");
    assert_eq!(inside, "packages/js-sdk/index.ts");
    let index_ts = String::from_utf8(
        std::process::Command::new("git")
            .args(["rev-parse", "HEAD:packages/js-sdk/index.ts"])
            .current_dir(&libs)
            .output()
            .expect("git")
            .stdout,
    )
    .expect("utf-8");
    let oid: silt_types::GitOid = index_ts.trim().parse().expect("an oid");
    assert_eq!(repo.blob(oid).expect("found in the member"), b"export {}\n");
}
