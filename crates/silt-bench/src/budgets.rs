//! The budgets of ADR 0034, and how a measurement compares with one.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limit {
    Time(Duration),
    /// Bytes stored for each byte of transcript recorded.
    Ratio(f64),
    /// CPU time over wall time, where 1.0 is one core kept busy.
    CoreShare(f64),
    /// Bytes of memory.
    Bytes(u64),
    /// Times a second.
    Rate(f64),
    /// Checked somewhere else, or not set yet.
    Described(&'static str),
}

impl Limit {
    /// This limit raised by `percent` of itself.
    pub fn raised(self, percent: u32) -> Self {
        let factor = 1.0 + f64::from(percent) / 100.0;
        match self {
            Self::Time(limit) => Self::Time(limit.mul_f64(factor)),
            Self::Ratio(limit) => Self::Ratio(limit * factor),
            Self::CoreShare(limit) => Self::CoreShare(limit * factor),
            Self::Rate(limit) => Self::Rate(limit * factor),
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "a size raised by a percentage"
            )]
            Self::Bytes(limit) => Self::Bytes((limit as f64 * factor) as u64),
            Self::Described(text) => Self::Described(text),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Measured {
    Time(Duration),
    Ratio(f64),
    CoreShare(f64),
    Bytes(u64),
    Rate(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Enforced,
    /// Not met yet; the task named makes it pass and enforces it. The gate
    /// measures and reports it, and never fails on it.
    Pending(&'static str),
    /// Measured outside `silt-bench`.
    Elsewhere(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    pub name: &'static str,
    pub measures: &'static str,
    /// On the reference machine, the development box (ADR 0034).
    pub dev: Limit,
    /// On a cloud session's machine, which is several times slower (ADR 0037).
    pub cloud: Limit,
    /// On a GitHub Actions runner (ADR 0126).
    pub ci: Limit,
    pub status: Status,
}

impl Budget {
    pub fn limit(&self, machine: Machine) -> Limit {
        match machine {
            Machine::Dev => self.dev,
            Machine::Cloud => self.cloud,
            Machine::Ci => self.ci,
        }
    }
}

/// Which limits apply: the machine the budgets were set on, a cloud
/// session's (ADR 0037), or a GitHub Actions runner's (ADR 0126).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    Dev,
    Cloud,
    Ci,
}

/// The variables a machine is chosen by.
#[derive(Debug, Clone, Copy, Default)]
pub struct Env<'a> {
    /// `SILT_BENCH_MACHINE`
    pub chosen: Option<&'a str>,
    /// `CLAUDE_CODE_REMOTE`, which cloud sessions set to `true`
    pub remote: Option<&'a str>,
    /// `GITHUB_ACTIONS`, which runners set to `true`
    pub actions: Option<&'a str>,
}

impl Machine {
    /// From `SILT_BENCH_MACHINE` when it's set, and otherwise from where
    /// this runs.
    pub fn choose(env: Env<'_>) -> Result<Self, String> {
        match env.chosen {
            Some("dev") => Ok(Self::Dev),
            Some("cloud") => Ok(Self::Cloud),
            Some("ci") => Ok(Self::Ci),
            Some(other) => Err(format!("SILT_BENCH_MACHINE is {other:?}; it takes dev, cloud or ci")),
            None if env.actions == Some("true") => Ok(Self::Ci),
            None if env.remote == Some("true") => Ok(Self::Cloud),
            None => Ok(Self::Dev),
        }
    }

    /// [`Self::choose`] from this process's variables.
    pub fn from_env() -> Result<Self, String> {
        let (chosen, remote, actions) = (
            std::env::var("SILT_BENCH_MACHINE").ok(),
            std::env::var("CLAUDE_CODE_REMOTE").ok(),
            std::env::var("GITHUB_ACTIONS").ok(),
        );
        Self::choose(Env { chosen: chosen.as_deref(), remote: remote.as_deref(), actions: actions.as_deref() })
    }
}

impl fmt::Display for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dev => f.write_str("dev limits"),
            Self::Cloud => f.write_str("cloud limits"),
            Self::Ci => f.write_str("CI limits"),
        }
    }
}

