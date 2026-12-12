//! The daemon started on the real-shaped store as after a reboot, the page
//! cache dropped (ADR 0178): to its first answer, its thread list, a
//! typical thread's first page and the files' side's first answer. And
//! `silt open --no-browser` as the desktop app runs it, until the UI's page
//! and its thread list are served: with no daemon and a cold cache, and with
//! the daemon running.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use silt_daemon::protocol::Request;

use super::real_shape::{Api, FIRST_PAGE, copy};
use crate::budgets::{
    Measured, OPEN_COLD, OPEN_WARM, START_COLD_ANSWER, START_COLD_FILES, START_COLD_PAGE, START_COLD_THREADS, median,
};
use crate::daemon::{Daemon, Home};
use crate::generate::{self, GeneratedThread, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

const STARTS: usize = 3;

pub async fn measure(
    silt: &Path,
    root: &Path,
    fixtures: &Path,
    profile: &Profile,
    scale: Scale,
) -> Result<Vec<(&'static str, Measured)>, Exn<BenchError>> {
    let (data, generated) = generate::cached(fixtures, profile, scale, silt).await?;
    let home = Home::new(silt, root);
    copy(&data, &home.data)?;
    let mut ordinary: Vec<&GeneratedThread> = generated.threads.iter().filter(|thread| thread.in_project).collect();
    ordinary.sort_by_key(|thread| thread.deltas);
    let typical = ordinary.get(ordinary.len() / 2).copied().ok_or_else(|| fail("the generated store has no threads"))?;
    let small = ordinary.get(ordinary.len() / 5).copied().unwrap_or(typical);
    // Settled once, so each start finds the store as a daemon left it.
    Daemon::stop(home.start()?)?;

    let how = drop_caches(&home.data)?;
    eprintln!("silt-bench: the page cache is dropped {how}");
    let (mut answer, mut listed, mut paged, mut files) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..STARTS {
        drop_caches(&home.data)?;
        let start = Instant::now();
        let mut daemon = home.spawn()?;
        daemon.ready()?;
        answer.push(start.elapsed());
        let api = web(&home)?;
        let small_stats = format!("/api/threads/{}/diff/stats", small.id);
        let page = format!("/api/threads/{}/{FIRST_PAGE}", typical.id);
        let (threads, opened, stats) = tokio::join!(api.get("/api/threads"), api.get(&page), api.get(&small_stats));
        listed.push(threads?.1 - start);
        paged.push(opened?.1 - start);
        files.push(stats?.1 - start);
        Daemon::stop(daemon)?;
    }

    drop_caches(&home.data)?;
    let start = Instant::now();
    let cold = open(&home, start).await?;
    let warm_start = Instant::now();
    let warm = open(&home, warm_start).await?;
    drop(home.request(&Request::Shutdown));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let at = |times: Vec<Duration>| Measured::Time(median(times).expect("measured"));
    Ok(vec![
        (START_COLD_ANSWER, at(answer)),
        (START_COLD_THREADS, at(listed)),
        (START_COLD_PAGE, at(paged)),
        (START_COLD_FILES, at(files)),
        (OPEN_COLD, Measured::Time(cold)),
        (OPEN_WARM, Measured::Time(warm)),
    ])
}

fn web(home: &Home) -> Result<Api, Exn<BenchError>> {
    let url = home.request(&Request::OpenWeb { cwd: None, once: false })?;
    Api::new(url.as_str().ok_or_else(|| fail(format!("the daemon gave no web address: {url}")))?)
}

/// `silt open --no-browser`, then the page it names and the thread list,
/// as the app loads them.
async fn open(home: &Home, start: Instant) -> Result<Duration, Exn<BenchError>> {
    let url = home.silt(Path::new("/"), &["open", "--no-browser"])?;
    let url = url.lines().rev().find(|line| line.contains("#token=")).ok_or_else(|| fail(format!("no address in {url}")))?;
    let api = Api::new(url)?;
    let page = reqwest::get(url.split_once('#').map_or(url, |(page, _)| page))
        .await
        .or_raise(|| BenchError("the UI's page isn't served".into()))?;
    if !page.status().is_success() {
        return Err(fail(format!("the UI's page answered {}", page.status())));
    }
    page.bytes().await.or_raise(|| BenchError("the UI's page isn't served".into()))?;
    let (_, listed) = api.get("/api/threads").await?;
    Ok(listed - start)
}

/// Drops the page cache: all of it where this may (as root on Linux), else
/// the data dir's and `silt`'s pages, which is what a start reads.
fn drop_caches(data: &Path) -> Result<&'static str, Exn<BenchError>> {
    let synced = Command::new("sync").status().is_ok_and(|status| status.success());
    if synced && fs::write("/proc/sys/vm/drop_caches", "3").is_ok() {
        return Ok("whole");
    }
    let mut files = Vec::new();
    collect(data, &mut files);
    if let Ok(exe) = std::env::current_exe() {
        files.push(exe.with_file_name("silt"));
    }
    let mut dropped = true;
    for file in files {
        let Ok(open) = fs::File::open(&file) else { continue };
        dropped &= silt_os::forget_cached(&open)
            .or_raise(|| BenchError(format!("cannot drop {} from the page cache", file.display())))?;
    }
    Ok(if dropped {
        "for the data dir and silt only, as this user can't drop it whole"
    } else {
        "nowhere: this OS can't be asked, so these starts are warm"
    })
}

fn collect(dir: &Path, into: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => collect(&entry.path(), into),
            Ok(kind) if kind.is_file() => into.push(entry.path()),
            _ => {}
        }
    }
}
