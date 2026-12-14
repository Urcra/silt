//! The server holding the real-shaped store (ADR 0180): starting it, what
//! it holds in memory, the hosted app's answers (`/app/api`, the views the
//! daemon answers too) for its owner and two teammates, then several
//! brand-new machines pulling the whole store at once, and a live line
//! reaching all of them.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use serde_json::Value;

use super::multi::{Live, Machine, cpu, server_counts, server_holds, until};
use super::real_shape::{Picks, copy, resident};
use super::sync::{Browser, Server};
use crate::budgets::{
    APP_REAL_INBOX, APP_REAL_MRS, APP_REAL_OPEN_HEAVIEST, APP_REAL_OPEN_HEAVIEST_LET_GO, APP_REAL_OPEN_SMALL,
    APP_REAL_OPEN_TYPICAL, APP_REAL_PROJECTS, APP_REAL_SEARCH, APP_REAL_THREADS, APP_REAL_THREADS_OTHER, Measured, SERVER_FANOUT,
    SERVER_FANOUT_CPU, SERVER_FANOUT_MEMORY, SERVER_LIVE_FANOUT, SERVER_MEMORY_READ, SERVER_MEMORY_REAL, SERVER_START_REAL,
    median,
};
use crate::generate::{self, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

/// Machines pulling the whole store at once.
const CLIENTS: [&str; 4] = ["f0", "f1", "f2", "f3"];
const TEAMMATES: [&str; 2] = ["ana", "bo"];
const LIVE_PROBES: usize = 5;
/// As `real.search`'s.
const SEARCHED: &str = "frontier";

type Out = Vec<(&'static str, Measured)>;

pub async fn measure(silt: &Path, root: &Path, fixtures: &Path, profile: &Profile, scale: Scale) -> Result<Out, Exn<BenchError>> {
    let (data, generated) = generate::cached(fixtures, profile, scale, silt).await?;
    let picks = Picks::of(profile, &generated)?;
    let mut server = Server::start(silt, &root.join("server"))?;
    let mut out = Out::new();

    let mut a = Machine::new(silt, root, "a");
    copy(&data, &a.home.data)?;
    server.sign_in(&a.home, root, "a")?;
    let held = a.counts()?;
    a.start()?;
    server_holds(&server, &held).await?;
    let mut live = Live::start(&a, root).await?;
    server_holds(&server, &a.counts()?).await?;
    for teammate in TEAMMATES {
        add_user(silt, &server, teammate)?;
    }

    let started = server.restart()?;
    eprintln!("silt-bench: the server started holding the store in {started:.1?}");
    out.push((SERVER_START_REAL, Measured::Time(started)));
    out.push((SERVER_MEMORY_REAL, Measured::Bytes(resident(server.pid())?)));

    let owner = server.browser("owner").await?;
    let (threads, listed) = timed(&owner, "/app/api/threads").await?;
    out.push((APP_REAL_THREADS, Measured::Time(listed)));
    for (pick, name) in
        [(&picks.small, APP_REAL_OPEN_SMALL), (&picks.typical, APP_REAL_OPEN_TYPICAL), (&picks.heaviest, APP_REAL_OPEN_HEAVIEST)]
    {
        let id = app_id(&threads, &pick.id)?;
        let (_, opened) = timed(&owner, &format!("/app/api/threads/{id}/history?tail=50")).await?;
        out.push((name, Measured::Time(opened)));
    }
    out.push((APP_REAL_SEARCH, Measured::Time(timed(&owner, &format!("/app/api/search?q={SEARCHED}")).await?.1)));
    out.push((APP_REAL_INBOX, Measured::Time(timed(&owner, "/app/api/inbox").await?.1)));
    out.push((APP_REAL_MRS, Measured::Time(timed(&owner, "/app/api/mrs").await?.1)));
    out.push((APP_REAL_PROJECTS, Measured::Time(timed(&owner, "/app/api/projects").await?.1)));
    let mut others = Vec::new();
    for teammate in TEAMMATES {
        let browser = server.browser(teammate).await?;
        let (seen, listed) = timed(&browser, "/app/api/threads").await?;
        eprintln!("silt-bench: {teammate} sees {} threads", seen.as_array().map_or(0, Vec::len));
        if let Ok(id) = app_id(&seen, &picks.heaviest.id) {
            timed(&browser, &format!("/app/api/threads/{id}/history?tail=50")).await?;
        }
        others.push(listed);
    }
    out.push((APP_REAL_THREADS_OTHER, Measured::Time(median(others).expect("two teammates"))));
    out.push((SERVER_MEMORY_READ, Measured::Bytes(resident(server.pid())?)));

    let mut clients: Vec<Machine> = CLIENTS.iter().map(|name| Machine::new(silt, root, name)).collect();
    for client in &clients {
        server.sign_in(&client.home, root, client.name)?;
    }
    let want = server_counts(&server)?;
    let (pid, before) = (server.pid(), cpu(server.pid())?);
    for client in &mut clients {
        client.start()?;
    }
    let mut peak = 0;
    let all = until("every machine holding the store", super::multi::SYNC_TIMEOUT, || {
        let clients = &clients;
        let want = &want;
        peak = peak.max(resident(pid).unwrap_or(0));
        async move {
            Ok(clients
                .iter()
                .map(Machine::counts)
                .collect::<Result<Vec<_>, _>>()?
                .iter()
                .all(|have| super::multi::covers(have, want)))
        }
    })
    .await?;
    let busy = cpu(pid)? - before;
    eprintln!("silt-bench: {} machines pulled the store in {all:.1?}; the server ran {busy:.1?}", clients.len());
    out.push((SERVER_FANOUT, Measured::Time(all)));
    out.push((SERVER_FANOUT_CPU, Measured::CoreShare(busy.as_secs_f64() / all.as_secs_f64())));
    out.push((SERVER_FANOUT_MEMORY, Measured::Bytes(peak)));

    let mut lags = Vec::new();
    let receivers: Vec<&Machine> = clients.iter().collect();
    for _ in 0..LIVE_PROBES {
        let reached = live.time(&a, &receivers).await?;
        lags.push(reached.into_iter().max().unwrap_or(Duration::ZERO));
    }
    eprintln!("silt-bench: live lines from A to every machine: {lags:.1?}");
    out.push((SERVER_LIVE_FANOUT, Measured::Time(median(lags).expect("probed"))));

    for client in &mut clients {
        client.stop()?;
    }
    a.stop()?;

    // Nothing holds the heaviest family's room, as once the server has let
    // it go unused (ADR 0183), and the owner opens its thread again: its
    // first page doesn't need the room, what the page asks next does.
    server.restart()?;
    let owner = server.browser("owner").await?;
    let id = app_id(&threads, &picks.heaviest.id)?;
    let (_, opened) = timed(&owner, &format!("/app/api/threads/{id}/opened")).await?;
    out.push((APP_REAL_OPEN_HEAVIEST_LET_GO, Measured::Time(opened)));
    Ok(out)
}

/// An account on the server for a teammate, made as pairing a device
/// makes one.
fn add_user(silt: &Path, server: &Server, name: &str) -> Result<(), Exn<BenchError>> {
    let output = Command::new(silt)
        .args(["server", "pair", "--user", name, "--data"])
        .arg(&server.data)
        .output()
        .or_raise(|| BenchError(format!("cannot add {name}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(fail(format!("adding {name} failed: {}", String::from_utf8_lossy(&output.stderr))))
    }
}

async fn timed(browser: &Browser, path: &str) -> Result<(Value, Duration), Exn<BenchError>> {
    let start = Instant::now();
    let value: Value = browser.get(path).await?;
    Ok((value, start.elapsed()))
}

/// The hosted app's id for a thread the daemon named.
fn app_id(threads: &Value, thread: &str) -> Result<String, Exn<BenchError>> {
    threads
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|summary| summary["id"].as_str())
        .find(|id| id.ends_with(thread))
        .map(str::to_owned)
        .ok_or_else(|| fail(format!("the hosted app doesn't list thread {thread}")))
}
