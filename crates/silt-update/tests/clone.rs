//! The check against a real clone and its upstream.

use std::path::Path;
use std::process::Command;

use silt_update::check::{self, Availability, OffReason};
use silt_update::{BuildInfo, Channel, Commit, Source};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str, message: &str) -> Commit {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(&path, text).expect("write");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "--quiet", "-m", message]);
    Commit::parse(&git(dir, &["rev-parse", "HEAD"])).expect("a commit")
}

/// An upstream, a clone of it on `main`, and the clone's first commit.
fn clone_of_upstream(root: &Path) -> (std::path::PathBuf, std::path::PathBuf, Commit) {
    let upstream = root.join("upstream");
    std::fs::create_dir_all(&upstream).expect("dir");
    git(&upstream, &["init", "--quiet", "--initial-branch=main"]);
    let first = commit(&upstream, "README.md", "one", "first");
    let clone = root.join("clone");
    git(root, &["clone", "--quiet", upstream.to_str().expect("utf-8"), clone.to_str().expect("utf-8")]);
    (upstream, clone, first)
}

fn built(clone: &Path, commit: &Commit) -> BuildInfo {
    BuildInfo {
        version: "0.0.1".into(),
        channel: Channel::Dev,
        commit: Some(commit.clone()),
        branch: Some("main".into()),
        dirty: false,
        source: Some(Source::Local(clone.to_owned())),
        debug: false,
    }
}

#[test]
fn main_moving_upstream_is_an_update_that_lists_its_commits() {
    let root = tempfile::tempdir().expect("dir");
    let (upstream, clone, first) = clone_of_upstream(root.path());
    assert_eq!(check::dev(&built(&clone, &first), true), Availability::UpToDate);

    commit(&upstream, "a.txt", "a", "feat: a");
    let newest = commit(&upstream, "b.txt", "b", "fix: b");
    match check::dev(&built(&clone, &first), true) {
        Availability::Behind { target, ahead, commits } => {
            assert_eq!(target, newest);
            assert_eq!(ahead, 2);
            let subjects: Vec<_> = commits.iter().map(|commit| commit.subject.as_str()).collect();
            assert_eq!(subjects, ["fix: b", "feat: a"]);
        }
        other => panic!("expected an update, got {other:?}"),
    }
    // Without a fetch it says what it last fetched.
    assert!(matches!(check::dev(&built(&clone, &first), false), Availability::Behind { .. }));
}

#[test]
fn a_clone_off_main_with_changes_or_gone_is_left_alone() {
    let root = tempfile::tempdir().expect("dir");
    let (_upstream, clone, first) = clone_of_upstream(root.path());
    std::fs::write(clone.join("README.md"), "edited").expect("edit");
    assert_eq!(check::dev(&built(&clone, &first), true), Availability::Off { reason: OffReason::LocalChanges });
    git(&clone, &["checkout", "--quiet", "--", "README.md"]);
    commit(&clone, "local.txt", "x", "local");
    assert_eq!(check::dev(&built(&clone, &first), true), Availability::Off { reason: OffReason::LocalCommits { count: 1 } });
    git(&clone, &["switch", "--quiet", "-c", "feature"]);
    assert_eq!(
        check::dev(&built(&clone, &first), true),
        Availability::Off { reason: OffReason::OffMain { branch: Some("feature".into()) } }
    );
    let gone = root.path().join("gone");
    assert!(matches!(check::dev(&built(&gone, &first), true), Availability::Off { reason: OffReason::CloneGone { .. } }));
}

#[test]
fn desktop_and_loaded_web_changes_need_a_relaunch_but_docs_do_not() {
    let root = tempfile::tempdir().expect("dir");
    let (upstream, clone, first) = clone_of_upstream(root.path());
    let docs = commit(&upstream, "docs/guide.md", "guide", "docs");
    let web_only = commit(&upstream, "web/src/App.tsx", "x", "feat(web): x");
    let desktop = commit(&upstream, "crates/silt-desktop/src/main.rs", "fn main() {}", "feat(desktop): y");
    git(&clone, &["pull", "--quiet", "--ff-only"]);
    let source = Source::Local(clone);
    assert!(!check::desktop_differs(&source, &first, &docs));
    assert!(check::desktop_differs(&source, &docs, &web_only));
    assert!(check::desktop_differs(&source, &web_only, &desktop));
    assert!(!check::desktop_differs(&source, &desktop, &desktop));
    let unknown = Commit::parse("0123456789abcdef0123456789abcdef01234567").expect("hex");
    assert!(check::desktop_differs(&source, &unknown, &desktop));
}

