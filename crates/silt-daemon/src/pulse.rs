//! Where each side of the daemon spends its time, as its log tells it
//! (ADR 0173):
//! - every turn, and every step of loading, is timed by its parts, and told
//!   with them when it's slow;
//! - a side still in one turn after a while is told of while it's in it, by
//!   a watchdog on a thread of its own: a turn that never ends, or a daemon
//!   killed in one, still leaves a line;
//! - each side's health is told every minute it was busy, and now and then
//!   when it wasn't.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use silt_types::FamilyId;
use tracing::{info, warn};

use crate::log_hub::Side;

/// A turn or a step of loading this long is told with its parts.
pub(crate) const SLOW: Duration = Duration::from_millis(250);

/// How often the watchdog looks.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// How often each side's health is weighed, and told if it was busy.
const HEALTH_EVERY: Duration = Duration::from_secs(60);

/// How long a side's health goes untold while it was quiet.
const QUIET_HEALTH_EVERY: Duration = Duration::from_secs(15 * 60);

/// Below this share of a minute in turns, with nothing slow and no family
/// waited for, a side was quiet.
const BUSY_SHARE: f64 = 0.05;

/// This many families loaded and as many let go of in one minute is a side
/// loading what it can't keep.
const CHURN: u64 = 20;

/// What one side of a daemon, or a daemon with one, tells of its time.
#[derive(Clone)]
pub(crate) struct Pulse(Arc<Inner>);

struct Inner {
    side: &'static str,
    doing: Mutex<Option<Doing>>,
    window: Mutex<Window>,
    loads: Arc<Loads>,
    memory: Mutex<Memory>,
}

/// The turn or the load a side is in.
struct Doing {
    what: String,
    step: &'static str,
    since: Instant,
    step_since: Instant,
    loads: LoadCount,
    /// How many times the watchdog told of it already.
    told: u32,
}

/// What a side did since its health was last weighed.
#[derive(Default)]
struct Window {
    turns: u64,
    busy: Duration,
    slow: u64,
    slowest: Option<(String, Duration)>,
    queued: usize,
}

/// What the families held by a side take, as it last let go of some.
#[derive(Debug, Default, Clone, Copy)]
struct Memory {
    held: usize,
    bytes: u64,
    budget: u64,
}

/// The families a side's loader loaded, and those it let go of. The loader
/// counts on its own thread.
#[derive(Default)]
pub(crate) struct Loads {
    waited: AtomicU64,
    waited_us: AtomicU64,
    ahead: AtomicU64,
    let_go: AtomicU64,
    /// The family the loader is on, and since when.
    loading: Mutex<Option<(FamilyId, Instant)>>,
}

/// [`Loads`] at one moment, to take one from another.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LoadCount {
    /// Families loaded while the side waited for them.
    pub(crate) waited: u64,
    pub(crate) waited_for: Duration,
    /// Families loaded ahead, while the side went on.
    pub(crate) ahead: u64,
    pub(crate) let_go: u64,
}

impl std::ops::Sub for LoadCount {
    type Output = Self;

    fn sub(self, earlier: Self) -> Self {
        Self {
            waited: self.waited.saturating_sub(earlier.waited),
            waited_for: self.waited_for.saturating_sub(earlier.waited_for),
            ahead: self.ahead.saturating_sub(earlier.ahead),
            let_go: self.let_go.saturating_sub(earlier.let_go),
        }
    }
}

impl Loads {
    pub(crate) fn count(&self) -> LoadCount {
        LoadCount {
            waited: self.waited.load(Ordering::Relaxed),
            waited_for: Duration::from_micros(self.waited_us.load(Ordering::Relaxed)),
            ahead: self.ahead.load(Ordering::Relaxed),
            let_go: self.let_go.load(Ordering::Relaxed),
        }
    }

