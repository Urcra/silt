//! Moving work between machines on the real-shaped store (ADR 0180).
//! Machine A holds the store and pushes it to a server the first time.
//! Machine B is brand new: it lists A's threads, shows a small, a typical
//! and the heaviest one, and resumes each. Machine C, up to date, resumes
//! them after A's last turn, then again after a day offline while A worked
//! on. A live line on A is timed to B's open thread; C switches the UI to
//! itself, forks the heaviest thread, offers it back to A and merges it.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use serde_json::Value;
use silt_daemon::protocol::{MrSummary, Request, Resumed};

use super::daemon::{recorded, session_transcript};
use super::multi::{
    Live, Machine, clone_project, cpu, grow, machine_holds, projects_of, server_counts, server_holds, server_holds_within, until,
};
use super::real_shape::{Picks, copy};
use super::sync::{Server, quiet_agent};
use crate::budgets::{
    APP_REAL_MR, IDLE_SIGNED_IN, IDLE_SIGNED_IN_WAKEUPS, MULTI_CATCHUP, MULTI_FORK, MULTI_FORK_TURN, MULTI_LIVE, MULTI_MR_MERGE,
    MULTI_MR_OPEN, MULTI_MR_OPEN_SMALL, MULTI_MR_REACH, MULTI_MR_VIEW, MULTI_NEW_LISTED, MULTI_NEW_MEMORY, MULTI_NEW_OPEN_SYNCED,
    MULTI_NEW_RESUME_HEAVIEST, MULTI_NEW_RESUME_SMALL, MULTI_NEW_RESUME_TYPICAL, MULTI_NEW_SHOW_HEAVIEST, MULTI_NEW_SHOW_SMALL,
    MULTI_NEW_SHOW_TYPICAL, MULTI_NEW_SYNCED, MULTI_NEW_THREAD, MULTI_POLL, MULTI_PUSH_DAY, MULTI_PUSH_FIRST,
    MULTI_RESUME_BEHIND_HEAVIEST, MULTI_RESUME_BEHIND_SMALL, MULTI_RESUME_BEHIND_TYPICAL, MULTI_RESUME_CURRENT_HEAVIEST,
    MULTI_RESUME_CURRENT_SMALL, MULTI_RESUME_CURRENT_TYPICAL, MULTI_SWITCH, Measured, median,
};
use crate::fixtures::small_transcript;
use crate::generate::{self, GeneratedThread, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

/// Lines of a turn: a prompt, a few tool calls with their results, and an
/// answer.
const TURN_LINES: usize = 40;
/// A day's work on the thread handed off, and on each of `DAY_OTHERS`
/// other threads (ADR 0180).
const DAY_LINES: usize = 2_000;
const DAY_OTHER_LINES: usize = 200;
const DAY_OTHERS: usize = 20;
/// The longest a day's push may take before the scenario fails, at any scale.
const DAY_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const LIVE_PROBES: usize = 10;
const NEW_THREADS: usize = 6;
const SWITCHES: usize = 3;
/// How often the desktop app's All machines asks each other machine for
/// its threads (ADR 0136), and for how long it's measured.
const POLL_EVERY: Duration = Duration::from_secs(3);
const POLL_FOR: Duration = Duration::from_secs(15);
/// Longer than a pull's wait at the server, so each family's is answered
/// and asked again in it.
const REST_FOR: Duration = Duration::from_secs(30);
/// A daemon has settled once a second of it stays under this share.
const SETTLED_SHARE: f64 = 0.02;
const SETTLE_TIMEOUT: Duration = Duration::from_secs(60);

type Out = Vec<(&'static str, Measured)>;

pub async fn measure(silt: &Path, root: &Path, fixtures: &Path, profile: &Profile, scale: Scale) -> Result<Out, Exn<BenchError>> {
    let (data, generated) = generate::cached(fixtures, profile, scale, silt).await?;
    let picks = Picks::of(profile, &generated)?;
    let generated_dir = data.parent().expect("in the generated dir").to_owned();
    let server = Server::start(silt, &root.join("server"))?;
    let agent = quiet_agent(root)?;
    let mut out = Out::new();

    let mut a = Machine::new(silt, root, "a");
    copy(&data, &a.home.data)?;
    let projects = projects_of(&a.home.data).await?;
    server.sign_in(&a.home, root, "a")?;
    let held = a.counts()?;
    a.start()?;
    let pushed = server_holds(&server, &held).await?;
    eprintln!("silt-bench: A pushed {} deltas of {} families in {pushed:.1?}", super::multi::total(&held), held.len());
    out.push((MULTI_PUSH_FIRST, Measured::Time(pushed)));
    let mut live = Live::start(&a, root).await?;
    let a_listed = a.listed().await?;

    let three = [(&picks.small, 0), (&picks.typical, 1), (&picks.heaviest, 2)];
    let mut b = Machine::new(silt, root, "b");
    let b_clones = clones(&generated_dir, &projects, &b.root, &three)?;
    server.sign_in(&b.home, root, "b")?;
    let want = server_counts(&server)?;
    let start = Instant::now();
    b.start()?;
    until("B listing A's threads", super::multi::SYNC_TIMEOUT, || async { Ok(b.listed().await? >= a_listed) }).await?;
    out.push((MULTI_NEW_LISTED, Measured::Time(start.elapsed())));
    for (pick, which) in three {
        let total = a.page(&pick.id).await?["total"].as_u64();
        let (shown, resumed) = handoff(&b, pick, &b_clones, &agent, total).await?;
        let (show, resume) = [
            (MULTI_NEW_SHOW_SMALL, MULTI_NEW_RESUME_SMALL),
            (MULTI_NEW_SHOW_TYPICAL, MULTI_NEW_RESUME_TYPICAL),
            (MULTI_NEW_SHOW_HEAVIEST, MULTI_NEW_RESUME_HEAVIEST),
        ][which];
        out.push((show, Measured::Time(shown)));
        out.push((resume, Measured::Time(resumed)));
    }
    machine_holds(&b, &want).await?;
    out.push((MULTI_NEW_SYNCED, Measured::Time(start.elapsed())));
    let opened = Instant::now();
    b.page(&picks.typical.id).await?;
    out.push((MULTI_NEW_OPEN_SYNCED, Measured::Time(opened.elapsed())));
    out.push((MULTI_NEW_MEMORY, Measured::Bytes(b.memory()?)));

    let mut lags = Vec::new();
    for _ in 0..LIVE_PROBES {
        lags.extend(live.time(&a, &[&b]).await?);
    }
    eprintln!("silt-bench: live lines from A to B: {lags:.1?}");
    out.push((MULTI_LIVE, Measured::Time(median(lags).expect("probed"))));
    let mut new = Vec::new();
    for probe in 0..NEW_THREADS {
        new.push(super::multi::new_thread(&a, &b, root, probe).await?);
    }
    out.push((MULTI_NEW_THREAD, Measured::Time(median(new).expect("probed"))));

    // C catches up unmeasured, then A records a turn on each thread and
    // stops, and C takes them over with B, which held them, gone.
    let mut c = Machine::new(silt, root, "c");
    let c_clones = clones(&generated_dir, &projects, &c.root, &three)?;
    server.sign_in(&c.home, root, "c")?;
    c.start()?;
    machine_holds(&c, &server_counts(&server)?).await?;
    b.stop()?;
    a.stop()?;
    for (pick, _) in three {
        grow(&a.home.data, &pick.id, TURN_LINES).await?;
    }
    let held = a.counts()?;
    a.start()?;
    server_holds(&server, &held).await?;
    a.stop()?;
    machine_holds(&c, &server_counts(&server)?).await?;
    for ((pick, _), name) in
        three.into_iter().zip([MULTI_RESUME_CURRENT_SMALL, MULTI_RESUME_CURRENT_TYPICAL, MULTI_RESUME_CURRENT_HEAVIEST])
    {
        out.push((name, Measured::Time(resume(&c, pick, &c_clones, &agent)?)));
    }

    // A day: C goes offline, A works on, and C comes back.
    c.stop()?;
    for (pick, _) in three {
        grow(&a.home.data, &pick.id, DAY_LINES).await?;
    }
    for other in generated.threads.iter().filter(|thread| !three.iter().any(|(pick, _)| pick.id == thread.id)).take(DAY_OTHERS) {
        grow(&a.home.data, &other.id, DAY_OTHER_LINES).await?;
    }
    let held = a.counts()?;
    let start = Instant::now();
    a.start()?;
    // A day's push takes seconds; one that stalls fails with what's missing
    // rather than waiting as long as a whole store may take (#824).
    server_holds_within(&server, &held, DAY_TIMEOUT).await?;
    out.push((MULTI_PUSH_DAY, Measured::Time(start.elapsed())));
    let want = server_counts(&server)?;
    let start = Instant::now();
    c.start()?;
    for ((pick, _), name) in
        three.into_iter().zip([MULTI_RESUME_BEHIND_SMALL, MULTI_RESUME_BEHIND_TYPICAL, MULTI_RESUME_BEHIND_HEAVIEST])
    {
        out.push((name, Measured::Time(resume(&c, pick, &c_clones, &agent)?)));
    }
    machine_holds(&c, &want).await?;
    out.push((MULTI_CATCHUP, Measured::Time(start.elapsed())));

    out.push((MULTI_SWITCH, Measured::Time(switch(&c, &picks.heaviest).await?)));
    out.push((MULTI_POLL, Measured::CoreShare(polled(&a).await?)));
    let (share, wakeups) = at_rest(&a).await?;
    out.push((IDLE_SIGNED_IN, Measured::CoreShare(share)));
    out.push((IDLE_SIGNED_IN_WAKEUPS, Measured::Rate(wakeups)));

    let small = merge_request(&c, &picks.small, &c_clones).await?;
    out.push((MULTI_MR_OPEN_SMALL, Measured::Time(small.opened)));
    let Opened { fork, mr, opened } = merge_request(&c, &picks.heaviest, &c_clones).await?;
    out.push((MULTI_FORK, Measured::Time(fork)));
    out.push((MULTI_MR_OPEN, Measured::Time(opened)));
    let project = projects.get(&picks.heaviest.id).ok_or_else(|| fail("the heaviest thread is in no generated project"))?;
    out.push((MULTI_FORK_TURN, Measured::Time(whole_tree_turn(&c, &generated_dir, project).await?)));
    let reached = until("A listing the merge request", Duration::from_secs(300), || async {
        Ok(a.api()?.get("/api/mrs").await?.0.to_string().contains(&mr))
    })
    .await?;
    out.push((MULTI_MR_REACH, Measured::Time(reached)));
    out.push((MULTI_MR_VIEW, Measured::Time(a.api()?.time(&format!("/api/mrs/{mr}")).await?)));
    let app = server.browser("owner").await?;
    let start = Instant::now();
    app.get::<Value>(&format!("/app/api/mrs/{mr}")).await?;
    out.push((APP_REAL_MR, Measured::Time(start.elapsed())));
    let start = Instant::now();
    c.home.request(&Request::MrApprove { mr, keep: std::collections::BTreeMap::default() })?;
    out.push((MULTI_MR_MERGE, Measured::Time(start.elapsed())));

    a.stop()?;
    c.stop()?;
    Ok(out)
}

/// Clones of the projects the threads are in, on another machine.
fn clones(
    generated: &Path,
    projects: &HashMap<String, String>,
    root: &Path,
    threads: &[(&GeneratedThread, usize)],
) -> Result<HashMap<String, PathBuf>, Exn<BenchError>> {
    let mut made: HashMap<String, PathBuf> = HashMap::new();
    for (thread, _) in threads {
        let project = projects.get(&thread.id).ok_or_else(|| fail(format!("thread {} is in no generated project", thread.id)))?;
        if !made.contains_key(project) {
            let clone = clone_project(generated, project, &root.join("projects").join(project))?;
            made.insert(project.clone(), clone);
        }
    }
    Ok(projects.iter().filter_map(|(thread, project)| made.get(project).map(|clone| (thread.clone(), clone.clone()))).collect())
}

/// From a person asking for `thread` on `machine`: how long until its
/// first page is as long as on the machine it came from, and until its
/// agent could go on.
async fn handoff(
    machine: &Machine,
    thread: &GeneratedThread,
    clones: &HashMap<String, PathBuf>,
    agent: &Path,
    total: Option<u64>,
) -> Result<(Duration, Duration), Exn<BenchError>> {
    let start = Instant::now();
    let command = resume_command(machine, thread, clones, agent)?;
    let resumed = tokio::task::spawn_blocking(move || run(command).map(|()| start.elapsed()));
    let shown = until("the thread shown whole", super::multi::SYNC_TIMEOUT, || async {
        Ok(machine.page(&thread.id).await?["total"].as_u64() >= total)
    })
    .await?;
    let resumed = resumed.await.or_raise(|| BenchError("the resume didn't finish".into()))??;
    Ok((shown, resumed))
}

fn resume(
    machine: &Machine,
    thread: &GeneratedThread,
    clones: &HashMap<String, PathBuf>,
    agent: &Path,
) -> Result<Duration, Exn<BenchError>> {
    let command = resume_command(machine, thread, clones, agent)?;
    let start = Instant::now();
    run(command)?;
    Ok(start.elapsed())
}

fn resume_command(
    machine: &Machine,
    thread: &GeneratedThread,
    clones: &HashMap<String, PathBuf>,
    agent: &Path,
) -> Result<std::process::Command, Exn<BenchError>> {
    let clone = clones.get(&thread.id).ok_or_else(|| fail(format!("no clone for thread {}", thread.id)))?;
    let mut command = machine.home.command(clone);
    command.args(["resume", &thread.id]).env("SILT_CLAUDE_BIN", agent);
    Ok(command)
}

fn run(mut command: std::process::Command) -> Result<(), Exn<BenchError>> {
    let output = command.output().or_raise(|| BenchError("cannot run silt resume".into()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(fail(format!("silt resume failed: {}", String::from_utf8_lossy(&output.stderr).trim())))
    }
}

/// The window switched to `machine`, whose daemon runs: what its sidebar
/// asks for (`Sidebar.tsx`) and the thread it shows, all at once, until the
/// last answers; the median of a few.
async fn switch(machine: &Machine, thread: &GeneratedThread) -> Result<Duration, Exn<BenchError>> {
    let api = machine.api()?;
    let page = format!("/api/threads/{}/history?tail=50", thread.id);
    let mut times = Vec::new();
    for _ in 0..SWITCHES {
        let start = Instant::now();
        let (status, threads, projects, inbox, page) = tokio::join!(
            api.get("/api/status"),
            api.get("/api/threads"),
            api.get("/api/projects"),
            api.get("/api/inbox"),
            api.get(&page)
        );
        let last = [status?.1, threads?.1, projects?.1, inbox?.1, page?.1].into_iter().max().expect("five answers");
        times.push(last - start);
    }
    Ok(median(times).expect("switched"))
}

/// The share of a core `machine`'s daemon spends while All machines asks
/// it for its threads as the desktop app does.
async fn polled(machine: &Machine) -> Result<f64, Exn<BenchError>> {
    let pid = machine.pid()?;
    let api = machine.api()?;
    let before = cpu(pid)?;
    let start = Instant::now();
    while start.elapsed() < POLL_FOR {
        api.get("/api/threads").await?;
        tokio::time::sleep(POLL_EVERY).await;
    }
    Ok(cpu(pid)?.saturating_sub(before).as_secs_f64() / start.elapsed().as_secs_f64())
}

/// The share of a core `machine`'s daemon uses, signed in and caught up,
/// once it has settled, and the times a second its threads are woken.
async fn at_rest(machine: &Machine) -> Result<(f64, f64), Exn<BenchError>> {
    let pid = machine.pid()?;
    let deadline = Instant::now() + SETTLE_TIMEOUT;
    let mut quiet = 0;
    while quiet < 2 && Instant::now() < deadline {
        let before = cpu(pid)?;
        tokio::time::sleep(Duration::from_secs(1)).await;
        quiet = if cpu(pid)?.saturating_sub(before).as_secs_f64() < SETTLED_SHARE { quiet + 1 } else { 0 };
    }
    let before = super::scheduled(pid)?;
    tokio::time::sleep(REST_FOR).await;
    let after = super::scheduled(pid)?;
    let seconds = REST_FOR.as_secs_f64();
    #[expect(clippy::cast_precision_loss, reason = "counts over half a minute")]
    let (ran, woken) =
        (after.ran_ns.saturating_sub(before.ran_ns) as f64 / 1e9, after.slices.saturating_sub(before.slices) as f64);
    Ok((ran / seconds, woken / seconds))
}

/// A fork offered back, and how long its steps took.
struct Opened {
    fork: Duration,
    mr: String,
    opened: Duration,
}

/// How long an agent's first turn in a fork goes on, from the fork, and
/// how often it writes a file.
const FIRST_TURN: Duration = Duration::from_secs(3);
const FIRST_TURN_EVERY: Duration = Duration::from_millis(300);

/// Forks `thread` on `machine`, changes a file in the fork and offers it
/// back.
async fn merge_request(
    machine: &Machine,
    thread: &GeneratedThread,
    clones: &HashMap<String, PathBuf>,
) -> Result<Opened, Exn<BenchError>> {
    let clone = clones.get(&thread.id).ok_or_else(|| fail(format!("no clone for thread {}", thread.id)))?;
    let request =
        Request::Fork { thread: thread.id.clone(), cwd: clone.clone(), here: false, agent: None, private: false, turn: None };
    let start = Instant::now();
    let forked: Resumed = decode(machine.home.request(&request)?)?;
    let fork = start.elapsed();
    let file = "bench-fork.rs";
    fs::write(forked.checkout.join(file), "pub fn forked() {}\n").or_raise(|| BenchError("cannot change the fork".into()))?;
    until("the fork's change recorded", Duration::from_secs(120), || async {
        let diff = machine.home.request(&Request::Diff {
            thread: forked.thread.clone(),
            turn: None,
            to_turn: None,
            base: None,
            files: None,
            path: None,
            hide_git: false,
            hide_others: false,
        })?;
        Ok(diff.as_str().is_some_and(|diff| diff.contains(file)))
    })
    .await?;
    // Opened as a person would, a moment after the change, not while its
    // watcher may still be hearing of it.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let opening = Request::MrCreate {
        thread: Some(forked.thread.clone()),
        cwd: forked.checkout.clone(),
        title: Some("A change from the fork".into()),
        summary: Some("Adds bench-fork.rs".into()),
    };
    let start = Instant::now();
    let mr: MrSummary = decode(machine.home.request(&opening)?)?;
    Ok(Opened { fork, mr: mr.id, opened: start.elapsed() })
}

/// A thread started on `machine` with `silt track` in a clone of `project`
/// of its own, holding the whole tree as a thread started in a project
/// does (the generated threads hold only what their agents made), then
/// forked: the slowest hook of an agent's first turn in the fork.
async fn whole_tree_turn(machine: &Machine, generated: &Path, project: &str) -> Result<Duration, Exn<BenchError>> {
    const SESSION: &str = "11fe0000-0000-4000-8000-0000000f04c0";
    let repo = clone_project(generated, project, &machine.root.join("whole-tree"))?;
    let transcript = session_transcript(&machine.home, &repo, SESSION);
    small_transcript(&transcript, &repo, 3).or_raise(|| BenchError("cannot write the whole tree's transcript".into()))?;
    let length = fs::metadata(&transcript).or_raise(|| BenchError("cannot read the whole tree's transcript".into()))?.len();
    let tracked = machine.home.silt(&repo, &["track"])?;
    recorded(&machine.home, SESSION, length).await?;
    let thread = tracked.split_whitespace().last().ok_or_else(|| fail(format!("no thread in {tracked:?}")))?.to_owned();
    let request = Request::Fork { thread, cwd: repo, here: false, agent: None, private: false, turn: None };
    let forked: Resumed = decode(machine.home.request(&request)?)?;
    first_turn(machine, &forked).await
}

/// An agent's first turn in `forked`, as it starts: its prompt, a file
/// written and its tool's end every [`FIRST_TURN_EVERY`] for
/// [`FIRST_TURN`] from the fork, and its end; the slowest hook's answer.
async fn first_turn(machine: &Machine, forked: &Resumed) -> Result<Duration, Exn<BenchError>> {
    let session = forked
        .session_id
        .clone()
        .or_else(|| match &forked.start {
            Some(silt_daemon::protocol::AgentStart::Resume { id }) => Some(id.clone()),
            Some(silt_daemon::protocol::AgentStart::Primed { id, .. }) => id.clone(),
            None => None,
        })
        .ok_or_else(|| fail("the fork has no agent session to take a turn in"))?;
    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut hook = |event: &str, tool: usize, file: Option<&Path>| -> Result<(), Exn<BenchError>> {
        let input = serde_json::json!({
            "session_id": session,
            "hook_event_name": event,
            "prompt": "go on in the fork",
            "tool_name": "Write",
            "tool_use_id": format!("toolu_fork_{tool}"),
            "tool_input": { "file_path": file },
        });
        let asked = Instant::now();
        machine.home.request(&Request::Hook { event: event.to_owned(), input })?;
        slowest = slowest.max(asked.elapsed());
        Ok(())
    };
    hook("UserPromptSubmit", 0, None)?;
    let mut tool = 0;
    while started.elapsed() < FIRST_TURN {
        tool += 1;
        let file = forked.checkout.join(format!("bench-turn-{tool}.rs"));
        hook("PreToolUse", tool, Some(&file))?;
        fs::write(&file, format!("pub fn turn{tool}() {{}}\n")).or_raise(|| BenchError("the agent can't write".into()))?;
        hook("PostToolUse", tool, Some(&file))?;
        tokio::time::sleep(FIRST_TURN_EVERY).await;
    }
    hook("Stop", tool, None)?;
    Ok(slowest)
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Exn<BenchError>> {
    serde_json::from_value(value).or_raise(|| BenchError("the daemon answered something unexpected".into()))
}