pub const RECORD_IMPORT: &str = "record.import";
pub const IMPORT_SESSION: &str = "import.session";
pub const RECORD_HOOK: &str = "record.hook";
pub const RECORD_HOOK_DAEMONLESS: &str = "record.hook_daemonless";
pub const STORE_SIZE: &str = "store.size";
pub const DAEMON_STARTUP: &str = "daemon.startup";
pub const DAEMON_READY: &str = "daemon.ready";
pub const CHECKOUT_RESCAN: &str = "checkout.rescan";
pub const CAPTURE_VIEW_WAIT: &str = "capture.view_wait";
pub const AGENT_EVENT: &str = "daemon.agent_event";
pub const FILES_EVENT: &str = "daemon.files_event";
pub const DAEMON_IDLE: &str = "daemon.idle";
pub const SYNC_PUSH: &str = "sync.push";
pub const SYNC_PULL: &str = "sync.pull";
pub const APP_THREADS: &str = "app.threads";
pub const APP_HISTORY: &str = "app.history";
pub const PAGE_FOLD: &str = "page.fold";
pub const DOC_REPLAY: &str = "doc.replay";
pub const SHEET_EVAL: &str = "sheet.eval";
pub const BLOB_SIZE: &str = "blob.size";
pub const BLOB_STORE: &str = "blob.store";
pub const BLOB_READ: &str = "blob.read";
pub const BLOB_RANGE: &str = "blob.range";
pub const REPO_START: &str = "tree.repo.start";
pub const REPO_MEMORY: &str = "tree.repo.memory";
pub const REPO_DISK: &str = "tree.repo.disk";
pub const REPO_VIEW: &str = "tree.repo.view_wait";
pub const REPO_RESTART: &str = "tree.repo.restart";
pub const FOLDER_START: &str = "tree.folder.start";
pub const FOLDER_MEMORY: &str = "tree.folder.memory";
pub const FOLDER_DISK: &str = "tree.folder.disk";
pub const FOLDER_VIEW: &str = "tree.folder.view_wait";
pub const FOLDER_RESTART: &str = "tree.folder.restart";
pub const MANY_START: &str = "tree.many.start";
pub const MANY_RECORDED: &str = "tree.many.recorded";
pub const MANY_FILES_WAIT: &str = "tree.many.files_wait";
pub const MANY_TRACKED_START: &str = "tree.many.tracked.start";
pub const MANY_TRACKED_COUNTED: &str = "tree.many.tracked.counted";
pub const MANY_TRACKED_FILES_WAIT: &str = "tree.many.tracked.files_wait";
pub const REAL_START_AGENT: &str = "real.start.agent";
pub const REAL_START_FILES: &str = "real.start.files";
pub const REAL_OPEN_SMALL: &str = "real.open.small";
pub const REAL_OPEN_SMALL_WARM: &str = "real.open.small.warm";
pub const REAL_OPEN_TYPICAL: &str = "real.open.typical";
pub const REAL_OPEN_TYPICAL_WARM: &str = "real.open.typical.warm";
pub const REAL_OPEN_HEAVIEST: &str = "real.open.heaviest";
pub const REAL_OPEN_HEAVIEST_WARM: &str = "real.open.heaviest.warm";
pub const REAL_OPEN_LONGEST: &str = "real.open.longest";
pub const REAL_CHANGES_SMALL: &str = "real.changes.small";
pub const REAL_CHANGES_TYPICAL: &str = "real.changes.typical";
pub const REAL_CHANGES_HEAVIEST: &str = "real.changes.heaviest";
pub const REAL_THREADS: &str = "real.threads";
pub const REAL_PROJECTS: &str = "real.projects";
pub const REAL_SEARCH: &str = "real.search";
pub const REAL_SEARCH_THREADS: &str = "real.search.threads";
pub const REAL_SEARCH_UPGRADED: &str = "real.search.upgraded";
pub const REAL_MEMORY_UPGRADED: &str = "real.memory.upgraded";
pub const REAL_INBOX: &str = "real.inbox";
pub const REAL_MEMORY: &str = "real.memory";
pub const REAL_MEMORY_HEAVIEST: &str = "real.memory.heaviest";
pub const REAL_MEMORY_PEAK: &str = "real.memory.peak";
pub const REAL_MEMORY_SETTLED: &str = "real.memory.settled";
pub const REAL_IDLE: &str = "real.idle";
// A busy machine, the CLI and the UI's paths around it (ADR 0178).
pub const BUSY_HOOK: &str = "busy.hook";
pub const BUSY_HOOK_MAX: &str = "busy.hook.max";
pub const BUSY_THREADS: &str = "busy.threads";
pub const BUSY_OPEN: &str = "busy.open";
pub const BUSY_LIVE: &str = "busy.live";
pub const BUSY_CHANGES: &str = "busy.changes";
pub const BUSY_AGENT_EVENT: &str = "busy.agent_event";
pub const BUSY_FILES_EVENT: &str = "busy.files_event";
pub const BUSY_SETTLE: &str = "busy.settle";
pub const BUSY_WAL: &str = "busy.wal";
pub const BUSY_MEMORY: &str = "busy.memory";
pub const BUSY_RETAINED: &str = "busy.retained";
pub const BUSY_GROWTH: &str = "busy.growth";
pub const BUSY_IDLE: &str = "busy.idle";
pub const CHURN_WAIT: &str = "churn.wait";
pub const CHURN_SETTLE: &str = "churn.settle";
pub const CHURN_PROMPT: &str = "churn.prompt";
pub const CHURN_TOOL: &str = "churn.tool";
pub const CHURN_FILES_EVENT: &str = "churn.files_event";
pub const CHURN_MEMORY: &str = "churn.memory";
pub const START_COLD_ANSWER: &str = "start.cold.answer";
pub const START_COLD_THREADS: &str = "start.cold.threads";
pub const START_COLD_PAGE: &str = "start.cold.page";
pub const START_COLD_FILES: &str = "start.cold.files";
pub const OPEN_COLD: &str = "open.cold";
pub const OPEN_WARM: &str = "open.warm";
pub const CLI_LOG: &str = "cli.log";
pub const CLI_SHOW: &str = "cli.show";
pub const CLI_HISTORY: &str = "cli.history";
pub const CLI_DIFF: &str = "cli.diff";
pub const CLI_SEARCH: &str = "cli.search";
pub const CLI_LOG_NODAEMON: &str = "cli.log.nodaemon";
pub const CLI_CLAUDE: &str = "cli.claude";
pub const CLI_CLAUDE_NODAEMON: &str = "cli.claude.nodaemon";
pub const CLI_FORK: &str = "cli.fork";
pub const CLI_RESUME: &str = "cli.resume";
pub const CLI_IMPORT: &str = "cli.import";
pub const ACP_START: &str = "acp.start";
pub const ACP_PROMPT: &str = "acp.prompt";
pub const IDLE_CPU: &str = "idle.cpu";
pub const IDLE_GROWTH: &str = "idle.growth";
// More than one machine, and the server, on the real-shaped store (ADR 0180).
pub const MULTI_PUSH_FIRST: &str = "multi.push.first";
pub const MULTI_NEW_LISTED: &str = "multi.new.listed";
pub const MULTI_NEW_SHOW_SMALL: &str = "multi.new.show.small";
pub const MULTI_NEW_SHOW_TYPICAL: &str = "multi.new.show.typical";
pub const MULTI_NEW_SHOW_HEAVIEST: &str = "multi.new.show.heaviest";
pub const MULTI_NEW_RESUME_SMALL: &str = "multi.new.resume.small";
pub const MULTI_NEW_RESUME_TYPICAL: &str = "multi.new.resume.typical";
pub const MULTI_NEW_RESUME_HEAVIEST: &str = "multi.new.resume.heaviest";
pub const MULTI_NEW_SYNCED: &str = "multi.new.synced";
pub const MULTI_NEW_OPEN_SYNCED: &str = "multi.new.open.synced";
pub const MULTI_NEW_MEMORY: &str = "multi.new.memory";
pub const MULTI_LIVE: &str = "multi.live";
pub const MULTI_NEW_THREAD: &str = "multi.new_thread";
pub const MULTI_RESUME_CURRENT_SMALL: &str = "multi.resume.current.small";
pub const MULTI_RESUME_CURRENT_TYPICAL: &str = "multi.resume.current.typical";
pub const MULTI_RESUME_CURRENT_HEAVIEST: &str = "multi.resume.current.heaviest";
pub const MULTI_PUSH_DAY: &str = "multi.push.day";
pub const MULTI_RESUME_BEHIND_SMALL: &str = "multi.resume.behind.small";
pub const MULTI_RESUME_BEHIND_TYPICAL: &str = "multi.resume.behind.typical";
pub const MULTI_RESUME_BEHIND_HEAVIEST: &str = "multi.resume.behind.heaviest";
pub const MULTI_CATCHUP: &str = "multi.catchup";
pub const MULTI_SWITCH: &str = "multi.switch";
pub const MULTI_POLL: &str = "multi.poll";
pub const IDLE_SIGNED_IN: &str = "idle.signed_in";
pub const IDLE_SIGNED_IN_WAKEUPS: &str = "idle.signed_in.wakeups";
pub const MULTI_FORK: &str = "multi.fork";
pub const MULTI_FORK_TURN: &str = "multi.fork.turn";
pub const MULTI_MR_OPEN: &str = "multi.mr.open";
pub const MULTI_MR_OPEN_SMALL: &str = "multi.mr.open.small";
pub const MULTI_MR_REACH: &str = "multi.mr.reach";
pub const MULTI_MR_VIEW: &str = "multi.mr.view";
pub const APP_REAL_MR: &str = "app.real.mr";
pub const MULTI_MR_MERGE: &str = "multi.mr.merge";
pub const SERVER_START_REAL: &str = "server.start.real";
pub const SERVER_MEMORY_REAL: &str = "server.memory.real";
pub const APP_REAL_THREADS: &str = "app.real.threads";
pub const APP_REAL_OPEN_SMALL: &str = "app.real.open.small";
pub const APP_REAL_OPEN_TYPICAL: &str = "app.real.open.typical";
pub const APP_REAL_OPEN_HEAVIEST: &str = "app.real.open.heaviest";
pub const APP_REAL_OPEN_HEAVIEST_LET_GO: &str = "app.real.open.heaviest.let_go";
pub const APP_REAL_SEARCH: &str = "app.real.search";
pub const APP_REAL_INBOX: &str = "app.real.inbox";
pub const APP_REAL_MRS: &str = "app.real.mrs";
pub const APP_REAL_PROJECTS: &str = "app.real.projects";
pub const APP_REAL_THREADS_OTHER: &str = "app.real.threads.other";
pub const SERVER_MEMORY_READ: &str = "server.memory.read";
pub const SERVER_FANOUT: &str = "server.fanout";
pub const SERVER_FANOUT_CPU: &str = "server.fanout.cpu";
pub const SERVER_FANOUT_MEMORY: &str = "server.fanout.memory";
pub const SERVER_LIVE_FANOUT: &str = "server.live.fanout";

/// What turns the large working trees' budgets enforced (ADR 0145).
const TREES_FIXED: &str = "until the stage 1 fixes of #324 land";
/// What turns the two sides' budgets enforced (ADR 0169).
const SIDES_FIXED: &str = "until the end of a large change is recorded a bounded number of files a turn (#599)";
/// What turns the real-shaped store's budgets enforced (ADR 0175).
/// What turns the folder of many files' budgets enforced.
const MANY_FIXED: &str = "until a folder's first scan is written in fewer statements and never holds the files' side (#820)";
const REAL_MEASURED: &str = "until measured three times on a runner and a cloud session's machine (ADR 0175)";
/// What turns the busy machine's and the CLI's budgets enforced (ADR 0178).
const BUSY_MEASURED: &str = "until measured three times on a runner and a cloud session's machine (ADR 0178)";
/// The busy machine's budgets that #658 found over, each until its fix.
const BUSY_CATCH_UP: &str = "until a catch-up costs what changed, not the checkout (#671)";
const CHURN_QUADRATIC: &str = "until a large change records in time linear in its files (#670)";
const STORE_GROWTH: &str = "until a recording session's store stays near its transcript's size (#672)";
const RETAINED: &str = "until recording leaves nothing held once it ends (#673)";
const IMPORT_HELD: &str = "until an import holds no side for its length (#674)";
/// What turns the budgets of more than one machine enforced (ADR 0180).
const MULTI_MEASURED: &str = "until measured on the development machine, then as ADR 0175's (ADR 0180)";
/// Where the browser's budgets on the real-shaped store are measured (ADR 0179).
const WEB_REAL: &str = "web/e2e/real.spec.ts on the perf build, reported only until each is met (ADR 0179)";
/// Where the hosted app's budgets on the real-shaped store are measured (ADR 0179).
const WEB_HOSTED: &str = "web/e2e/hosted.spec.ts on the perf build, reported only until each is met (ADR 0179)";
/// Where switching machines in the UI is measured (ADR 0179).
const WEB_MACHINES: &str = "web/e2e/machines.spec.ts on the perf build, reported only until each is met (ADR 0179)";
const MIB: u64 = 1 << 20;

const fn millis(ms: u64) -> Limit {
    Limit::Time(Duration::from_millis(ms))
}

