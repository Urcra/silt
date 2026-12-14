mod acp;
mod blobs;
mod busy;
mod capture;
mod churn;
mod cli;
mod cold;
mod daemon;
mod handoff;
mod hook;
mod hosted;
mod idle;
mod many;
mod multi;
mod pages;
mod real_shape;
mod rescan;
mod sides;
mod sync;
mod tree;

use std::path::Path;

use exn::{Exn, ResultExt};

pub(crate) use self::daemon::{cpu_ns, scheduled};
pub(crate) use self::real_shape::store;
use crate::BenchError;
use crate::budgets::{
    ACP_PROMPT, ACP_START, BUSY_AGENT_EVENT, BUSY_CHANGES, BUSY_FILES_EVENT, BUSY_GROWTH, BUSY_HOOK, BUSY_HOOK_MAX, BUSY_IDLE,
    BUSY_LIVE, BUSY_MEMORY, BUSY_OPEN, BUSY_RETAINED, BUSY_SETTLE, BUSY_THREADS, BUSY_WAL, CHURN_FILES_EVENT, CHURN_MEMORY,
    CHURN_PROMPT, CHURN_SETTLE, CHURN_TOOL, CHURN_WAIT, CLI_CLAUDE, CLI_CLAUDE_NODAEMON, CLI_DIFF, CLI_FORK, CLI_HISTORY,
    CLI_IMPORT, CLI_LOG, CLI_LOG_NODAEMON, CLI_RESUME, CLI_SEARCH, CLI_SHOW, IDLE_CPU, IDLE_GROWTH, OPEN_COLD, OPEN_WARM,
    START_COLD_ANSWER, START_COLD_FILES, START_COLD_PAGE, START_COLD_THREADS,
};
use crate::budgets::{
    AGENT_EVENT, APP_HISTORY, APP_THREADS, BLOB_RANGE, BLOB_READ, BLOB_SIZE, BLOB_STORE, CAPTURE_VIEW_WAIT, CHECKOUT_RESCAN,
    DAEMON_IDLE, DAEMON_READY, DAEMON_STARTUP, DOC_REPLAY, FILES_EVENT, FOLDER_DISK, FOLDER_MEMORY, FOLDER_RESTART, FOLDER_START,
    FOLDER_VIEW, IMPORT_SESSION, MANY_FILES_WAIT, MANY_RECORDED, MANY_START, MANY_TRACKED_COUNTED, MANY_TRACKED_FILES_WAIT,
    MANY_TRACKED_START, Measured, PAGE_FOLD, REAL_CHANGES_HEAVIEST, REAL_CHANGES_SMALL, REAL_CHANGES_TYPICAL, REAL_IDLE,
    REAL_INBOX, REAL_MEMORY, REAL_MEMORY_HEAVIEST, REAL_MEMORY_PEAK, REAL_MEMORY_SETTLED, REAL_MEMORY_UPGRADED,
    REAL_OPEN_HEAVIEST, REAL_OPEN_HEAVIEST_WARM, REAL_OPEN_LONGEST, REAL_OPEN_SMALL, REAL_OPEN_SMALL_WARM, REAL_OPEN_TYPICAL,
    REAL_OPEN_TYPICAL_WARM, REAL_PROJECTS, REAL_SEARCH, REAL_SEARCH_THREADS, REAL_SEARCH_UPGRADED, REAL_START_AGENT,
    REAL_START_FILES, REAL_THREADS, RECORD_HOOK, RECORD_HOOK_DAEMONLESS, RECORD_IMPORT, REPO_DISK, REPO_MEMORY, REPO_RESTART,
    REPO_START, REPO_VIEW, SHEET_EVAL, STORE_SIZE, SYNC_PULL, SYNC_PUSH,
};
// More than one machine, and the server (ADR 0180).
use crate::budgets::{
    APP_REAL_INBOX, APP_REAL_MR, APP_REAL_MRS, APP_REAL_OPEN_HEAVIEST, APP_REAL_OPEN_HEAVIEST_LET_GO, APP_REAL_OPEN_SMALL,
    APP_REAL_OPEN_TYPICAL, APP_REAL_PROJECTS, APP_REAL_SEARCH, APP_REAL_THREADS, APP_REAL_THREADS_OTHER, IDLE_SIGNED_IN,
    IDLE_SIGNED_IN_WAKEUPS, MULTI_CATCHUP, MULTI_FORK, MULTI_FORK_TURN, MULTI_LIVE, MULTI_MR_MERGE, MULTI_MR_OPEN,
    MULTI_MR_OPEN_SMALL, MULTI_MR_REACH, MULTI_MR_VIEW, MULTI_NEW_LISTED, MULTI_NEW_MEMORY, MULTI_NEW_OPEN_SYNCED,
    MULTI_NEW_RESUME_HEAVIEST, MULTI_NEW_RESUME_SMALL, MULTI_NEW_RESUME_TYPICAL, MULTI_NEW_SHOW_HEAVIEST, MULTI_NEW_SHOW_SMALL,
    MULTI_NEW_SHOW_TYPICAL, MULTI_NEW_SYNCED, MULTI_NEW_THREAD, MULTI_POLL, MULTI_PUSH_DAY, MULTI_PUSH_FIRST,
    MULTI_RESUME_BEHIND_HEAVIEST, MULTI_RESUME_BEHIND_SMALL, MULTI_RESUME_BEHIND_TYPICAL, MULTI_RESUME_CURRENT_HEAVIEST,
    MULTI_RESUME_CURRENT_SMALL, MULTI_RESUME_CURRENT_TYPICAL, MULTI_SWITCH, SERVER_FANOUT, SERVER_FANOUT_CPU,
    SERVER_FANOUT_MEMORY, SERVER_LIVE_FANOUT, SERVER_MEMORY_READ, SERVER_MEMORY_REAL, SERVER_START_REAL,
};
use crate::fixtures::{Fixtures, TreeSize};
use crate::generate::Scale;
use crate::shape::Profile;