    /// The loader starts on `family`.
    pub(crate) fn loading(&self, family: FamilyId) {
        *self.loading.lock().unwrap_or_else(PoisonError::into_inner) = Some((family, Instant::now()));
    }

    pub(crate) fn idle(&self) {
        *self.loading.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// A side waited `waited` for a family to load.
    pub(crate) fn waited(&self, waited: Duration) {
        self.waited.fetch_add(1, Ordering::Relaxed);
        self.waited_us.fetch_add(u64::try_from(waited.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// A family was loaded ahead, while the side went on.
    pub(crate) fn ahead(&self) {
        self.ahead.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn let_go(&self) {
        self.let_go.fetch_add(1, Ordering::Relaxed);
    }

    fn on(&self) -> Option<(FamilyId, Duration)> {
        self.loading.lock().unwrap_or_else(PoisonError::into_inner).map(|(family, since)| (family, since.elapsed()))
    }
}

/// The name a side goes by in the log.
pub(crate) fn side_name(side: Option<Side>) -> &'static str {
    match side {
        Some(Side::Agent) => "agent",
        Some(Side::Files) => "files",
        None => "daemon",
    }
}

impl Pulse {
    pub(crate) fn new(side: Option<Side>) -> Self {
        Self(Arc::new(Inner {
            side: side_name(side),
            doing: Mutex::default(),
            window: Mutex::default(),
            loads: Arc::default(),
            memory: Mutex::default(),
        }))
    }

    pub(crate) fn side(&self) -> &'static str {
        self.0.side
    }

    /// What the side's loader counts in.
    pub(crate) fn loads(&self) -> Arc<Loads> {
        Arc::clone(&self.0.loads)
    }

    /// The side starts `what`, with its step `first`.
    pub(crate) fn begin(&self, what: impl Into<String>, first: &'static str) -> Steps {
        let now = Instant::now();
        let loads = self.0.loads.count();
        let what = what.into();
        *self.0.doing.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Doing { what, step: first, since: now, step_since: now, loads, told: 0 });
        Steps { pulse: self.clone(), began: now, step: (first, now), parts: Vec::new(), loads }
    }

    /// A turn on `what` ended, as `timed`, with `queued` events waiting as
    /// it began.
    pub(crate) fn turned(&self, what: &str, timed: &Timed, queued: usize) {
        let mut window = self.0.window.lock().unwrap_or_else(PoisonError::into_inner);
        window.turns += 1;
        window.busy += timed.total;
        window.queued = window.queued.max(queued);
        if timed.total >= SLOW {
            window.slow += 1;
        }
        if window.slowest.as_ref().is_none_or(|(_, slowest)| timed.total > *slowest) {
            window.slowest = Some((what.to_owned(), timed.total));
        }
    }

    /// What the families the side holds take, against its budget.
    pub(crate) fn memory(&self, held: usize, bytes: u64, budget: u64) {
        *self.0.memory.lock().unwrap_or_else(PoisonError::into_inner) = Memory { held, bytes, budget };
    }

    /// Tells of the side if it's been in one turn long enough to tell of
    /// again.
    fn look(&self) {
        let mut doing = self.0.doing.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(doing) = doing.as_mut() else {
            return;
        };
        let held = doing.since.elapsed();
        if held < stuck_told_after(doing.told) {
            return;
        }
        doing.told += 1;
        let loads = self.0.loads.count() - doing.loads;
        let (loading, loading_for) = match self.0.loads.on() {
            Some((family, since)) => (Some(family.to_string()), Some(since.as_secs())),
            None => (None, None),
        };
        warn!(
            side = self.0.side,
            doing = %doing.what,
            step = doing.step,
            for_s = held.as_secs(),
            step_for_s = doing.step_since.elapsed().as_secs(),
            waited_loads = loads.waited,
            waited_load_ms = loads.waited_for.as_millis(),
            loading,
            loading_for_s = loading_for,
            "a side is still in one turn; what else it has to do waits"
        );
    }

    /// The side's health since it was last weighed, starting over.
    fn weigh(&self, over: Duration, loads_then: LoadCount) -> Health {
        let window = std::mem::take(&mut *self.0.window.lock().unwrap_or_else(PoisonError::into_inner));
        let memory = *self.0.memory.lock().unwrap_or_else(PoisonError::into_inner);
        Health {
            over,
            turns: window.turns,
            busy: window.busy,
            slow: window.slow,
            slowest: window.slowest,
            queued: window.queued,
            loads: self.0.loads.count() - loads_then,
            memory,
        }
    }
}

/// When the watchdog tells of a side still in one turn, by how many times
/// it told of it already: after 10 s, 30 s, a minute, 2 and 5 minutes,
/// then every 5 minutes.
fn stuck_told_after(told: u32) -> Duration {
    const FIRST: [u64; 5] = [10, 30, 60, 120, 300];
    let secs = match FIRST.get(told as usize) {
        Some(secs) => *secs,
        None => 300 * (u64::from(told) - 3),
    };
    Duration::from_secs(secs)
}

/// The parts of a turn or of a load, timed as they go.
pub(crate) struct Steps {
    pulse: Pulse,
    began: Instant,
    step: (&'static str, Instant),
    parts: Vec<(&'static str, Duration)>,
    loads: LoadCount,
}

impl Steps {
    /// The step before is done; `step` starts.
    pub(crate) fn then(&mut self, step: &'static str) {
        let now = Instant::now();
        let (done, since) = std::mem::replace(&mut self.step, (step, now));
        self.parts.push((done, now - since));
        if let Some(doing) = self.pulse.0.doing.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            doing.step = step;
            doing.step_since = now;
        }
    }

    pub(crate) fn end(mut self) -> Timed {
        let now = Instant::now();
        let (done, since) = self.step;
        self.parts.push((done, now - since));
        *self.pulse.0.doing.lock().unwrap_or_else(PoisonError::into_inner) = None;
        Timed { total: now - self.began, parts: self.parts, loads: self.pulse.0.loads.count() - self.loads }
    }
}

/// A turn or a load as timed.
#[derive(Debug)]
pub(crate) struct Timed {
    pub(crate) total: Duration,
    pub(crate) parts: Vec<(&'static str, Duration)>,
    /// The families loaded meanwhile.
    pub(crate) loads: LoadCount,
}

impl Timed {
    pub(crate) fn ms(&self) -> u128 {
        self.total.as_millis()
    }

    /// Each part with its milliseconds, as `catch_up=3 event=40`.
    pub(crate) fn parts(&self) -> String {
        let mut said = String::new();
        for (name, took) in &self.parts {
            if !said.is_empty() {
                said.push(' ');
            }
            let _ = write!(said, "{name}={}", took.as_millis());
        }
        said
    }
}

/// A side's health over a while.
#[derive(Debug, Default)]
struct Health {
    over: Duration,
    turns: u64,
    busy: Duration,
    slow: u64,
    slowest: Option<(String, Duration)>,
    queued: usize,
    loads: LoadCount,
    memory: Memory,
}

impl Health {
    fn busy_share(&self) -> f64 {
        if self.over.is_zero() { 0.0 } else { self.busy.as_secs_f64() / self.over.as_secs_f64() }
    }

    /// Whether to tell of it, `quiet_for` since it was last told.
    fn worth_telling(&self, quiet_for: Duration) -> bool {
        self.busy_share() >= BUSY_SHARE || self.slow > 0 || self.loads.waited > 0 || quiet_for >= QUIET_HEALTH_EVERY
    }

    /// Whether the side loaded families only to let go of them.
    fn churns(&self) -> bool {
        self.loads.waited + self.loads.ahead >= CHURN && self.loads.let_go >= CHURN
    }

    fn tell(&self, side: &'static str) {
        let (slowest, slowest_ms) = match &self.slowest {
            Some((what, took)) => (Some(what.as_str()), Some(took.as_millis())),
            None => (None, None),
        };
        info!(
            target: "silt_daemon::health",
            side,
            over_s = self.over.as_secs(),
            turns = self.turns,
            busy_pct = (self.busy_share() * 100.0).round() as u64,
            slow_turns = self.slow,
            slowest,
            slowest_ms,
            max_queued = self.queued,
            waited_loads = self.loads.waited,
            waited_load_ms = self.loads.waited_for.as_millis(),
            ahead_loads = self.loads.ahead,
            let_go = self.loads.let_go,
            families_held = self.memory.held,
            held_mb = self.memory.bytes / MB,
            budget_mb = self.memory.budget / MB,
            "health"
        );
        if self.churns() {
            warn!(
                side,
                loaded = self.loads.waited + self.loads.ahead,
                let_go = self.loads.let_go,
                budget_mb = self.memory.budget / MB,
                "families are loaded and let go of again and again: something reads families the side doesn't keep"
            );
        }
    }
}

const MB: u64 = 1024 * 1024;

/// Watches every side it's given, on a thread of its own, until none is
/// left.
#[derive(Clone)]
pub(crate) struct Watchdog(Arc<Mutex<Vec<Weak<Inner>>>>);

impl Watchdog {
    pub(crate) fn start() -> Self {
        let watched: Arc<Mutex<Vec<Weak<Inner>>>> = Arc::default();
        let watching = Arc::clone(&watched);
        let spawned = std::thread::Builder::new().name("silt-watchdog".into()).spawn(move || watch(&watching));
        if let Err(error) = spawned {
            warn!(%error, "no watchdog: a side stuck in a turn is told of only once it ends");
        }
        Self(watched)
    }

    pub(crate) fn watch(&self, pulse: &Pulse) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&pulse.0));
    }
}

/// Each side's state as of its last weighing.
struct Weighed {
    side: Weak<Inner>,
    at: Instant,
    told: Instant,
    loads: LoadCount,
}

fn watch(watched: &Mutex<Vec<Weak<Inner>>>) {
    let started = Instant::now();
    let mut weighed: Vec<Weighed> = Vec::new();
    let mut usage = Usage::now();
    loop {
        std::thread::sleep(LOOK_EVERY);
        let pulses: Vec<Pulse> = {
            let mut watched = watched.lock().unwrap_or_else(PoisonError::into_inner);
            watched.retain(|side| side.strong_count() > 0);
            watched.iter().filter_map(Weak::upgrade).map(Pulse).collect()
        };
        if pulses.is_empty() && started.elapsed() > LOOK_EVERY * 10 {
            return;
        }
        let mut told = false;
        for pulse in &pulses {
            pulse.look();
            let now = Instant::now();
            let index = match weighed.iter().position(|seen| seen.side.ptr_eq(&Arc::downgrade(&pulse.0))) {
                Some(index) => index,
                None => {
                    weighed.push(Weighed { side: Arc::downgrade(&pulse.0), at: now, told: now, loads: pulse.0.loads.count() });
                    continue;
                }
            };
            let seen = &mut weighed[index];
            if now - seen.at < HEALTH_EVERY {
                continue;
            }
            let health = pulse.weigh(now - seen.at, seen.loads);
            (seen.at, seen.loads) = (now, pulse.0.loads.count());
            if health.worth_telling(now - seen.told) {
                seen.told = now;
                health.tell(pulse.side());
                told = true;
            }
        }
        weighed.retain(|seen| seen.side.strong_count() > 0);
        if told {
            usage = usage.tell(started);
        }
    }
}

/// What the process used, as last told.
struct Usage {
    at: Instant,
    cpu_ms: Option<u64>,
}

impl Usage {
    fn now() -> Self {
        Self { at: Instant::now(), cpu_ms: silt_os::own_usage().ok().map(|usage| usage.cpu_ms) }
    }