pub const BUDGETS: &[Budget] = &[
    Budget {
        name: RECORD_IMPORT,
        measures: "tracking a 100 MB transcript, the daemon already running",
        dev: Limit::Time(Duration::from_secs(1)),
        cloud: Limit::Time(Duration::from_secs(4)),
        ci: Limit::Time(Duration::from_millis(2_400)),
        status: Status::Enforced,
    },
    Budget {
        name: IMPORT_SESSION,
        measures: "`silt import` of a 100 MB transcript, the daemon already running",
        dev: Limit::Time(Duration::from_secs(1)),
        cloud: Limit::Time(Duration::from_secs(4)),
        ci: Limit::Time(Duration::from_millis(2_400)),
        status: Status::Enforced,
    },
    Budget {
        name: RECORD_HOOK,
        measures: "`silt hook` forwarded to the running daemon, p95 of the slowest event, at 100k deltas and 20k files",
        dev: Limit::Time(Duration::from_millis(20)),
        cloud: Limit::Time(Duration::from_millis(70)),
        ci: Limit::Time(Duration::from_millis(40)),
        status: Status::Enforced,
    },
    Budget {
        name: RECORD_HOOK_DAEMONLESS,
        measures: "the hook that finds no daemon and captures in process before starting one, p95 of the slowest event, at 100k deltas and 20k files",
        dev: Limit::Time(Duration::from_millis(50)),
        cloud: Limit::Time(Duration::from_millis(230)),
        ci: Limit::Time(Duration::from_millis(230)),
        status: Status::Enforced,
    },
    Budget {
        name: STORE_SIZE,
        measures: "the data dir over the transcript bytes it records",
        dev: Limit::Ratio(1.5),
        cloud: Limit::Ratio(1.5),
        ci: Limit::Ratio(1.5),
        status: Status::Enforced,
    },
    Budget {
        name: DAEMON_STARTUP,
        measures: "spawning the daemon to its first answer, holding every fixture",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(100)),
        ci: Limit::Time(Duration::from_millis(100)),
        status: Status::Enforced,
    },
    Budget {
        name: DAEMON_READY,
        measures: "spawning the daemon to its first thread listing, holding every fixture (100 MB of transcript), at 100 MB/s",
        dev: Limit::Time(Duration::from_secs(1)),
        cloud: Limit::Time(Duration::from_millis(1_600)),
        ci: Limit::Time(Duration::from_secs(1)),
        status: Status::Enforced,
    },
    Budget {
        name: CHECKOUT_RESCAN,
        measures: "the capture step after a Bash call, comparing a 50,000-file checkout",
        dev: Limit::Time(Duration::from_millis(200)),
        cloud: Limit::Time(Duration::from_millis(850)),
        ci: Limit::Time(Duration::from_millis(520)),
        status: Status::Enforced,
    },
    Budget {
        name: CAPTURE_VIEW_WAIT,
        measures: "the longest a thread listing, asked every 10 ms, waits while a new thread's first scan captures a 2 GB file",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(300)),
        ci: Limit::Time(Duration::from_millis(300)),
        status: Status::Enforced,
    },
    Budget {
        name: AGENT_EVENT,
        measures: "the longest event of the daemon's agent's side while a command moves 9,000 of a checkout's 20k files",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(300)),
        ci: Limit::Time(Duration::from_millis(300)),
        status: Status::Pending(SIDES_FIXED),
    },
    Budget {
        name: FILES_EVENT,
        measures: "the longest event of the daemon's files' side while a command moves 9,000 of a checkout's 20k files",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(300)),
        ci: Limit::Time(Duration::from_millis(300)),
        status: Status::Pending(SIDES_FIXED),
    },
    Budget {
        name: DAEMON_IDLE,
        measures: "CPU of a daemon with nothing to do, over 10 s",
        dev: Limit::CoreShare(0.001),
        cloud: Limit::CoreShare(0.002),
        ci: Limit::CoreShare(0.002),
        status: Status::Enforced,
    },
    Budget {
        name: "web.thread",
        measures: "a 2,000-message thread in the browser",
        dev: Limit::Described("shown < 100 ms, heap < 200 MB"),
        cloud: Limit::Described("shown < 210 ms, heap < 200 MB"),
        ci: Limit::Described("shown < 210 ms, heap < 200 MB"),
        status: Status::Elsewhere("enforced by web/e2e/perf.spec.ts on the perf build"),
    },
    Budget {
        name: "web.scroll",
        measures: "long tasks over 100 wheel notches up that thread (ADR 0101)",
        dev: Limit::Described("< 500 ms blocked"),
        cloud: Limit::Described("< 1 s blocked"),
        ci: Limit::Described("< 1 s blocked"),
        status: Status::Elsewhere("enforced by web/e2e/perf.spec.ts on the perf build"),
    },
    Budget {
        name: "web.change",
        measures: "history read again after one change to that thread, open (ADR 0101)",
        dev: Limit::Described("< 64 KB"),
        cloud: Limit::Described("< 64 KB"),
        ci: Limit::Described("< 64 KB"),
        status: Status::Elsewhere("enforced by web/e2e/perf.spec.ts on any build"),
    },
    // What a person sees in the browser on the real-shaped store (ADR 0179):
    // reported by web/e2e/real.spec.ts, which prints each part against its
    // limit. The cloud's and CI's times are the dev ones at 2.1×, as web.thread's.
    Budget {
        name: "web.real.load",
        measures: "first load of All threads, 1,000+ threads: listed, settled, its DOM",
        dev: Limit::Described("listed < 1 s, settled < 1.5 s, ≤ 20,000 nodes"),
        cloud: Limit::Described("listed < 2.1 s, settled < 3.2 s, ≤ 20,000 nodes"),
        ci: Limit::Described("listed < 2.1 s, settled < 3.2 s, ≤ 20,000 nodes"),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: "web.real.list",
        measures: "scrolling All threads, 60 notches, and filtering it typed key by key; the sidebar's the same",
        dev: Limit::Described("< 200 ms blocked, worst key to paint < 100 ms"),
        cloud: Limit::Described("< 420 ms blocked, worst key to paint < 210 ms"),
        ci: Limit::Described("< 420 ms blocked, worst key to paint < 210 ms"),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: "web.real.switch",
        measures: "a click on another thread to its first rows drawn: cold, warm, rapid, and right after the heaviest (ADR 0127)",
        dev: Limit::Described("cold < 200 ms, warm < 100 ms, worst rapid click to paint < 100 ms"),
        cloud: Limit::Described("cold < 420 ms, warm < 210 ms, worst rapid click to paint < 210 ms"),
        ci: Limit::Described("cold < 420 ms, warm < 210 ms, worst rapid click to paint < 210 ms"),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: "web.real.open",
        measures: "the heaviest and the longest threads: drawn, settled, 100 notches up, heap, DOM, jumping to their ends",
        dev: Limit::Described("drawn < 300 ms, settled < 1 s, < 500 ms blocked, heap < 150 MB, tab < 400 MB, top < 1 s"),
        cloud: Limit::Described("drawn < 630 ms, settled < 2.1 s, < 1 s blocked, heap < 150 MB, tab < 400 MB, top < 2.1 s"),
        ci: Limit::Described("drawn < 630 ms, settled < 2.1 s, < 1 s blocked, heap < 150 MB, tab < 400 MB, top < 2.1 s"),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: "web.real.changes",
        measures: "the heaviest thread's Changes tab: its files listed and settled",
        dev: Limit::Described("listed < 300 ms, settled < 1 s"),
        cloud: Limit::Described("listed < 630 ms, settled < 2.1 s"),
        ci: Limit::Described("listed < 630 ms, settled < 2.1 s"),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: "web.real.folder",
        measures: "a thread in a folder of 191,000 files, 201,000 changed: its Changes counted, listed, paged, its DOM, and its expanded review",
        dev: Limit::Described(
            "counted < 1 s, listed < 300 ms, a page of files < 100 ms, ≤ 20,000 nodes; review settled < 1 s, tab < 400 MB",
        ),
        cloud: Limit::Described(
            "counted < 2.1 s, listed < 630 ms, a page of files < 210 ms, ≤ 20,000 nodes; review settled < 2.1 s, tab < 400 MB",
        ),
        ci: Limit::Described(
            "counted < 2.1 s, listed < 630 ms, a page of files < 210 ms, ≤ 20,000 nodes; review settled < 2.1 s, tab < 400 MB",
        ),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: "web.hosted",
        measures: "the hosted app on a server holding the store, at 0, 50 and 100 ms a round trip: first load, switching, the heaviest and longest",
        dev: Limit::Described("sidebar < 1 s, cold switch < 200 ms, warm < 100 ms, a long thread drawn < 300 ms"),
        cloud: Limit::Described("sidebar < 2.1 s, cold switch < 420 ms, warm < 210 ms, a long thread drawn < 630 ms"),
        ci: Limit::Described("sidebar < 2.1 s, cold switch < 420 ms, warm < 210 ms, a long thread drawn < 630 ms"),
        status: Status::Elsewhere(WEB_HOSTED),
    },
    Budget {
        name: "web.machines",
        measures: "switching machines as the desktop app does, from a laptop to a desktop holding the store and back: the menu, a thread there, its daemon down, and to a page kept (ADR 0198)",
        dev: Limit::Described(
            "menu < 100 ms, a switch < 500 ms, its daemon down < 1.5 s, its UI found < 100 ms, to a page kept < 100 ms in it",
        ),
        cloud: Limit::Described(
            "menu < 210 ms, a switch < 1.05 s, its daemon down < 3.2 s, its UI found < 210 ms, to a page kept < 210 ms in it",
        ),
        ci: Limit::Described(
            "menu < 210 ms, a switch < 1.05 s, its daemon down < 3.2 s, its UI found < 210 ms, to a page kept < 210 ms in it",
        ),
        status: Status::Elsewhere(WEB_MACHINES),
    },
    Budget {
        name: "web.real.search",
        measures: "a word typed key by key in Search: the worst key to paint, and the last key to a result",
        dev: Limit::Described("key < 100 ms, results < 500 ms"),
        cloud: Limit::Described("key < 210 ms, results < 1.05 s"),
        ci: Limit::Described("key < 210 ms, results < 1.05 s"),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: "web.real.live",
        measures: "a turn streaming into a 2,000-message open thread, read and scrolled: frames, long tasks, switching away and back",
        dev: Limit::Described("p95 frame < 33 ms, < 500 ms blocked, switch < 200 ms"),
        cloud: Limit::Described("p95 frame < 70 ms, < 1 s blocked, switch < 420 ms"),
        ci: Limit::Described("p95 frame < 70 ms, < 1 s blocked, switch < 420 ms"),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: "web.real.screens",
        measures: "inbox, All threads, artifacts, merge requests and settings from the sidebar, and the heap over 65 switches",
        dev: Limit::Described("each < 200 ms, heap grows < 20 MB, tab < 400 MB, grows < 50 MB"),
        cloud: Limit::Described("each < 420 ms, heap grows < 20 MB, tab < 400 MB, grows < 50 MB"),
        ci: Limit::Described("each < 420 ms, heap grows < 20 MB, tab < 400 MB, grows < 50 MB"),
        status: Status::Elsewhere(WEB_REAL),
    },
    Budget {
        name: SYNC_PUSH,
        measures: "`silt sync --once` pushing a family holding 100 MB of transcript to a server, at 100 MB/s",
        dev: Limit::Time(Duration::from_secs(1)),
        cloud: Limit::Time(Duration::from_millis(2_600)),
        ci: Limit::Time(Duration::from_secs(3)),
        status: Status::Enforced,
    },
    Budget {
        name: SYNC_PULL,
        measures: "`silt resume` pulling that family onto another machine and restoring its session, at 100 MB/s",
        dev: Limit::Time(Duration::from_secs(1)),
        cloud: Limit::Time(Duration::from_secs(7)),
        ci: Limit::Time(Duration::from_millis(2_600)),
        status: Status::Enforced,
    },
    Budget {
        name: APP_THREADS,
        measures: "the server's hosted app listing threads, holding that family",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(200)),
        ci: Limit::Time(Duration::from_millis(200)),
        status: Status::Enforced,
    },
    Budget {
        name: APP_HISTORY,
        measures: "the hosted app's first page of that family's 100 MB session, the first time it's opened",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(230)),
        ci: Limit::Time(Duration::from_millis(100)),
        status: Status::Enforced,
    },
    Budget {
        name: PAGE_FOLD,
        measures: "a page's data folded along its thread: 10,000 writes over 1,000 documents",
        dev: Limit::Time(Duration::from_millis(10)),
        cloud: Limit::Time(Duration::from_millis(25)),
        ci: Limit::Time(Duration::from_millis(15)),
        status: Status::Enforced,
    },
    Budget {
        name: DOC_REPLAY,
        measures: "a doc's text replayed from 20,000 edits",
        dev: Limit::Time(Duration::from_millis(15)),
        cloud: Limit::Time(Duration::from_millis(40)),
        ci: Limit::Time(Duration::from_millis(15)),
        status: Status::Enforced,
    },
    Budget {
        name: SHEET_EVAL,
        measures: "a 1,000-row sheet folded from its cells and computed, a SUM on every row",
        dev: Limit::Time(Duration::from_millis(20)),
        cloud: Limit::Time(Duration::from_millis(50)),
        ci: Limit::Time(Duration::from_millis(25)),
        status: Status::Enforced,
    },
    Budget {
        name: BLOB_SIZE,
        measures: "the blob store's bytes on disk over the raw bytes of the 100 MB transcript stored as a blob",
        dev: Limit::Ratio(0.5),
        cloud: Limit::Ratio(0.5),
        ci: Limit::Ratio(0.5),
        status: Status::Enforced,
    },
    Budget {
        name: BLOB_STORE,
        measures: "storing the 100 MB transcript as a blob, compressed and synced",
        dev: Limit::Time(Duration::from_millis(250)),
        cloud: Limit::Time(Duration::from_millis(450)),
        ci: Limit::Time(Duration::from_millis(450)),
        status: Status::Enforced,
    },
    Budget {
        name: BLOB_READ,
        measures: "reading that blob back whole, decoded and its hash checked",
        dev: Limit::Time(Duration::from_millis(150)),
        cloud: Limit::Time(Duration::from_millis(300)),
        ci: Limit::Time(Duration::from_millis(300)),
        status: Status::Enforced,
    },
    Budget {
        name: BLOB_RANGE,
        measures: "the slowest of 64 reads of 256 KiB spread over that blob, as a video's seeks are",
        dev: Limit::Time(Duration::from_millis(5)),
        cloud: Limit::Time(Duration::from_millis(10)),
        ci: Limit::Time(Duration::from_millis(10)),
        status: Status::Enforced,
    },
    Budget {
        name: REPO_START,
        measures: "a new thread's `StartSession` answered, in a 20,000-file repository with 5% modified and 2,000 untracked",
        dev: Limit::Time(Duration::from_millis(500)),
        cloud: Limit::Time(Duration::from_secs(2)),
        ci: Limit::Time(Duration::from_millis(1_300)),
        status: Status::Enforced,
    },
    Budget {
        name: REPO_MEMORY,
        measures: "the daemon's peak memory, started and through that thread's capture",
        dev: Limit::Bytes(256 * MIB),
        cloud: Limit::Bytes(256 * MIB),
        ci: Limit::Bytes(256 * MIB),
        status: Status::Pending(TREES_FIXED),
    },
    Budget {
        name: REPO_DISK,
        measures: "the data dir that capture added, over the working tree's size",
        dev: Limit::Ratio(0.1),
        cloud: Limit::Ratio(0.1),
        ci: Limit::Ratio(0.1),
        status: Status::Pending(TREES_FIXED),
    },
    Budget {
        name: REPO_VIEW,
        measures: "the longest a thread listing, asked every 10 ms, waits from `StartSession` to the end of its capture",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(300)),
        ci: Limit::Time(Duration::from_millis(300)),
        status: Status::Pending(TREES_FIXED),
    },
    Budget {
        name: REPO_RESTART,
        measures: "the daemon restarted on that repository, unchanged: from starting it to the agent's first Bash call after, which compares the checkout, the second time",
        dev: Limit::Time(Duration::from_millis(500)),
        cloud: Limit::Time(Duration::from_secs(2)),
        ci: Limit::Time(Duration::from_millis(1_300)),
        status: Status::Enforced,
    },
    Budget {
        name: FOLDER_START,
        measures: "a new thread's `StartSession` answered, in a folder of 1 GiB of sparse files and 1,000 notes, in a repository with no commits",
        dev: Limit::Time(Duration::from_millis(500)),
        cloud: Limit::Time(Duration::from_secs(2)),
        ci: Limit::Time(Duration::from_millis(1_300)),
        status: Status::Enforced,
    },
    Budget {
        name: FOLDER_MEMORY,
        measures: "the daemon's peak memory, started and through that thread's capture",
        dev: Limit::Bytes(256 * MIB),
        cloud: Limit::Bytes(256 * MIB),
        ci: Limit::Bytes(256 * MIB),
        status: Status::Pending(TREES_FIXED),
    },
    Budget {
        name: FOLDER_DISK,
        measures: "the data dir that capture added, over the folder's size",
        dev: Limit::Ratio(0.1),
        cloud: Limit::Ratio(0.1),
        ci: Limit::Ratio(0.1),
        status: Status::Pending(TREES_FIXED),
    },
    Budget {
        name: FOLDER_VIEW,
        measures: "the longest a thread listing, asked every 10 ms, waits from `StartSession` to the end of its capture",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(300)),
        ci: Limit::Time(Duration::from_millis(300)),
        status: Status::Pending(TREES_FIXED),
    },
    Budget {
        name: FOLDER_RESTART,
        measures: "the daemon restarted on that folder, unchanged: from starting it to the agent's first Bash call after, which compares the checkout, the second time",
        dev: Limit::Time(Duration::from_millis(500)),
        cloud: Limit::Time(Duration::from_secs(2)),
        ci: Limit::Time(Duration::from_millis(1_300)),
        status: Status::Enforced,
    },
    Budget {
        name: MANY_START,
        measures: "a new thread's `StartSession` answered, in a folder of 20,000 small files in a repository with no commits",
        dev: Limit::Time(Duration::from_millis(500)),
        cloud: Limit::Time(Duration::from_secs(2)),
        ci: Limit::Time(Duration::from_millis(1_300)),
        status: Status::Pending(MANY_FIXED),
    },
    Budget {
        name: MANY_RECORDED,
        measures: "from asking for that thread until none of its files are left to record, and its Changes tab counts none, as they're its base",
        dev: Limit::Time(Duration::from_secs(2)),
        cloud: Limit::Time(Duration::from_secs(6)),
        ci: Limit::Time(Duration::from_secs(5)),
        status: Status::Pending(MANY_FIXED),
    },
    Budget {
        name: MANY_FILES_WAIT,
        measures: "meanwhile, the longest the large-scan notices waited, which the files' side answers as it does the Changes tab",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(300)),
        ci: Limit::Time(Duration::from_millis(300)),
        status: Status::Pending(MANY_FIXED),
    },
    Budget {
        name: MANY_TRACKED_START,
        measures: "`silt track`'s `StartSession` for a session that already ran in that folder, answered",
        dev: Limit::Time(Duration::from_millis(500)),
        cloud: Limit::Time(Duration::from_secs(2)),
        ci: Limit::Time(Duration::from_millis(1_300)),
        status: Status::Pending(MANY_FIXED),
    },
    Budget {
        name: MANY_TRACKED_COUNTED,
        measures: "from asking for that session's thread until none of its files are left to record, and its Changes tab counts every one",
        dev: Limit::Time(Duration::from_secs(2)),
        cloud: Limit::Time(Duration::from_secs(6)),
        ci: Limit::Time(Duration::from_secs(5)),
        status: Status::Pending(MANY_FIXED),
    },
    Budget {
        name: MANY_TRACKED_FILES_WAIT,
        measures: "meanwhile, the longest the large-scan notices waited",
        dev: Limit::Time(Duration::from_millis(100)),
        cloud: Limit::Time(Duration::from_millis(300)),
        ci: Limit::Time(Duration::from_millis(300)),
        status: Status::Pending(MANY_FIXED),
    },
    Budget {
        name: REAL_START_AGENT,
        measures: "the daemon started on the real-shaped store (ADR 0175) to its thread list (`/api/threads`), median of 3 starts",
        dev: millis(300),
        cloud: millis(1_300),
        ci: millis(800),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_START_FILES,
        measures: "the same starts to a small thread's file changes (`diff/stats`), the files' side's first answer",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_OPEN_SMALL,
        measures: "a small thread's first page of messages (`history?tail=50`), the first time it's opened after a start",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_OPEN_SMALL_WARM,
        measures: "that page the second time",
        dev: millis(20),
        cloud: millis(85),
        ci: millis(52),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_OPEN_TYPICAL,
        measures: "a typical (median) thread's first page of messages, the first time it's opened after a start",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_OPEN_TYPICAL_WARM,
        measures: "that page the second time",
        dev: millis(20),
        cloud: millis(85),
        ci: millis(52),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_OPEN_HEAVIEST,
        measures: "the thread of the family with the most deltas: its first page of messages, the first time it's opened after a start",
        dev: millis(250),
        cloud: millis(1_100),
        ci: millis(670),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_OPEN_HEAVIEST_WARM,
        measures: "that page the second time",
        dev: millis(20),
        cloud: millis(85),
        ci: millis(52),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_OPEN_LONGEST,
        measures: "the thread of the family with the most bytes stored: its first page of messages, the first time it's opened",
        dev: millis(200),
        cloud: millis(850),
        ci: millis(520),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_CHANGES_SMALL,
        measures: "a small thread's Changes tab: `diff/stats`, then its first file's diff, the first time after a start",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_CHANGES_TYPICAL,
        measures: "a typical thread's Changes tab, the first time after a start",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_CHANGES_HEAVIEST,
        measures: "the heaviest thread's Changes tab, the first time after a start",
        dev: millis(1_200),
        cloud: millis(5_000),
        ci: millis(3_100),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_THREADS,
        measures: "the thread list (`/api/threads`) once threads were opened",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_PROJECTS,
        measures: "the project list (`/api/projects`)",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_SEARCH,
        measures: "a search for a word in most threads (`/api/search`)",
        dev: millis(3_000),
        cloud: millis(13_000),
        ci: millis(8_000),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_SEARCH_THREADS,
        measures: "the thread list asked while that search runs: a search holds no side (ADR 0176)",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_INBOX,
        measures: "the inbox (`/api/inbox`)",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_MEMORY,
        measures: "the daemon's resident memory once started and both sides answered",
        dev: Limit::Bytes(400 * MIB),
        cloud: Limit::Bytes(400 * MIB),
        ci: Limit::Bytes(400 * MIB),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_MEMORY_HEAVIEST,
        measures: "its resident memory once the heaviest thread and its changes were opened",
        dev: Limit::Bytes(1536 * MIB),
        cloud: Limit::Bytes(1536 * MIB),
        ci: Limit::Bytes(1536 * MIB),
        status: Status::Pending(REAL_MEASURED),
    },
    // A ceiling for an 8 GB machine, at any scale (ADR 0182).
    Budget {
        name: REAL_MEMORY_PEAK,
        measures: "the most resident memory the daemon held at any point of a start, search included",
        dev: Limit::Bytes(1024 * MIB),
        cloud: Limit::Bytes(1024 * MIB),
        ci: Limit::Bytes(1024 * MIB),
        status: Status::Pending(REAL_MEASURED),
    },
    // Memory a request freed goes back within seconds (ADR 0187).
    Budget {
        name: REAL_MEMORY_SETTLED,
        measures: "its resident memory 10 s after the search, with nothing more to do",
        dev: Limit::Bytes(512 * MIB),
        cloud: Limit::Bytes(512 * MIB),
        ci: Limit::Bytes(512 * MIB),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_SEARCH_UPGRADED,
        measures: "the first search after updating, on the store as an older build left it: digests without placings, search rows without times (ADR 0191)",
        dev: millis(3_000),
        cloud: millis(13_000),
        ci: millis(8_000),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_MEMORY_UPGRADED,
        measures: "the daemon's highest resident memory on that store, until the families its digests didn't place were placed in the background",
        dev: Limit::Bytes(1536 * MIB),
        cloud: Limit::Bytes(1536 * MIB),
        ci: Limit::Bytes(1536 * MIB),
        status: Status::Pending(REAL_MEASURED),
    },
    Budget {
        name: REAL_IDLE,
        measures: "CPU of the daemon over 10 s once it settled after the search: what starting left it to do done, as adopting the stores of memory a data dir moved with",
        dev: Limit::CoreShare(0.006),
        cloud: Limit::CoreShare(0.012),
        ci: Limit::CoreShare(0.012),
        status: Status::Pending(REAL_MEASURED),
    },
    // A busy machine, the CLI and the UI's paths around it (ADR 0178).
    Budget {
        name: BUSY_HOOK,
        measures: "a hook as the agent sees it while 4 Claude Code sessions record at once on the real-shaped store, p95 of all events",
        dev: millis(50),
        cloud: millis(210),
        ci: millis(130),
        status: Status::Pending(BUSY_CATCH_UP),
    },
    Budget {
        name: BUSY_HOOK_MAX,
        measures: "the slowest hook of those 4 sessions",
        dev: millis(200),
        cloud: millis(850),
        ci: millis(520),
        status: Status::Pending(BUSY_CATCH_UP),
    },
    Budget {
        name: BUSY_THREADS,
        measures: "the thread list while those 4 sessions record, p95",
        dev: millis(100),
        cloud: millis(420),
        ci: millis(260),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: BUSY_OPEN,
        measures: "a thread's first page, the first time it's opened, while those 4 sessions record, p95",
        dev: millis(100),
        cloud: millis(420),
        ci: millis(260),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: BUSY_LIVE,
        measures: "a recording thread's first page while those 4 sessions record, p95",
        dev: millis(100),
        cloud: millis(420),
        ci: millis(260),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: BUSY_CHANGES,
        measures: "a recording thread's Changes (`diff/stats`) while those 4 sessions record, p95",
        dev: millis(200),
        cloud: millis(850),
        ci: millis(520),
        status: Status::Pending(BUSY_CATCH_UP),
    },
    Budget {
        name: BUSY_AGENT_EVENT,
        measures: "the longest event of the agent's side while those 4 sessions record",
        dev: millis(100),
        cloud: millis(420),
        ci: millis(260),
        status: Status::Pending(BUSY_CATCH_UP),
    },
    Budget {
        name: BUSY_FILES_EVENT,
        measures: "the longest event of the files' side while those 4 sessions record",
        dev: millis(250),
        cloud: millis(1060),
        ci: millis(650),
        status: Status::Pending(BUSY_CATCH_UP),
    },
    Budget {
        name: BUSY_SETTLE,
        measures: "from the last of those sessions ending until the daemon is idle",
        dev: millis(2000),
        cloud: millis(8500),
        ci: millis(5200),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: BUSY_WAL,
        measures: "the store's WAL at its largest while those 4 sessions record",
        dev: Limit::Bytes(64 * MIB),
        cloud: Limit::Bytes(64 * MIB),
        ci: Limit::Bytes(64 * MIB),
        status: Status::Pending(STORE_GROWTH),
    },
    Budget {
        name: BUSY_MEMORY,
        measures: "the most the daemon held resident (VmHWM) from its start through those 4 sessions",
        dev: Limit::Bytes(1536 * MIB),
        cloud: Limit::Bytes(1536 * MIB),
        ci: Limit::Bytes(1536 * MIB),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: BUSY_RETAINED,
        measures: "the daemon's resident memory once those sessions ended and it settled, over what it held before they began",
        dev: Limit::Bytes(256 * MIB),
        cloud: Limit::Bytes(256 * MIB),
        ci: Limit::Bytes(256 * MIB),
        status: Status::Pending(RETAINED),
    },
    Budget {
        name: BUSY_GROWTH,
        measures: "the data dir's growth over the transcript bytes those sessions wrote",
        dev: Limit::Ratio(1.5),
        cloud: Limit::Ratio(1.5),
        ci: Limit::Ratio(1.5),
        status: Status::Pending(STORE_GROWTH),
    },
    Budget {
        name: BUSY_IDLE,
        measures: "CPU of the daemon over 10 s once those sessions ended and it settled",
        dev: Limit::CoreShare(0.006),
        cloud: Limit::CoreShare(0.012),
        ci: Limit::CoreShare(0.012),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CHURN_WAIT,
        measures: "the longest the UI's requests wait while a person's `git checkout` rewrites 20,000 files of a watched 30,000-file checkout, a Bash call's rewrites them back, and the daemon takes both in",
        dev: millis(100),
        cloud: millis(420),
        ci: millis(260),
        status: Status::Pending(CHURN_QUADRATIC),
    },
    Budget {
        name: CHURN_SETTLE,
        measures: "from that `git checkout`, or the Bash call's after it, ending until the session's Changes are current, its files' side no longer behind, the longer of the two, with the agent's session live as a wrapper leaves it",
        dev: millis(3000),
        cloud: millis(9600),
        ci: millis(5900),
        status: Status::Pending(CHURN_QUADRATIC),
    },
    Budget {
        name: CHURN_PROMPT,
        measures: "the agent's next prompt hook after that `git checkout`",
        dev: millis(200),
        cloud: millis(850),
        ci: millis(520),
        status: Status::Pending(CHURN_QUADRATIC),
    },
    Budget {
        name: CHURN_TOOL,
        measures: "a Bash call's `PostToolUse` hook when its `git checkout` rewrites those 20,000 files back",
        dev: millis(500),
        cloud: millis(2120),
        ci: millis(1300),
        status: Status::Pending(CHURN_QUADRATIC),
    },
    Budget {
        name: CHURN_FILES_EVENT,
        measures: "the longest event of the files' side through both checkouts",
        dev: millis(250),
        cloud: millis(1060),
        ci: millis(650),
        status: Status::Pending(CHURN_QUADRATIC),
    },
    Budget {
        name: CHURN_MEMORY,
        measures: "the most the daemon held resident (VmHWM) through both checkouts",
        dev: Limit::Bytes(1536 * MIB),
        cloud: Limit::Bytes(1536 * MIB),
        ci: Limit::Bytes(1536 * MIB),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: START_COLD_ANSWER,
        measures: "the daemon started on the real-shaped store with the page cache dropped, to its first answer",
        dev: millis(200),
        cloud: millis(850),
        ci: millis(520),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: START_COLD_THREADS,
        measures: "the same, to its thread list",
        dev: millis(1000),
        cloud: millis(4250),
        ci: millis(2600),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: START_COLD_PAGE,
        measures: "the same, to a typical thread's first page",
        dev: millis(1500),
        cloud: millis(6380),
        ci: millis(3900),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: START_COLD_FILES,
        measures: "the same, to a small thread's `diff/stats`: the files' side's first answer",
        dev: millis(3000),
        cloud: millis(12_750),
        ci: millis(7800),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: OPEN_COLD,
        measures: "`silt open --no-browser` with no daemon and the page cache dropped, until the UI's page and its thread list are served",
        dev: millis(1000),
        cloud: millis(4250),
        ci: millis(2600),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: OPEN_WARM,
        measures: "`silt open --no-browser` with the daemon running, until the UI's page and its thread list are served",
        dev: millis(200),
        cloud: millis(850),
        ci: millis(520),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_LOG,
        measures: "`silt log` on the real-shaped store, the daemon running",
        dev: millis(200),
        cloud: millis(850),
        ci: millis(520),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_SHOW,
        measures: "`silt show` of a typical thread, the daemon running",
        dev: millis(300),
        cloud: millis(1280),
        ci: millis(780),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_HISTORY,
        measures: "`silt history --limit 50` of the heaviest thread, the daemon running",
        dev: millis(300),
        cloud: millis(1280),
        ci: millis(780),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_DIFF,
        measures: "`silt diff` of a typical thread, the daemon running",
        dev: millis(300),
        cloud: millis(1280),
        ci: millis(780),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_SEARCH,
        measures: "`silt search` for a word in most threads, the daemon running",
        dev: millis(1000),
        cloud: millis(4250),
        ci: millis(2600),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_LOG_NODAEMON,
        measures: "`silt log` with no daemon running, which starts one",
        dev: millis(1000),
        cloud: millis(4250),
        ci: millis(2600),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_CLAUDE,
        measures: "`silt claude` until Claude Code is started, the daemon running",
        dev: millis(300),
        cloud: millis(1280),
        ci: millis(780),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_CLAUDE_NODAEMON,
        measures: "`silt claude` until Claude Code is started, with no daemon running",
        dev: millis(1000),
        cloud: millis(4250),
        ci: millis(2600),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_FORK,
        measures: "`silt fork` of a typical thread until Claude Code is started in its checkout",
        dev: millis(1000),
        cloud: millis(4250),
        ci: millis(2600),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_RESUME,
        measures: "`silt resume` of the heaviest thread until Claude Code is started in its checkout",
        dev: millis(2000),
        cloud: millis(8500),
        ci: millis(5200),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: CLI_IMPORT,
        measures: "`silt import` of a 100 MB transcript into the real-shaped store, the daemon running",
        dev: millis(2000),
        cloud: millis(8500),
        ci: millis(5200),
        status: Status::Pending(IMPORT_HELD),
    },
    Budget {
        name: ACP_START,
        measures: "a thread started from the web UI with an ACP agent whose turn takes 300 ms (`silt-fake-agent`), until its answer is on the thread's page, on the real-shaped store",
        dev: millis(500),
        cloud: millis(2_130),
        ci: millis(1_300),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: ACP_PROMPT,
        measures: "that thread's next prompt until its answer is on the page, the agent's 300 ms included",
        dev: millis(400),
        cloud: millis(1_700),
        ci: millis(1_040),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: IDLE_CPU,
        measures: "CPU of the daemon left alone for a minute on the real-shaped store, once the heaviest thread was opened",
        dev: Limit::CoreShare(0.002),
        cloud: Limit::CoreShare(0.004),
        ci: Limit::CoreShare(0.004),
        status: Status::Pending(BUSY_MEASURED),
    },
    Budget {
        name: IDLE_GROWTH,
        measures: "how much the daemon's resident memory grew over that minute",
        dev: Limit::Bytes(8 * MIB),
        cloud: Limit::Bytes(8 * MIB),
        ci: Limit::Bytes(8 * MIB),
        status: Status::Pending(BUSY_MEASURED),
    },
    // More than one machine, and the server (ADR 0180).
    Budget {
        name: MULTI_PUSH_FIRST,
        measures: "machine A's daemon, just signed in, pushing the whole real-shaped store (ADR 0175) to a server, until the server holds every delta",
        dev: millis(5_000),
        cloud: millis(22_000),
        ci: millis(13_000),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_LISTED,
        measures: "a brand-new machine signed in to that server, from its daemon's start to listing every thread A has",
        dev: millis(3_000),
        cloud: millis(13_000),
        ci: millis(7_800),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_SHOW_SMALL,
        measures: "on that machine, from asking for a small thread to its first page as long as on A",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_SHOW_TYPICAL,
        measures: "the same for a typical thread",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_SHOW_HEAVIEST,
        measures: "the same for the heaviest thread",
        dev: millis(2_000),
        cloud: millis(8_700),
        ci: millis(5_200),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_RESUME_SMALL,
        measures: "on that machine, `silt resume` of the small thread from the same moment, until its agent starts",
        dev: millis(1_000),
        cloud: millis(4_300),
        ci: millis(2_600),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_RESUME_TYPICAL,
        measures: "the same for the typical thread",
        dev: millis(1_000),
        cloud: millis(4_300),
        ci: millis(2_600),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_RESUME_HEAVIEST,
        measures: "the same for the heaviest thread",
        dev: millis(3_000),
        cloud: millis(13_000),
        ci: millis(7_800),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_SYNCED,
        measures: "the brand-new machine's start to holding every delta the server has: the first sync of a whole store",
        dev: millis(10_000),
        cloud: millis(43_000),
        ci: millis(26_000),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_OPEN_SYNCED,
        measures: "on that machine, the typical thread's first page, asked for the moment it holds every delta: what the work catching up leaves behind holds it up (#799)",
        dev: millis(100),
        cloud: millis(430),
        ci: millis(260),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_MEMORY,
        measures: "that machine's daemon's resident memory once it holds the whole store",
        dev: Limit::Bytes(1536 * MIB),
        cloud: Limit::Bytes(1536 * MIB),
        ci: Limit::Bytes(1536 * MIB),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_LIVE,
        measures: "a line A's agent writes, from its turn's end to another machine's open thread showing it, median of 10",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_NEW_THREAD,
        measures: "a thread started on A, from `silt track` to another machine, running and caught up, listing it, median of 6",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_RESUME_CURRENT_SMALL,
        measures: "`silt resume` of the small thread on a machine up to date with A's last turn, A stopped",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_RESUME_CURRENT_TYPICAL,
        measures: "the same for the typical thread",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_RESUME_CURRENT_HEAVIEST,
        measures: "the same for the heaviest thread",
        dev: millis(1_000),
        cloud: millis(4_300),
        ci: millis(2_600),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_PUSH_DAY,
        measures: "A's daemon starting with a day's work unpushed (ADR 0180) until the server holds it",
        dev: millis(2_000),
        cloud: millis(8_700),
        ci: millis(5_200),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_RESUME_BEHIND_SMALL,
        measures: "`silt resume` of the small thread on a machine a day behind, as soon as its daemon answers",
        dev: millis(1_000),
        cloud: millis(4_300),
        ci: millis(2_600),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_RESUME_BEHIND_TYPICAL,
        measures: "the same for the typical thread",
        dev: millis(1_000),
        cloud: millis(4_300),
        ci: millis(2_600),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_RESUME_BEHIND_HEAVIEST,
        measures: "the same for the heaviest thread",
        dev: millis(2_000),
        cloud: millis(8_700),
        ci: millis(5_200),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_CATCHUP,
        measures: "that machine's start to holding the day's work",
        dev: millis(3_000),
        cloud: millis(13_000),
        ci: millis(7_800),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_SWITCH,
        measures: "the window switched to another running machine: its sidebar's requests and a thread's first page at once, until the last answers",
        dev: millis(100),
        cloud: millis(430),
        ci: millis(260),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_POLL,
        measures: "a daemon's CPU while All machines asks it for its threads every 3 s (ADR 0136)",
        dev: Limit::CoreShare(0.01),
        cloud: Limit::CoreShare(0.02),
        ci: Limit::CoreShare(0.02),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: IDLE_SIGNED_IN,
        measures: "CPU of machine A's daemon, signed in and caught up, left alone for 30 s once it settled (#780)",
        dev: Limit::CoreShare(0.002),
        cloud: Limit::CoreShare(0.004),
        ci: Limit::CoreShare(0.004),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: IDLE_SIGNED_IN_WAKEUPS,
        measures: "the times a second its threads were woken over the same 30 s (#780)",
        dev: Limit::Rate(2.0),
        cloud: Limit::Rate(4.0),
        ci: Limit::Rate(4.0),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_FORK,
        measures: "forking the heaviest thread, on a machine that holds it",
        dev: millis(1_000),
        cloud: millis(4_300),
        ci: millis(2_600),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_FORK_TURN,
        measures: "the slowest hook of an agent's first turn in the fork of a thread holding a whole 10,000-file project: a prompt, a file written and its tool's end every 300 ms for 3 s from the fork, and its end (#700)",
        dev: millis(200),
        cloud: millis(870),
        ci: millis(520),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_MR_OPEN,
        measures: "on C, opening a merge request from the heaviest thread's fork a second after its change was recorded (#700)",
        dev: millis(200),
        cloud: millis(870),
        ci: millis(520),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_MR_OPEN_SMALL,
        measures: "the same from the small thread's fork",
        dev: millis(100),
        cloud: millis(430),
        ci: millis(260),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_MR_REACH,
        measures: "the fork's merge request, from its creation to the target's machine listing it",
        dev: millis(1_000),
        cloud: millis(4_300),
        ci: millis(2_600),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_MR_VIEW,
        measures: "the merge request's page with its diff (`/api/mrs/<id>`) on the target's machine",
        dev: millis(200),
        cloud: millis(870),
        ci: millis(520),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_MR,
        measures: "the same page in the hosted app, which asks a machine for it",
        dev: millis(300),
        cloud: millis(1_300),
        ci: millis(780),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: MULTI_MR_MERGE,
        measures: "approving and merging that merge request on the target's machine",
        dev: millis(1_000),
        cloud: millis(4_300),
        ci: millis(2_600),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: SERVER_START_REAL,
        measures: "the server restarted holding the real-shaped store, until it listens",
        dev: millis(2_000),
        cloud: millis(8_700),
        ci: millis(5_200),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: SERVER_MEMORY_REAL,
        measures: "the server's resident memory once it listens again",
        dev: Limit::Bytes(1536 * MIB),
        cloud: Limit::Bytes(1536 * MIB),
        ci: Limit::Bytes(1536 * MIB),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_THREADS,
        measures: "the hosted app's thread list for the store's owner, the first time",
        dev: millis(100),
        cloud: millis(430),
        ci: millis(260),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_OPEN_SMALL,
        measures: "the hosted app's first page of the small thread",
        dev: millis(100),
        cloud: millis(430),
        ci: millis(260),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_OPEN_TYPICAL,
        measures: "the same for the typical thread",
        dev: millis(100),
        cloud: millis(430),
        ci: millis(260),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_OPEN_HEAVIEST,
        measures: "the same for the heaviest thread",
        dev: millis(200),
        cloud: millis(870),
        ci: millis(520),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_OPEN_HEAVIEST_LET_GO,
        measures: "the hosted app's `opened` of the heaviest thread once nothing holds its family's room, as after the server let it go unused (#704)",
        dev: millis(200),
        cloud: millis(870),
        ci: millis(520),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_SEARCH,
        measures: "the hosted app's search for a word in most threads",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_INBOX,
        measures: "the hosted app's inbox",
        dev: millis(50),
        cloud: millis(220),
        ci: millis(130),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_MRS,
        measures: "the hosted app's merge requests",
        dev: millis(100),
        cloud: millis(430),
        ci: millis(260),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_PROJECTS,
        measures: "the hosted app's projects",
        dev: millis(50),
        cloud: millis(220),
        ci: millis(130),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: APP_REAL_THREADS_OTHER,
        measures: "the thread list for each of two teammates, median",
        dev: millis(100),
        cloud: millis(430),
        ci: millis(260),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: SERVER_MEMORY_READ,
        measures: "the server's resident memory once the three people read",
        dev: Limit::Bytes(2048 * MIB),
        cloud: Limit::Bytes(2048 * MIB),
        ci: Limit::Bytes(2048 * MIB),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: SERVER_FANOUT,
        measures: "four brand-new machines pulling the whole store at once, until each holds it",
        dev: millis(15_000),
        cloud: millis(65_000),
        ci: millis(39_000),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: SERVER_FANOUT_CPU,
        measures: "the server's CPU over that pull",
        dev: Limit::CoreShare(1.5),
        cloud: Limit::CoreShare(3.0),
        ci: Limit::CoreShare(3.0),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: SERVER_FANOUT_MEMORY,
        measures: "the server's most resident memory over that pull",
        dev: Limit::Bytes(2048 * MIB),
        cloud: Limit::Bytes(2048 * MIB),
        ci: Limit::Bytes(2048 * MIB),
        status: Status::Pending(MULTI_MEASURED),
    },
    Budget {
        name: SERVER_LIVE_FANOUT,
        measures: "a line on A until all four machines show it, median of 5",
        dev: millis(500),
        cloud: millis(2_200),
        ci: millis(1_300),
        status: Status::Pending(MULTI_MEASURED),
    },
];

