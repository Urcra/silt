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
    /// What the side last said of what it keeps track of, by name.
    gauges: Mutex<Said>,
    due: Mutex<std::collections::HashMap<&'static str, Instant>>,
}

/// Numbers by name, said as `files=1200 deltas=3`.
pub(crate) type Said = std::collections::BTreeMap<&'static str, u64>;

fn said(numbers: &Said) -> Option<String> {
    (!numbers.is_empty()).then(|| numbers.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join(" "))
}

/// The turn or the load a side is in.
struct Doing {
    what: String,
    step: &'static str,
    since: Instant,
    step_since: Instant,
    loads: LoadCount,
    /// What the turn worked on, as its handling noted.
    notes: Said,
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
    counts: Said,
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
    /// The families the loader's lanes are on, and since when.
    loading: Mutex<Vec<(FamilyId, Instant)>>,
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

    /// One of the loader's lanes starts on `family`.
    pub(crate) fn loading(&self, family: FamilyId) {
        self.loading.lock().unwrap_or_else(PoisonError::into_inner).push((family, Instant::now()));
    }

    /// The lane that was on `family` is done with it.
    pub(crate) fn idle(&self, family: FamilyId) {
        let mut loading = self.loading.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = loading.iter().position(|(on, _)| *on == family) {
            loading.remove(at);
        }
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
        let loading = self.loading.lock().unwrap_or_else(PoisonError::into_inner);
        loading.iter().min_by_key(|(_, since)| *since).map(|(family, since)| (*family, since.elapsed()))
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
            gauges: Mutex::default(),
            due: Mutex::default(),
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
            Some(Doing { what, step: first, since: now, step_since: now, loads, notes: Said::new(), told: 0 });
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
        let gauges = self.0.gauges.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Health {
            over,
            turns: window.turns,
            busy: window.busy,
            slow: window.slow,
            slowest: window.slowest,
            queued: window.queued,
            loads: self.0.loads.count() - loads_then,
            memory,
            counts: window.counts,
            gauges,
        }
    }

    /// Notes what the turn the side is in works on, for its line if it's
    /// slow: `files`, `deltas`, `entries`.
    pub(crate) fn note(&self, name: &'static str, value: u64) {
        if let Some(doing) = self.0.doing.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            *doing.notes.entry(name).or_default() += value;
        }
    }

    /// Notes the milliseconds since `since` as `name`, for a part of a turn
    /// that isn't a step of its own.
    pub(crate) fn note_since(&self, name: &'static str, since: Instant) {
        self.note(name, u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX));
    }

    /// Counts toward the side's minute, for its health line: `watch_events`,
    /// `rescans`.
    pub(crate) fn count(&self, name: &'static str, by: u64) {
        *self.0.window.lock().unwrap_or_else(PoisonError::into_inner).counts.entry(name).or_default() += by;
    }

    /// What the side keeps track of now, for its health line:
    /// `files_behind`, `unpushed_deltas`.
    pub(crate) fn gauge(&self, name: &'static str, value: u64) {
        self.0.gauges.lock().unwrap_or_else(PoisonError::into_inner).insert(name, value);
    }

    /// Whether `name`'s gauge is due to be worked out again, at most every
    /// `interval`: some are worth a look across every family, not each
    /// tick.
    pub(crate) fn due(&self, name: &'static str, interval: Duration) -> bool {
        let mut due = self.0.due.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if due.get(name).is_some_and(|last: &Instant| now - *last < interval) {
            return false;
        }
        due.insert(name, now);
        true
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
        let notes =
            self.pulse.0.doing.lock().unwrap_or_else(PoisonError::into_inner).take().map(|doing| doing.notes).unwrap_or_default();
        Timed { total: now - self.began, parts: self.parts, loads: self.pulse.0.loads.count() - self.loads, notes }
    }
}