    /// Tells what the process uses now, and its share of a CPU since.
    fn tell(self, started: Instant) -> Self {
        let Ok(usage) = silt_os::own_usage() else {
            return self;
        };
        let wall = self.at.elapsed().as_millis();
        let cpu_pct = self.cpu_ms.filter(|_| wall > 0).map(|then| u128::from(usage.cpu_ms.saturating_sub(then)) * 100 / wall);
        info!(
            target: "silt_daemon::health",
            resident_mb = usage.resident_bytes / MB,
            cpu_pct,
            up_s = started.elapsed().as_secs(),
            "process"
        );
        Self { at: Instant::now(), cpu_ms: Some(usage.cpu_ms) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_side_in_one_turn_is_told_of_less_and_less_often() {
        let told: Vec<u64> = (0..8).map(|told| stuck_told_after(told).as_secs()).collect();
        assert_eq!(told, [10, 30, 60, 120, 300, 600, 900, 1200]);
    }

    #[test]
    fn steps_time_each_part_and_the_whole() {
        let pulse = Pulse::new(Some(Side::Agent));
        let mut steps = pulse.begin("Tick", "lock");
        assert_eq!(pulse.0.doing.lock().expect("lock").as_ref().map(|doing| doing.step), Some("lock"));
        steps.then("event");
        assert_eq!(pulse.0.doing.lock().expect("lock").as_ref().map(|doing| doing.step), Some("event"));
        pulse.0.loads.waited(Duration::from_millis(40));
        let timed = steps.end();
        assert!(pulse.0.doing.lock().expect("lock").is_none(), "the side is in no turn once it ended");
        let names: Vec<&str> = timed.parts.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["lock", "event"]);
        assert_eq!(timed.loads.waited, 1, "the family waited for meanwhile is the turn's");
        assert_eq!(timed.loads.waited_for, Duration::from_millis(40));
        assert!(timed.parts().starts_with("lock=") && timed.parts().contains(" event="), "{}", timed.parts());
    }

    #[test]
    fn a_quiet_side_is_told_of_only_now_and_then() {
        let minute = Duration::from_secs(60);
        let quiet = Health { over: minute, busy: Duration::from_secs(1), ..Health::default() };
        assert!(!quiet.worth_telling(minute));
        assert!(quiet.worth_telling(QUIET_HEALTH_EVERY));
        let busy = Health { over: minute, busy: Duration::from_secs(6), ..Health::default() };
        assert!(busy.worth_telling(minute));
        let waited = Health { over: minute, loads: LoadCount { waited: 1, ..LoadCount::default() }, ..Health::default() };
        assert!(waited.worth_telling(minute), "a family waited for is worth a line");
    }

    #[test]
    fn loading_families_only_to_let_go_of_them_is_churn() {
        let loads =
            |loaded, let_go| Health { loads: LoadCount { waited: loaded, let_go, ..LoadCount::default() }, ..Health::default() };
        assert!(loads(CHURN, CHURN).churns());
        assert!(!loads(CHURN, 0).churns(), "loading alone, as at start, isn't");
        assert!(!loads(0, CHURN).churns(), "letting go alone isn't");
    }

    #[test]
    fn a_turns_health_counts_its_slowest() {
        let pulse = Pulse::new(None);
        let timed = |ms| Timed { total: Duration::from_millis(ms), parts: Vec::new(), loads: LoadCount::default() };
        pulse.turned("Tick", &timed(10), 0);
        pulse.turned("Search", &timed(400), 3);
        let health = pulse.weigh(Duration::from_secs(60), LoadCount::default());
        assert_eq!((health.turns, health.slow, health.queued), (2, 1, 3));
        assert_eq!(health.slowest.map(|(what, _)| what), Some("Search".to_owned()));
        assert_eq!(pulse.weigh(Duration::from_secs(60), LoadCount::default()).turns, 0, "weighing starts over");
    }
}