pub fn budget(name: &str) -> Option<&'static Budget> {
    BUDGETS.iter().find(|budget| budget.name == name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Within,
    Over,
    /// The measurement is of another kind than the limit.
    Mismatched,
}

pub fn verdict(limit: Limit, measured: Measured) -> Verdict {
    let within = match (limit, measured) {
        (Limit::Time(limit), Measured::Time(measured)) => measured < limit,
        (Limit::Ratio(limit), Measured::Ratio(measured)) => measured <= limit,
        (Limit::CoreShare(limit), Measured::CoreShare(measured)) => measured <= limit,
        (Limit::Bytes(limit), Measured::Bytes(measured)) => measured <= limit,
        (Limit::Rate(limit), Measured::Rate(measured)) => measured <= limit,
        _ => return Verdict::Mismatched,
    };
    if within { Verdict::Within } else { Verdict::Over }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Time(limit) => write!(f, "< {}", Measured::Time(*limit)),
            Self::Ratio(limit) => write!(f, "≤ {limit:.2}×"),
            Self::CoreShare(limit) => write!(f, "≤ {}", Measured::CoreShare(*limit)),
            Self::Bytes(limit) => write!(f, "≤ {}", Measured::Bytes(*limit)),
            Self::Rate(limit) => write!(f, "≤ {}", Measured::Rate(*limit)),
            Self::Described(text) => f.write_str(text),
        }
    }
}