#[test]
fn a_custom_source_compares_the_published_tip_and_only_toggles_its_own_branch() {
    let root = tempfile::tempdir().expect("dir");
    let (upstream, clone, first) = clone_of_upstream(root.path());
    let mut build = built(&clone, &first);
    assert!(check::set_branch(&build, true).is_err());
    git(&clone, &["remote", "set-url", "origin", "git@github.com:example/silt.git"]);
    git(&clone, &["switch", "-c", "personal"]);
    build.branch = Some("personal".into());
    let published = commit(&clone, "fix", "fix", "personal");
    git(&clone, &["update-ref", "refs/remotes/origin/published", published.as_str()]);
    git(&clone, &["branch", "--set-upstream-to=origin/published"]);
    let source = check::update_source(&build, false).expect("source");
    assert_eq!(source.repository.as_deref(), Some("example/silt"));
    assert_eq!(source.branch.as_deref(), Some("published"));
    assert!(source.custom && !source.enabled && source.divergence.is_none());
    check::set_branch(&build, true).expect("enable");
    commit(&upstream, "one", "a", "one");
    commit(&upstream, "two", "b", "two");
    commit(&clone, "local", "c", "not published");
    git(&clone, &["config", &format!("url.{}.insteadOf", upstream.display()), "https://github.com/Urcra/silt.git"]);
    let source = check::update_source(&build, true).expect("source");
    assert!(source.enabled);
    assert_eq!(source.divergence, Some(check::Divergence { ahead: 1, behind: 2 }));
    check::set_branch(&build, false).expect("disable");
    assert!(!check::update_source(&build, false).expect("source").enabled);
    git(&clone, &["switch", "main"]);
    assert!(check::set_branch(&build, true).is_err());
    build.branch = Some("main".into());
    git(&clone, &["remote", "set-url", "origin", "https://user@example.org/repo"]);
    assert_eq!(check::update_source(&build, false).expect("source").repository, None);
    git(&clone, &["remote", "set-url", "origin", "git@github.com:Urcra/silt.git"]);
    assert!(!check::update_source(&build, false).expect("source").custom);
}

#[test]
fn source_override_fetches_the_chosen_branch_and_preserves_git_tracking() {
    let root = tempfile::tempdir().expect("dir");
    let (upstream, clone, first) = clone_of_upstream(root.path());
    let build = built(&clone, &first);
    git(&upstream, &["switch", "-c", "my/fixes"]);
    let newest = commit(&upstream, "fix", "one", "fix");
    git(&clone, &["config", &format!("url.{}.insteadOf", upstream.display()), "https://github.com/example/silt.git"]);
    let choose = |repo: &str, branch: &str| check::set_source(&build, Some((repo.into(), branch.into())));
    choose("example/silt", "my/fixes").expect("valid override");
    let view = check::update_source(&build, false).expect("source");
    assert!(view.overridden);
    assert_eq!(view.repository.as_deref(), Some("example/silt"));
    assert_eq!(view.branch.as_deref(), Some("my/fixes"));
    for (repo, branch) in [
        ("example/silt", "missing"),
        ("example/silt", "bad:ref"),
        ("https://github.com/example/silt", "main"),
        ("../silt", "main"),
    ] {
        assert!(choose(repo, branch).is_err());
    }
    assert!(matches!(check::dev(&build, true), Availability::Behind{target,..} if target == newest));
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), first.as_str());
    assert_eq!(git(&clone, &["rev-parse", "--abbrev-ref", "@{upstream}"]), "origin/main");
    check::set_source(&build, None).expect("reset");
    assert_eq!(check::dev(&build, true), Availability::UpToDate);
    assert!(!check::update_source(&build, false).expect("source").overridden);
}
