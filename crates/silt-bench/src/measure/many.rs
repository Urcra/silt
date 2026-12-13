//! A folder of many small files added to Silt (#820): from asking for its
//! thread until the Changes tab counts every file, as a new thread starts
//! one and as `silt track` records a session that already ran in it. The
//! files' side answers the Changes tab and the large-scan notices, so the
//! longest a notice waits meanwhile is how long the app looks frozen.
//! `SILT_BENCH_CHANGES_OPEN=1` also asks for the thread's stats all along,
//! as a page with the Changes tab open does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use serde_json::Value;
use silt_daemon::client;
use silt_daemon::protocol::{Request, Response};

use crate::budgets::{
    MANY_FILES_WAIT, MANY_RECORDED, MANY_START, MANY_TRACKED_COUNTED, MANY_TRACKED_FILES_WAIT, MANY_TRACKED_START, Measured,
};
use crate::daemon::Home;
use crate::fixtures::{TreeSize, many_files};
use crate::{BenchError, fail};

const TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// As the Changes tab asks again while counting goes on.
const ASKED_EVERY: Duration = Duration::from_millis(50);

pub fn measure(silt: &Path, root: &Path, size: TreeSize) -> Result<Vec<(&'static str, Measured)>, Exn<BenchError>> {
    let folder = root.join("folder");
    let files = size.shape().many_files;
    many_files(&folder, &size.shape()).or_raise(|| BenchError("cannot write the folder of many files".into()))?;
    let folder = silt_os::canonicalize(&folder).or_raise(|| BenchError("cannot resolve the folder".into()))?;
    let new = added(silt, &root.join("new"), &folder, files, false)?;
    let tracked = added(silt, &root.join("tracked"), &folder, files, true)?;
    Ok(vec![
        (MANY_START, Measured::Time(new.start)),
        (MANY_RECORDED, Measured::Time(new.counted)),
        (MANY_FILES_WAIT, Measured::Time(new.files_wait)),
        (MANY_TRACKED_START, Measured::Time(tracked.start)),
        (MANY_TRACKED_COUNTED, Measured::Time(tracked.counted)),
        (MANY_TRACKED_FILES_WAIT, Measured::Time(tracked.files_wait)),
    ])
}

struct Added {
    start: Duration,
    counted: Duration,
    files_wait: Duration,
}

/// A fresh daemon's thread for `folder`, from `StartSession` until its
/// files are recorded and its Changes tab counts what it should.
fn added(silt: &Path, root: &Path, folder: &Path, files: usize, existing: bool) -> Result<Added, Exn<BenchError>> {
    let home = Home::new(silt, root);
    let daemon = home.start()?;
    let notices = Notices::watch(home.socket());
    let begun = Instant::now();
    let request = Request::StartSession {
        cwd: folder.to_owned(),
        agent: "claude".into(),
        session_id: Some(uuid::Uuid::new_v4().to_string()),
        isolated: false,
        existing,
        cloud: None,
    };
    let started = match client::send(&home.socket(), &request, Some(TIMEOUT)) {
        Ok(Response::Ok { data }) => data,
        Ok(Response::Error { message }) => return Err(fail(format!("StartSession was refused: {message}"))),
        Err(error) => return Err(fail(format!("StartSession went unanswered: {error}"))),
    };
    let start = begun.elapsed();
    let thread = started["thread"].as_str().ok_or_else(|| fail("StartSession named no thread"))?.to_owned();
    // As a page with the Changes tab open asks again while files come in.
    let tab = std::env::var_os("SILT_BENCH_CHANGES_OPEN").map(|_| ChangesOpen::ask(home.socket(), thread.clone()));

    // What the page shows meanwhile: how many files are left to record,
    // which the agent's side answers from what the files' side last said.
    let mut shown: Vec<(Duration, u64)> = Vec::new();
    let recorded = loop {
        let behind = home.request(&Request::FilesBehind { thread: thread.clone() })?;
        let left = behind["files"].as_u64().unwrap_or(0);
        if shown.last().is_none_or(|&(_, last)| last != left) {
            shown.push((begun.elapsed(), left));
        }
        if left == 0 && !behind["looking"].as_bool().unwrap_or(false) {
            break begun.elapsed();
        }
        if begun.elapsed() > TIMEOUT {
            return Err(fail(format!("{left} files were still to record after {TIMEOUT:?}")));
        }
        std::thread::sleep(ASKED_EVERY);
    };
    // A new thread's files are its base, so its Changes tab counts none; a
    // session that already ran changed them all.
    let wanted = if existing { files as u64 } else { 0 };
    let counted = loop {
        let stats = home.request(&Request::DiffStats {
            thread: thread.clone(),
            turn: None,
            to_turn: None,
            base: None,
            hide_git: false,
            hide_others: false,
            page: silt_proto::view::StatsPage::default(),
        })?;
        let (counting, seen) = progress(&stats);
        if !counting && seen == wanted {
            break begun.elapsed();
        }
        if begun.elapsed() > TIMEOUT {
            return Err(fail(format!("the Changes tab counted {seen} of {wanted} files after {TIMEOUT:?}")));
        }
        std::thread::sleep(ASKED_EVERY);
    };
    let files_wait = notices.stop();
    if let Some(tab) = tab {
        eprintln!("silt-bench: the Changes tab asked {} times meanwhile", tab.stop());
    }
    daemon.stop()?;
    let how = if existing { "tracked" } else { "new" };
    let shown: Vec<_> = shown.iter().map(|(at, left)| format!("{left} at {}", Measured::Time(*at))).collect();
    eprintln!(
        "silt-bench: {files} files ({how}): started {}, recorded {}, counted {}, a notice waited {} at most; files left to record: {}",
        Measured::Time(start),
        Measured::Time(recorded),
        Measured::Time(counted),
        Measured::Time(files_wait),
        shown.join(", ")
    );
    Ok(Added { start, counted, files_wait })
}

fn progress(stats: &Value) -> (bool, u64) {
    (stats["counting"].as_bool().unwrap_or(false), stats["totals"]["files"].as_u64().unwrap_or(0))
}

/// Asks for the thread's stats again and again, as an open Changes tab
/// does as deltas arrive, counting the asks.
struct ChangesOpen {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<usize>,
}

impl ChangesOpen {
    fn ask(socket: PathBuf, thread: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut asked = 0;
            while !stopping.load(Ordering::Relaxed) {
                let request = Request::DiffStats {
                    thread: thread.clone(),
                    turn: None,
                    to_turn: None,
                    base: None,
                    hide_git: false,
                    hide_others: false,
                    page: silt_proto::view::StatsPage::default(),
                };
                if client::send(&socket, &request, Some(TIMEOUT)).is_ok() {
                    asked += 1;
                }
                std::thread::sleep(ASKED_EVERY);
            }
            asked
        });
        Self { stop, thread }
    }

    fn stop(self) -> usize {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap_or_default()
    }
}

/// Asks for the large-scan notices, as the page does, all through the
/// run, keeping the longest wait.
struct Notices {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<Duration>,
}

impl Notices {
    fn watch(socket: PathBuf) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut longest = Duration::ZERO;
            while !stopping.load(Ordering::Relaxed) {
                let asked = Instant::now();
                if client::send(&socket, &Request::LargeScans, Some(TIMEOUT)).is_ok() {
                    longest = longest.max(asked.elapsed());
                }
                std::thread::sleep(ASKED_EVERY);
            }
            longest
        });
        Self { stop, thread }
    }

    fn stop(self) -> Duration {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap_or_default()
    }
}