impl fmt::Display for Measured {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Time(time) if *time < Duration::from_secs(1) => write!(f, "{:.1} ms", time.as_secs_f64() * 1000.0),
            Self::Time(time) => write!(f, "{:.2} s", time.as_secs_f64()),
            Self::Ratio(ratio) => write!(f, "{ratio:.2}×"),
            Self::CoreShare(share) => write!(f, "{:.2} % of a core", share * 100.0),
            Self::Rate(rate) => write!(f, "{rate:.1} /s"),
            #[expect(clippy::cast_precision_loss, reason = "a size shown to two places")]
            Self::Bytes(bytes) if *bytes >= 1 << 30 => write!(f, "{:.2} GiB", *bytes as f64 / f64::from(1u32 << 30)),
            #[expect(clippy::cast_precision_loss, reason = "a size shown to one place")]
            Self::Bytes(bytes) => write!(f, "{:.1} MiB", *bytes as f64 / f64::from(1u32 << 20)),
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Enforced => f.write_str("enforced"),
            Self::Pending(task) => write!(f, "pending, {task}"),
            Self::Elsewhere(place) => write!(f, "measured by {place}"),
        }
    }
}

/// The smaller of two measurements of one budget, all of which are better
/// smaller; `again` when they're of different kinds.
pub fn better(first: Measured, again: Measured) -> Measured {
    match (first, again) {
        (Measured::Time(first), Measured::Time(again)) => Measured::Time(first.min(again)),
        (Measured::Ratio(first), Measured::Ratio(again)) => Measured::Ratio(first.min(again)),
        (Measured::CoreShare(first), Measured::CoreShare(again)) => Measured::CoreShare(first.min(again)),
        (Measured::Bytes(first), Measured::Bytes(again)) => Measured::Bytes(first.min(again)),
        _ => again,
    }
}

