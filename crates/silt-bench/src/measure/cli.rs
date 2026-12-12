//! The `silt` commands people run often, on the real-shaped store
//! (ADR 0178): listing, showing, a heavy thread's history, a diff and a
//! search with the daemon running; listing with none, which starts one;
//! `silt claude`, `silt fork` and `silt resume` until Claude Code is
//! started, with and without a daemon; and `silt import` of a large
//! existing session into that store.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use exn::{Exn, ResultExt};
use serde_json::Value;
use silt_daemon::protocol::Request;

use super::busy::fake_claude;
use super::daemon::{place, session_transcript};
use super::real_shape::copy;
use crate::budgets::{
    CLI_CLAUDE, CLI_CLAUDE_NODAEMON, CLI_DIFF, CLI_FORK, CLI_HISTORY, CLI_IMPORT, CLI_LOG, CLI_LOG_NODAEMON, CLI_RESUME,
    CLI_SEARCH, CLI_SHOW, Measured, median,
};
use crate::daemon::{Daemon, Home};
use crate::fixtures::{Fixtures, write_repo};
use crate::generate::{self, GeneratedThread, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

const RUNS: usize = 3;
const SEARCHED: &str = "frontier";
const IMPORTED: &str = "5e1f0000-0000-4000-8000-0000000000cc";

pub async fn measure(
    silt: &Path,
    root: &Path,
    fixtures: &Fixtures,
    profile: &Profile,
    scale: Scale,
) -> Result<Vec<(&'static str, Measured)>, Exn<BenchError>> {
    let (data, generated) = generate::cached(fixtures.root(), profile, scale, silt).await?;
    let home = Home::new(silt, root);
    copy(&data, &home.data)?;
    let fake = fake_claude(silt)?;
    let mut ordinary: Vec<&GeneratedThread> = generated.threads.iter().filter(|thread| thread.in_project).collect();
    ordinary.sort_by_key(|thread| thread.deltas);
    let typical = ordinary.get(ordinary.len() / 2).copied().ok_or_else(|| fail("the generated store has no threads"))?;
    let heaviest = generated.threads.first().ok_or_else(|| fail("the generated store has no threads"))?;
    let repo = root.join("repo");
    write_repo(&repo, 100).or_raise(|| BenchError("cannot write the repository".into()))?;
    let repo = silt_os::canonicalize(&repo).or_raise(|| BenchError("cannot resolve the repository".into()))?;
    let mut measured = Vec::new();

    let daemon = home.start()?;
    // Both sides answered once: the commands are what's measured.
    home.request(&Request::Threads)?;
    home.silt(&repo, &["diff", &typical.id])?;
    for (name, args) in [
        (CLI_LOG, vec!["log"]),
        (CLI_SHOW, vec!["show", &typical.id]),
        (CLI_HISTORY, vec!["history", &heaviest.id, "--limit", "50"]),
        (CLI_DIFF, vec!["diff", &typical.id]),
        (CLI_SEARCH, vec!["search", SEARCHED]),
    ] {
        let mut times = Vec::new();
        for _ in 0..RUNS {
            let start = Instant::now();
            home.silt(&repo, &args)?;
            times.push(start.elapsed());
        }
        measured.push((name, Measured::Time(median(times).expect("measured"))));
    }

    let mut times = Vec::new();
    for run in 0..RUNS {
        times.push(agent_started(&home, &fake, &repo, &["claude"], root, &format!("claude{run}"))?);
    }
    measured.push((CLI_CLAUDE, Measured::Time(median(times).expect("measured"))));
    let listed = home.request(&Request::Threads)?;
    let project = |thread: &GeneratedThread| clone_of(&listed, thread, &data, root);
    let forked = project(typical).and_then(|clone| agent_started(&home, &fake, &clone, &["fork", &typical.id], root, "fork"));
    report("fork", &forked);
    let resumed =
        project(heaviest).and_then(|clone| agent_started(&home, &fake, &clone, &["resume", &heaviest.id], root, "resume"));
    report("resume", &resumed);

    let transcript = fixtures.transcript().or_raise(|| BenchError("cannot write the transcript".into()))?;
    let earlier = root.join("earlier");
    write_repo(&earlier, 10).or_raise(|| BenchError("cannot write the repository".into()))?;
    let earlier = silt_os::canonicalize(&earlier).or_raise(|| BenchError("cannot resolve the repository".into()))?;
    place(&transcript, &session_transcript(&home, &earlier, IMPORTED))?;
    let start = Instant::now();
    home.silt(&earlier, &["import", "--agent", "claude"])?;
    measured.push((CLI_IMPORT, Measured::Time(start.elapsed())));
    Daemon::stop(daemon)?;

    let start = Instant::now();
    home.silt(&repo, &["log"])?;
    measured.push((CLI_LOG_NODAEMON, Measured::Time(start.elapsed())));
    stop(&home)?;
    let cold = agent_started(&home, &fake, &repo, &["claude"], root, "claude-cold")?;
    measured.push((CLI_CLAUDE_NODAEMON, Measured::Time(cold)));
    stop(&home)?;

    if let Ok(forked) = forked {
        measured.push((CLI_FORK, Measured::Time(forked)));
    }
    if let Ok(resumed) = resumed {
        measured.push((CLI_RESUME, Measured::Time(resumed)));
    }
    Ok(measured)
}

/// A clone of the thread's project, as its owner would have one: the
/// generated project's clone copied into the run, its origin kept.
fn clone_of(listed: &Value, thread: &GeneratedThread, data: &Path, root: &Path) -> Result<PathBuf, Exn<BenchError>> {
    let repo = listed
        .as_array()
        .into_iter()
        .flatten()
        .find(|summary| summary["id"].as_str() == Some(&thread.id))
        .and_then(|summary| summary["repo"].as_str())
        .ok_or_else(|| fail(format!("the daemon doesn't list thread {}", thread.id)))?;
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let source = data.parent().expect("in the generated dir").join("projects").join(name);
    let clone = root.join("clones").join(name);
    if !clone.exists() {
        let failed = || BenchError(format!("cannot clone {}", source.display()));
        let status =
            std::process::Command::new("git").args(["clone", "-q"]).arg(&source).arg(&clone).status().or_raise(failed)?;
        let origin = format!("https://{repo}.git");
        let set = std::process::Command::new("git")
            .args(["remote", "set-url", "origin", &origin])
            .current_dir(&clone)
            .status()
            .or_raise(failed)?;
        if !status.success() || !set.success() {
            return Err(fail(format!("cannot clone {}", source.display())));
        }
    }
    silt_os::canonicalize(&clone).or_raise(|| BenchError("cannot resolve a clone".into()))
}

fn report(what: &str, result: &Result<Duration, Exn<BenchError>>) {
    if let Err(error) = result {
        eprintln!("silt-bench: `silt {what}` failed, and isn't measured: {error:?}");
    }
}

fn stop(home: &Home) -> Result<(), Exn<BenchError>> {
    drop(home.request(&Request::Shutdown));
    let deadline = Instant::now() + Duration::from_secs(30);
    while home.request(&Request::Ping).is_ok() {
        if Instant::now() > deadline {
            return Err(fail("the daemon didn't stop when asked"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Runs `silt <args>` with the stand-in for Claude Code, which starts and
/// ends its session at once, and returns how long until it was started.
fn agent_started(
    home: &Home,
    fake: &Path,
    cwd: &Path,
    args: &[&str],
    root: &Path,
    label: &str,
) -> Result<Duration, Exn<BenchError>> {
    let times: PathBuf = root.join(format!("{label}.times"));
    let log = root.join(format!("{label}.log"));
    let failed = || BenchError(format!("cannot run silt {}", args.join(" ")));
    let out = fs::File::create(&log).or_raise(failed)?;
    let err = out.try_clone().or_raise(failed)?;
    let started = SystemTime::now();
    let status = home
        .command(cwd)
        .args(args)
        .env("SILT_CLAUDE_BIN", fake)
        .env("FAKE_SCRIPT", "load")
        .env("FAKE_TURNS", "0")
        .env("FAKE_HOOK_TIMES", &times)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .status()
        .or_raise(failed)?;
    if !status.success() {
        return Err(fail(format!(
            "silt {} exited with {status}: {}",
            args.join(" "),
            fs::read_to_string(&log).unwrap_or_default().trim()
        )));
    }
    let exec = fs::read_to_string(&times)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|record| record["event"] == "exec")
        .and_then(|record| record["at"].as_u64())
        .ok_or_else(|| fail(format!("silt {} never started Claude Code", args.join(" "))))?;
    let since = started.duration_since(UNIX_EPOCH).unwrap_or_default();
    Ok(Duration::from_millis(exec).saturating_sub(since))
}