/// A turn or a load as timed.
#[derive(Debug)]
pub(crate) struct Timed {
    pub(crate) total: Duration,
    pub(crate) parts: Vec<(&'static str, Duration)>,
    /// The families loaded meanwhile.
    pub(crate) loads: LoadCount,
    /// What it worked on, as its handling noted.
    pub(crate) notes: Said,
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

    /// What the turn worked on, as `files=1200`, if its handling noted it.
    pub(crate) fn notes(&self) -> Option<String> {
        said(&self.notes)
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
    counts: Said,
    gauges: Said,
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
            counts = said(&self.counts),
            gauges = said(&self.gauges),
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

/// The requests this process is answering, pages' and commands', and how
/// long those answered took, by route.
#[derive(Default)]
pub(crate) struct Requests {
    next: AtomicU64,
    open: Mutex<std::collections::HashMap<u64, Open>>,
    took: Mutex<std::collections::HashMap<String, Vec<u32>>>,
}

struct Open {
    what: String,
    since: Instant,
    told: u32,
}

/// How many answers a route keeps for the minute: enough for its p95.
const SAMPLES_KEPT: usize = 2000;

/// Below this p95, with nothing slower than [`SLOW_ANSWER`], a minute of
/// answers is quiet.
const QUIET_P95: Duration = Duration::from_millis(300);
const SLOW_ANSWER: Duration = Duration::from_secs(1);

/// The process's requests, which every way in counts into.
pub(crate) fn requests() -> &'static Requests {
    static REQUESTS: std::sync::OnceLock<Requests> = std::sync::OnceLock::new();
    REQUESTS.get_or_init(Requests::default)
}

impl Requests {
    /// A request starts being answered; the guard counts it answered when
    /// dropped.
    pub(crate) fn open(&'static self, what: impl Into<String>) -> Answering {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let open = Open { what: what.into(), since: Instant::now(), told: 0 };
        self.open.lock().unwrap_or_else(PoisonError::into_inner).insert(id, open);
        Answering { requests: self, id }
    }

    /// `what` was answered in `took`.
    pub(crate) fn took(&self, what: &str, took: Duration) {
        let ms = u32::try_from(took.as_millis()).unwrap_or(u32::MAX);
        let mut all = self.took.lock().unwrap_or_else(PoisonError::into_inner);
        let samples = all.entry(what.to_owned()).or_default();
        if samples.len() < SAMPLES_KEPT {
            samples.push(ms);
        }
    }

    /// Tells of each request unanswered for long enough to tell of again.
    fn look(&self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        for request in open.values_mut() {
            let waited = request.since.elapsed();
            if waited < stuck_told_after(request.told) {
                continue;
            }
            request.told += 1;
            warn!(request = %request.what, for_s = waited.as_secs(), "a request is still unanswered");
        }
    }

    /// The answers since last weighed, by route, starting over.
    fn weigh(&self) -> Vec<Latency> {
        let taken = std::mem::take(&mut *self.took.lock().unwrap_or_else(PoisonError::into_inner));
        let mut routes: Vec<Latency> = taken.into_iter().filter_map(|(what, samples)| Latency::of(what, samples)).collect();
        routes.sort_by(|one, other| other.p95.cmp(&one.p95).then_with(|| one.what.cmp(&other.what)));
        routes
    }
}

/// A request being answered, counted with how long it took once dropped.
pub(crate) struct Answering {
    requests: &'static Requests,
    id: u64,
}

impl Drop for Answering {
    fn drop(&mut self) {
        let open = self.requests.open.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
        if let Some(open) = open {
            self.requests.took(&open.what, open.since.elapsed());
        }
    }
}

/// A route's answers over a while.
#[derive(Debug, PartialEq, Eq)]
struct Latency {
    what: String,
    count: usize,
    p50: u32,
    p95: u32,
    max: u32,
}

impl Latency {
    fn of(what: String, mut samples: Vec<u32>) -> Option<Self> {
        samples.sort_unstable();
        let max = *samples.last()?;
        let at = |share: usize| samples[(samples.len() * share / 100).min(samples.len() - 1)];
        let (p50, p95) = (at(50), at(95));
        Some(Self { what, count: samples.len(), p50, p95, max })
    }
}

/// Whether a minute's answers are worth a line, `quiet_for` since the last.
fn answers_worth_telling(routes: &[Latency], quiet_for: Duration) -> bool {
    let ms = |limit: Duration| u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
    !routes.is_empty()
        && (routes.iter().any(|route| route.p95 >= ms(QUIET_P95) || route.max >= ms(SLOW_ANSWER))
            || quiet_for >= QUIET_HEALTH_EVERY)
}

/// The slowest routes, as `GET /api/threads n=12 p50=8 p95=40 max=120`.
fn routes_said(routes: &[Latency]) -> String {
    const SAID: usize = 6;
    routes
        .iter()
        .take(SAID)
        .map(|route| format!("{} n={} p50={} p95={} max={}", route.what, route.count, route.p50, route.p95, route.max))
        .collect::<Vec<_>>()
        .join("; ")
}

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
    let (mut answers_weighed, mut answers_told) = (started, started);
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
        requests().look();
        let mut told = false;
        if answers_weighed.elapsed() >= HEALTH_EVERY {
            answers_weighed = Instant::now();
            let routes = requests().weigh();
            if answers_worth_telling(&routes, answers_told.elapsed()) {
                answers_told = Instant::now();
                let (slowest, slowest_p95_ms) = match routes.first() {
                    Some(route) => (Some(route.what.as_str()), Some(route.p95)),
                    None => (None, None),
                };
                info!(
                    target: "silt_daemon::health",
                    answered = routes.iter().map(|route| route.count).sum::<usize>(),
                    slowest,
                    slowest_p95_ms,
                    routes = %routes_said(&routes),
                    "answers"
                );
                told = true;
            }
        }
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
        pulse.note("files", 1000);
        pulse.note("files", 200);
        let timed = steps.end();
        assert_eq!(timed.notes().as_deref(), Some("files=1200"), "what the turn worked on");
        pulse.note("files", 1);
        assert!(pulse.begin("Tick", "lock").end().notes().is_none(), "a note outside a turn is no one's");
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
    fn the_load_on_longest_is_told_while_both_lanes_load() {
        let loads = Loads::default();
        assert_eq!(loads.on(), None);
        loads.loading(FamilyId(1));
        loads.loading(FamilyId(2));
        assert_eq!(loads.on().map(|(family, _)| family), Some(FamilyId(1)), "the one on longest");
        loads.idle(FamilyId(2));
        assert_eq!(loads.on().map(|(family, _)| family), Some(FamilyId(1)), "a lane done leaves the other's");
        loads.idle(FamilyId(1));
        assert_eq!(loads.on(), None);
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
    fn a_request_answered_counts_toward_its_routes_latency() {
        let requests: &'static Requests = Box::leak(Box::default());
        let answering = requests.open("GET /api/threads");
        assert_eq!(requests.open.lock().expect("lock").len(), 1, "open while it's answered");
        drop(answering);
        assert!(requests.open.lock().expect("lock").is_empty());
        requests.took("GET /api/threads", Duration::from_millis(900));
        let routes = requests.weigh();
        assert_eq!(routes.len(), 1);
        assert_eq!((routes[0].what.as_str(), routes[0].count, routes[0].max), ("GET /api/threads", 2, 900));
        assert!(requests.weigh().is_empty(), "weighing starts over");
    }

    #[test]
    fn a_routes_latency_is_its_percentiles() {
        let latency = Latency::of("GET /api/mrs".into(), (1..=100).collect()).expect("answers");
        assert_eq!((latency.count, latency.p50, latency.p95, latency.max), (100, 51, 96, 100));
        assert!(Latency::of("GET /api/mrs".into(), Vec::new()).is_none());
    }

    #[test]
    fn quick_answers_are_told_only_now_and_then() {
        let route = |p95, max| Latency { what: "GET /api/threads".into(), count: 10, p50: 5, p95, max };
        let minute = Duration::from_secs(60);
        assert!(!answers_worth_telling(&[route(20, 80)], minute));
        assert!(answers_worth_telling(&[route(20, 80)], QUIET_HEALTH_EVERY));
        assert!(answers_worth_telling(&[route(400, 500)], minute), "a slow p95");
        assert!(answers_worth_telling(&[route(20, 1500)], minute), "one slow answer");
        assert!(!answers_worth_telling(&[], QUIET_HEALTH_EVERY), "nothing answered, nothing to say");
        assert_eq!(routes_said(&[route(20, 80)]), "GET /api/threads n=10 p50=5 p95=20 max=80");
    }

    #[test]
    fn a_turns_health_counts_its_slowest() {
        let pulse = Pulse::new(None);
        let timed =
            |ms| Timed { total: Duration::from_millis(ms), parts: Vec::new(), loads: LoadCount::default(), notes: Said::new() };
        pulse.turned("Tick", &timed(10), 0);
        pulse.turned("Search", &timed(400), 3);
        let health = pulse.weigh(Duration::from_secs(60), LoadCount::default());
        assert_eq!((health.turns, health.slow, health.queued), (2, 1, 3));
        assert_eq!(health.slowest.map(|(what, _)| what), Some("Search".to_owned()));
        assert_eq!(pulse.weigh(Duration::from_secs(60), LoadCount::default()).turns, 0, "weighing starts over");
        pulse.count("watch_events", 3);
        pulse.count("watch_events", 2);
        pulse.gauge("files_behind", 40);
        let health = pulse.weigh(Duration::from_secs(60), LoadCount::default());
        assert_eq!(said(&health.counts).as_deref(), Some("watch_events=5"));
        assert_eq!(said(&health.gauges).as_deref(), Some("files_behind=40"));
        let again = pulse.weigh(Duration::from_secs(60), LoadCount::default());
        assert!(again.counts.is_empty(), "counts start over");
        assert_eq!(said(&again.gauges).as_deref(), Some("files_behind=40"), "a gauge holds until said again");
    }
}