/// One row of the report.
pub fn line(budget: &Budget, machine: Machine, measured: Option<Measured>) -> String {
    let limit = budget.limit(machine);
    let (shown, verdict) = match measured {
        Some(measured) => (measured.to_string(), verdict_word(verdict(limit, measured))),
        None => ("-".to_owned(), "not measured"),
    };
    format!("{:<23} {:>18}  {:<30} {:<13} {}", budget.name, shown, limit.to_string(), verdict, budget.status)
}

/// What the gate prints for an enforced budget that's over.
pub fn failure(budget: &Budget, limits: Machine, measured: Measured, machine: &str) -> String {
    format!(
        "over budget: {} ({}) measured {measured}, limit {}, on {machine} with {limits}",
        budget.name,
        budget.measures,
        budget.limit(limits)
    )
}

/// What the gate prints for an enforced budget that's over, but by no more
/// than the tolerance it was run with (ADR 0052).
pub fn tolerated(budget: &Budget, limits: Machine, measured: Measured, tolerance: u32, machine: &str) -> String {
    format!(
        "slower than budget: {} ({}) measured {measured}, limit {}, on {machine} with {limits}; passed, as within {tolerance} % of it",
        budget.name,
        budget.measures,
        budget.limit(limits)
    )
}

/// What's printed for a budget held to another machine's limit that's
/// over the dev limit, which stays the target (ADR 0037). It doesn't fail.
pub fn off_target(budget: &Budget, measured: Measured) -> Option<String> {
    (verdict(budget.dev, measured) == Verdict::Over)
        .then(|| format!("off target: {} measured {measured}, dev target {}", budget.name, budget.dev))
}