/// How a run is set up beyond its fixtures.
pub struct Options<'a> {
    /// Leave each scenario's data dir and checkouts in /tmp.
    pub keep: bool,
    pub trees: TreeSize,
    /// The real-shaped store's profile and scale (ADR 0175).
    pub profile: &'a Profile,
    pub scale: Scale,
    /// The memory each measured real-shaped daemon is held to, if any.
    pub daemon_memory: Option<u64>,
}

/// A set of budgets measured together, on the same setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    Hook,
    Rescan,
    Daemon,
    Sync,
    Pages,
    Capture,
    /// The daemon's two sides while a command moves thousands of files.
    Sides,
    /// A new thread in a large git repository out of sync with git.
    LargeRepo,
    /// A new thread in a folder of large files with no commits.
    LargeFolder,
    /// A folder of many small files with no commits, until it's counted.
    ManyFiles,
    Blobs,
    /// A store shaped like one person's real use (ADR 0175).
    RealShape,
    /// Several agents recording at once on that store (ADR 0178).
    Busy,
    /// A person's `git checkout` of thousands of files in a watched checkout.
    Churn,
    /// The daemon and `silt open` started with the page cache dropped.
    Cold,
    /// The `silt` commands people run, on the real-shaped store.
    Cli,
    /// A thread with an ACP agent started and prompted from the web UI.
    Acp,
    /// The daemon left alone for a minute on the real-shaped store.
    Idle,
    /// That store moving between machines through a server (ADR 0180).
    Handoff,
    /// A server holding that store, for several people and machines (ADR 0180).
    Hosted,
}

impl Scenario {
    pub const ALL: [Self; 20] = [
        Self::Hook,
        Self::Rescan,
        Self::Daemon,
        Self::Sync,
        Self::Pages,
        Self::Capture,
        Self::Sides,
        Self::LargeRepo,
        Self::LargeFolder,
        Self::ManyFiles,
        Self::Blobs,
        Self::RealShape,
        Self::Busy,
        Self::Churn,
        Self::Cold,
        Self::Cli,
        Self::Acp,
        Self::Idle,
        Self::Handoff,
        Self::Hosted,
    ];