/// The report as a Markdown table, for a GitHub Actions job's summary.
pub fn summary(shown: &[&Budget], limits: Machine, measured: &HashMap<&str, Measured>, machine: &str) -> String {
    let mut out = format!("### Performance budgets\n\nOn {machine}, with {limits}.\n\n");
    if limits == Machine::Dev {
        out.push_str("| Budget | Measured | Limit | |\n|---|---|---|---|\n");
    } else {
        out.push_str("| Budget | Measured | Limit | | Dev target | |\n|---|---|---|---|---|---|\n");
    }
    for budget in shown {
        let measured = measured.get(budget.name).copied();
        let (value, held, target) = match measured {
            Some(measured) => {
                (measured.to_string(), mark(verdict(budget.limit(limits), measured)), mark(verdict(budget.dev, measured)))
            }
            None => ("-".to_owned(), "", ""),
        };
        let limit = budget.limit(limits);
        if limits == Machine::Dev {
            out.push_str(&format!("| `{}` | {value} | {limit} | {held} |\n", budget.name));
        } else {
            out.push_str(&format!("| `{}` | {value} | {limit} | {held} | {} | {target} |\n", budget.name, budget.dev));
        }
    }
    out.push('\n');
    out
}

fn mark(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Within => "✅",
        Verdict::Over => "❌",
        Verdict::Mismatched => "",
    }
}

fn verdict_word(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Within => "within",
        Verdict::Over => "OVER",
        Verdict::Mismatched => "mismatched",
    }
}

/// The median of `times`, which takes the middle of three runs as ADR 0034
/// asks for budgets in milliseconds.
pub fn median(mut times: Vec<Duration>) -> Option<Duration> {
    times.sort();
    times.get(times.len() / 2).copied()
}

/// The `quantile` (0 to 1) of `times`, nearest rank.
pub fn quantile(mut times: Vec<Duration>, quantile: f64) -> Option<Duration> {
    times.sort();
    let last = times.len().checked_sub(1)?;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "an index into a short list"
    )]
    let index = (last as f64 * quantile).round() as usize;
    times.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_at_its_limit_is_over() {
        let limit = Limit::Time(Duration::from_secs(1));
        assert_eq!(verdict(limit, Measured::Time(Duration::from_millis(999))), Verdict::Within);
        assert_eq!(verdict(limit, Measured::Time(Duration::from_secs(1))), Verdict::Over);
    }

    #[test]
    fn a_ratio_or_share_at_its_limit_is_within() {
        assert_eq!(verdict(Limit::Ratio(1.5), Measured::Ratio(1.5)), Verdict::Within);
        assert_eq!(verdict(Limit::Ratio(1.5), Measured::Ratio(1.51)), Verdict::Over);
        assert_eq!(verdict(Limit::CoreShare(0.001), Measured::CoreShare(0.0005)), Verdict::Within);
        assert_eq!(verdict(Limit::CoreShare(0.001), Measured::CoreShare(0.01)), Verdict::Over);
    }

    #[test]
    fn a_measurement_of_another_kind_never_passes() {
        assert_eq!(verdict(Limit::Ratio(1.5), Measured::Time(Duration::ZERO)), Verdict::Mismatched);
        assert_eq!(verdict(Limit::Described("elsewhere"), Measured::Ratio(0.0)), Verdict::Mismatched);
    }

    #[test]
    fn every_budget_measured_here_has_a_comparable_limit() {
        for budget in BUDGETS {
            for limit in [budget.dev, budget.cloud, budget.ci] {
                let comparable = !matches!(limit, Limit::Described(_));
                assert_eq!(comparable, !matches!(budget.status, Status::Elsewhere(_)), "{}", budget.name);
            }
        }
    }

    #[test]
    fn another_machines_limit_is_of_the_same_kind_and_never_tighter() {
        for budget in BUDGETS {
            for other in [budget.cloud, budget.ci] {
                let looser = match (budget.dev, other) {
                    (Limit::Time(dev), Limit::Time(other)) => other >= dev,
                    (Limit::Ratio(dev), Limit::Ratio(other))
                    | (Limit::CoreShare(dev), Limit::CoreShare(other))
                    | (Limit::Rate(dev), Limit::Rate(other)) => other >= dev,
                    (Limit::Bytes(dev), Limit::Bytes(other)) => other >= dev,
                    (Limit::Described(_), Limit::Described(_)) => true,
                    _ => false,
                };
                assert!(looser, "{}", budget.name);
            }
        }
    }

    #[test]
    fn the_machine_is_chosen_by_name_or_by_where_it_runs() {
        let env = |chosen, remote, actions| Env { chosen, remote, actions };
        assert_eq!(Machine::choose(env(None, None, None)), Ok(Machine::Dev));
        assert_eq!(Machine::choose(env(None, Some("true"), None)), Ok(Machine::Cloud));
        assert_eq!(Machine::choose(env(None, Some("false"), None)), Ok(Machine::Dev));
        assert_eq!(Machine::choose(env(None, None, Some("true"))), Ok(Machine::Ci));
        assert_eq!(Machine::choose(env(None, Some("true"), Some("true"))), Ok(Machine::Ci));
        assert_eq!(Machine::choose(env(Some("dev"), Some("true"), Some("true"))), Ok(Machine::Dev));
        assert_eq!(Machine::choose(env(Some("cloud"), None, None)), Ok(Machine::Cloud));
        assert_eq!(Machine::choose(env(Some("ci"), None, None)), Ok(Machine::Ci));
        assert!(Machine::choose(env(Some("laptop"), None, None)).is_err());
    }

    #[test]
    fn the_summary_puts_the_dev_target_beside_another_machines_limit() {
        let shown = [budget(SYNC_PULL).expect("listed"), budget(SYNC_PUSH).expect("listed")];
        let measured = HashMap::from([(SYNC_PULL, Measured::Time(Duration::from_millis(1_300)))]);
        let summary = summary(&shown, Machine::Ci, &measured, "4 cores, ext2/ext3");
        assert!(summary.contains("On 4 cores, ext2/ext3, with CI limits."), "{summary}");
        assert!(summary.contains("| `sync.pull` | 1.30 s | < 2.60 s | ✅ | < 1.00 s | ❌ |"), "{summary}");
        assert!(summary.contains("| `sync.push` | - | < 3.00 s |  | < 1.00 s |  |"), "{summary}");
    }

    #[test]
    fn only_a_measurement_over_the_dev_limit_is_off_target() {
        let budget = budget(SYNC_PULL).expect("listed");
        assert_eq!(off_target(budget, Measured::Time(Duration::from_millis(900))), None);
        assert_eq!(
            off_target(budget, Measured::Time(Duration::from_millis(1_300))).as_deref(),
            Some("off target: sync.pull measured 1.30 s, dev target < 1.00 s")
        );
    }

    #[test]
    fn bytes_at_their_limit_are_within() {
        assert_eq!(verdict(Limit::Bytes(100), Measured::Bytes(100)), Verdict::Within);
        assert_eq!(verdict(Limit::Bytes(100), Measured::Bytes(101)), Verdict::Over);
        assert_eq!(verdict(Limit::Bytes(100).raised(50), Measured::Bytes(150)), Verdict::Within);
    }

    #[test]
    fn names_are_unique() {
        for (index, budget) in BUDGETS.iter().enumerate() {
            assert!(BUDGETS[index + 1..].iter().all(|other| other.name != budget.name), "{}", budget.name);
        }
    }

    #[test]
    fn a_failure_names_the_budget_its_limit_and_the_measurement() {
        let budget = budget(RECORD_IMPORT).expect("listed");
        let message = failure(budget, Machine::Dev, Measured::Time(Duration::from_millis(1_500)), "32 cores, ext2/ext3");
        assert_eq!(
            message,
            "over budget: record.import (tracking a 100 MB transcript, the daemon already running) \
             measured 1.50 s, limit < 1.00 s, on 32 cores, ext2/ext3 with dev limits"
        );
    }

    #[test]
    fn a_limit_raised_by_half_lets_through_up_to_half_again() {
        let limit = Limit::Time(Duration::from_secs(1)).raised(50);
        assert_eq!(verdict(limit, Measured::Time(Duration::from_millis(1_490))), Verdict::Within);
        assert_eq!(verdict(limit, Measured::Time(Duration::from_millis(1_500))), Verdict::Over);
        assert_eq!(verdict(Limit::Ratio(1.5).raised(50), Measured::Ratio(2.25)), Verdict::Within);
        assert_eq!(Limit::CoreShare(0.001).raised(0), Limit::CoreShare(0.001));
    }

    #[test]
    fn measurements_read_in_their_units() {
        assert_eq!(Measured::Time(Duration::from_micros(12_340)).to_string(), "12.3 ms");
        assert_eq!(Measured::Ratio(2.04).to_string(), "2.04×");
        assert_eq!(Measured::CoreShare(0.0123).to_string(), "1.23 % of a core");
        assert_eq!(Limit::CoreShare(0.001).to_string(), "≤ 0.10 % of a core");
        assert_eq!(Measured::Bytes(300 << 20).to_string(), "300.0 MiB");
        assert_eq!(Limit::Bytes(3 << 29).to_string(), "≤ 1.50 GiB");
    }

    #[test]
    fn the_better_of_two_runs_stands() {
        let (fast, slow) = (Duration::from_millis(18), Duration::from_millis(21));
        assert_eq!(better(Measured::Time(slow), Measured::Time(fast)), Measured::Time(fast));
        assert_eq!(better(Measured::Time(fast), Measured::Time(slow)), Measured::Time(fast));
        assert_eq!(better(Measured::CoreShare(0.002), Measured::CoreShare(0.0005)), Measured::CoreShare(0.0005));
    }

    #[test]
    fn the_median_of_three_is_the_middle_one() {
        let times = [30, 10, 20].map(Duration::from_millis).to_vec();
        assert_eq!(median(times), Some(Duration::from_millis(20)));
        assert_eq!(median(Vec::new()), None);
    }

    #[test]
    fn the_p95_of_forty_is_near_the_top() {
        let times: Vec<Duration> = (1..=40).map(Duration::from_millis).collect();
        assert_eq!(quantile(times, 0.95), Some(Duration::from_millis(38)));
    }
}