    pub fn budgets(self) -> &'static [&'static str] {
        match self {
            Self::Hook => &[RECORD_HOOK, RECORD_HOOK_DAEMONLESS],
            Self::Rescan => &[CHECKOUT_RESCAN],
            Self::Daemon => &[RECORD_IMPORT, STORE_SIZE, IMPORT_SESSION, DAEMON_STARTUP, DAEMON_READY, DAEMON_IDLE],
            Self::Sync => &[SYNC_PUSH, SYNC_PULL, APP_THREADS, APP_HISTORY],
            Self::Pages => &[PAGE_FOLD, DOC_REPLAY, SHEET_EVAL],
            Self::Capture => &[CAPTURE_VIEW_WAIT],
            Self::Sides => &[AGENT_EVENT, FILES_EVENT],
            Self::LargeRepo => &[REPO_START, REPO_MEMORY, REPO_DISK, REPO_VIEW, REPO_RESTART],
            Self::LargeFolder => &[FOLDER_START, FOLDER_MEMORY, FOLDER_DISK, FOLDER_VIEW, FOLDER_RESTART],
            Self::ManyFiles => {
                &[MANY_START, MANY_RECORDED, MANY_FILES_WAIT, MANY_TRACKED_START, MANY_TRACKED_COUNTED, MANY_TRACKED_FILES_WAIT]
            }
            Self::Blobs => &[BLOB_SIZE, BLOB_STORE, BLOB_READ, BLOB_RANGE],
            Self::RealShape => &[
                REAL_START_AGENT,
                REAL_START_FILES,
                REAL_OPEN_SMALL,
                REAL_OPEN_SMALL_WARM,
                REAL_OPEN_TYPICAL,
                REAL_OPEN_TYPICAL_WARM,
                REAL_OPEN_HEAVIEST,
                REAL_OPEN_HEAVIEST_WARM,
                REAL_OPEN_LONGEST,
                REAL_CHANGES_SMALL,
                REAL_CHANGES_TYPICAL,
                REAL_CHANGES_HEAVIEST,
                REAL_THREADS,
                REAL_PROJECTS,
                REAL_SEARCH,
                REAL_SEARCH_THREADS,
                REAL_SEARCH_UPGRADED,
                REAL_MEMORY_UPGRADED,
                REAL_INBOX,
                REAL_MEMORY,
                REAL_MEMORY_HEAVIEST,
                REAL_MEMORY_PEAK,
                REAL_MEMORY_SETTLED,
                REAL_IDLE,
            ],
            Self::Busy => &[
                BUSY_HOOK,
                BUSY_HOOK_MAX,
                BUSY_THREADS,
                BUSY_OPEN,
                BUSY_LIVE,
                BUSY_CHANGES,
                BUSY_AGENT_EVENT,
                BUSY_FILES_EVENT,
                BUSY_SETTLE,
                BUSY_WAL,
                BUSY_MEMORY,
                BUSY_RETAINED,
                BUSY_GROWTH,
                BUSY_IDLE,
            ],
            Self::Churn => &[CHURN_WAIT, CHURN_SETTLE, CHURN_PROMPT, CHURN_TOOL, CHURN_FILES_EVENT, CHURN_MEMORY],
            Self::Cold => &[START_COLD_ANSWER, START_COLD_THREADS, START_COLD_PAGE, START_COLD_FILES, OPEN_COLD, OPEN_WARM],
            Self::Cli => &[
                CLI_LOG,
                CLI_SHOW,
                CLI_HISTORY,
                CLI_DIFF,
                CLI_SEARCH,
                CLI_LOG_NODAEMON,
                CLI_CLAUDE,
                CLI_CLAUDE_NODAEMON,
                CLI_FORK,
                CLI_RESUME,
                CLI_IMPORT,
            ],
            Self::Acp => &[ACP_START, ACP_PROMPT],
            Self::Idle => &[IDLE_CPU, IDLE_GROWTH],
            Self::Handoff => &[
                MULTI_PUSH_FIRST,
                MULTI_NEW_LISTED,
                MULTI_NEW_SHOW_SMALL,
                MULTI_NEW_SHOW_TYPICAL,
                MULTI_NEW_SHOW_HEAVIEST,
                MULTI_NEW_RESUME_SMALL,
                MULTI_NEW_RESUME_TYPICAL,
                MULTI_NEW_RESUME_HEAVIEST,
                MULTI_NEW_SYNCED,
                MULTI_NEW_OPEN_SYNCED,
                MULTI_NEW_MEMORY,
                MULTI_LIVE,
                MULTI_NEW_THREAD,
                MULTI_RESUME_CURRENT_SMALL,
                MULTI_RESUME_CURRENT_TYPICAL,
                MULTI_RESUME_CURRENT_HEAVIEST,
                MULTI_PUSH_DAY,
                MULTI_RESUME_BEHIND_SMALL,
                MULTI_RESUME_BEHIND_TYPICAL,
                MULTI_RESUME_BEHIND_HEAVIEST,
                MULTI_CATCHUP,
                MULTI_SWITCH,
                MULTI_POLL,
                IDLE_SIGNED_IN,
                IDLE_SIGNED_IN_WAKEUPS,
                MULTI_MR_OPEN_SMALL,
                MULTI_FORK,
                MULTI_FORK_TURN,
                MULTI_MR_OPEN,
                MULTI_MR_REACH,
                MULTI_MR_VIEW,
                APP_REAL_MR,
                MULTI_MR_MERGE,
            ],
            Self::Hosted => &[
                SERVER_START_REAL,
                SERVER_MEMORY_REAL,
                APP_REAL_THREADS,
                APP_REAL_OPEN_SMALL,
                APP_REAL_OPEN_TYPICAL,
                APP_REAL_OPEN_HEAVIEST,
                APP_REAL_SEARCH,
                APP_REAL_INBOX,
                APP_REAL_MRS,
                APP_REAL_PROJECTS,
                APP_REAL_THREADS_OTHER,
                SERVER_MEMORY_READ,
                SERVER_FANOUT,
                SERVER_FANOUT_CPU,
                SERVER_FANOUT_MEMORY,
                SERVER_LIVE_FANOUT,
                APP_REAL_OPEN_HEAVIEST_LET_GO,
            ],
        }
    }

    /// Measures this scenario's budgets: at least those `wanted` names.
    pub async fn run(
        self,
        silt: &Path,
        fixtures: &Fixtures,
        wanted: &[&str],
        options: &Options<'_>,
    ) -> Result<Vec<(&'static str, Measured)>, Exn<BenchError>> {
        let (keep, trees) = (options.keep, options.trees);
        // In /tmp, so the daemon's socket path stays short enough to sit in
        // its data dir.
        let root = tempfile::Builder::new()
            .prefix("silt-bench")
            .tempdir_in("/tmp")
            .or_raise(|| BenchError("cannot make a scratch dir".into()))?;
        let measured = match self {
            Self::Hook => hook::measure(silt, root.path()).await,
            Self::Rescan => {
                let repo = fixtures.big_repo().or_raise(|| BenchError("cannot write the 50k-file repository".into()))?;
                rescan::measure(root.path(), &repo).await.map(|time| vec![(CHECKOUT_RESCAN, time)])
            }
            Self::Daemon => daemon::measure(silt, root.path(), fixtures, wanted).await,
            Self::Sync => sync::measure(silt, root.path(), fixtures).await,
            Self::Pages => Ok(pages::measure()),
            Self::Capture => capture::measure(silt, root.path()).map(|wait| vec![(CAPTURE_VIEW_WAIT, wait)]),
            Self::Sides => sides::measure(silt, root.path()).await,
            Self::LargeRepo => tree::repo(silt, root.path(), fixtures, trees),
            Self::LargeFolder => tree::folder(silt, root.path(), trees),
            Self::ManyFiles => many::measure(silt, root.path(), trees),
            Self::Blobs => {
                let transcript = fixtures.transcript().or_raise(|| BenchError("cannot write the transcript".into()))?;
                blobs::measure(root.path(), &transcript)
            }
            Self::RealShape => {
                real_shape::measure(silt, root.path(), fixtures.root(), options.profile, options.scale, options.daemon_memory)
                    .await
            }
            Self::Busy => busy::measure(silt, root.path(), fixtures.root(), options.profile, options.scale).await,
            Self::Churn => churn::measure(silt, root.path(), fixtures.root(), options.profile, options.scale).await,
            Self::Cold => cold::measure(silt, root.path(), fixtures.root(), options.profile, options.scale).await,
            Self::Cli => cli::measure(silt, root.path(), fixtures, options.profile, options.scale).await,
            Self::Acp => acp::measure(silt, root.path(), fixtures.root(), options.profile, options.scale).await,
            Self::Idle => idle::measure(silt, root.path(), fixtures.root(), options.profile, options.scale).await,
            Self::Handoff => handoff::measure(silt, root.path(), fixtures.root(), options.profile, options.scale).await,
            Self::Hosted => hosted::measure(silt, root.path(), fixtures.root(), options.profile, options.scale).await,
        };
        if keep {
            eprintln!("silt-bench: kept {self:?} in {}", root.keep().display());
        }
        measured
    }
}

/// The daemon's threads and open files, to see what grows.
pub(crate) fn daemon_resources(pid: u32) -> String {
    let count = |dir: String| std::fs::read_dir(dir).map_or(0, Iterator::count);
    format!("{} threads, {} open files", count(format!("/proc/{pid}/task")), count(format!("/proc/{pid}/fd")))
}
