//! The families the daemon knows, each held only while in use (ADR 0116):
//! loaded when something reads it, and let go of once unused.
//!
//! What names a family loads it ahead, on the loader's thread, while the
//! core goes on. Anything else that reads one that isn't held loads it
//! there and waits, so no reader ever finds a family missing that is only
//! let go of.

use std::collections::HashMap;
use std::ops::Index;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use silt_git::Repo;
use silt_log::{Delta, Family};
use silt_store::Store;
use silt_types::{FamilyId, ThreadId};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use crate::core::CoreError;
use crate::history::{WholeRead, read_whole, read_whole_in};
use crate::load::{self, Loaded};
use crate::pulse::Loads;

/// A family as held: projected, or, without a clone to read git's texts
/// from, its deltas.
pub(crate) enum Held {
    /// With how much of its log its stored snapshot covers, and whether
    /// that snapshot is in an older format, to take again.
    Projected {
        family: Box<Family>,
        covered: usize,
        outdated: bool,
    },
    Raw(Vec<Delta>),
}

impl From<Loaded> for Held {
    fn from(loaded: Loaded) -> Self {
        match loaded {
            Loaded::Projected { family, covered, outdated } => Self::Projected { family, covered, outdated },
            Loaded::Raw(deltas) => Self::Raw(deltas),
        }
    }
}

struct Slot {
    held: OnceLock<Held>,
    /// Whether it was projected when last held, or is to be once loaded.
    projected: bool,
    /// Where its clone is, to load it from; none for a family without one.
    root: Option<PathBuf>,
    /// When something last used it, in milliseconds since `started`.
    used: AtomicU64,
}

pub(crate) struct Families {
    slots: HashMap<FamilyId, Slot>,
    loader: Option<Loader>,
    started: Instant,
}

impl Families {
    /// With no loader, a family let go of can't be loaded again: a hook's
    /// core holds what it loaded until it ends.
    pub(crate) fn new(loader: Option<Loader>) -> Self {
        Self { slots: HashMap::new(), loader, started: Instant::now() }
    }

    /// Notes a family not held yet, to load from `root` when used.
    pub(crate) fn know(&mut self, family: FamilyId, root: Option<PathBuf>) {
        let slot = self.slot(family);
        slot.projected = root.is_some();
        slot.root = root;
    }

    /// Holds what was loaded of `family` from the clone at `root`.
    pub(crate) fn hold(&mut self, family: FamilyId, loaded: Loaded, root: Option<PathBuf>) {
        let held = Held::from(loaded);
        let used = self.now();
        let slot = self.slot(family);
        slot.projected = matches!(held, Held::Projected { .. });
        if root.is_some() {
            slot.root = root;
        }
        slot.held = OnceLock::from(held);
        *slot.used.get_mut() = used;
    }

    /// Holds a family projected here, its snapshot covering none of it.
    pub(crate) fn insert(&mut self, family: FamilyId, projected: Family) {
        let loaded = Loaded::Projected { family: Box::new(projected), covered: 0, outdated: false };
        self.hold(family, loaded, None);
    }

    /// Forgets the family, as erased or replaced, held or not.
    pub(crate) fn remove(&mut self, family: &FamilyId) -> Option<Held> {
        self.slots.remove(family).and_then(|slot| slot.held.into_inner())
    }

    /// Lets go of the family, to load again when used.
    pub(crate) fn unload(&mut self, family: FamilyId) -> Option<Held> {
        let held = self.slots.get_mut(&family).and_then(|slot| slot.held.take());
        if let (Some(_), Some(loader)) = (&held, &self.loader) {
            loader.loads.let_go();
        }
        held
    }

    /// The projected family, loaded if it isn't held.
    pub(crate) fn get(&self, family: &FamilyId) -> Option<&Family> {
        match self.held(family)? {
            Held::Projected { family, .. } => Some(family),
            Held::Raw(_) => None,
        }
    }

    pub(crate) fn get_mut(&mut self, family: &FamilyId) -> Option<&mut Family> {
        match self.held_mut(family)? {
            Held::Projected { family, .. } => Some(family),
            Held::Raw(_) => None,
        }
    }

    /// The projected family if it is held, without loading it or counting
    /// as a use: for what reads every family.
    pub(crate) fn loaded(&self, family: &FamilyId) -> Option<&Family> {
        match self.slots.get(family)?.held.get()? {
            Held::Projected { family, .. } => Some(family),
            Held::Raw(_) => None,
        }
    }

    pub(crate) fn loaded_mut(&mut self, family: &FamilyId) -> Option<&mut Family> {
        match self.slots.get_mut(family)?.held.get_mut()? {
            Held::Projected { family, .. } => Some(family),
            Held::Raw(_) => None,
        }
    }

    /// The deltas of a family without a clone here if they are held,
    /// without loading them or counting as a use.
    pub(crate) fn loaded_raw(&self, family: &FamilyId) -> Option<&Vec<Delta>> {
        match self.slots.get(family)?.held.get()? {
            Held::Raw(deltas) => Some(deltas),
            Held::Projected { .. } => None,
        }
    }

    /// The deltas of a family without a clone here, loaded if not held.
    pub(crate) fn raw(&self, family: &FamilyId) -> Option<&Vec<Delta>> {
        match self.held(family)? {
            Held::Raw(deltas) => Some(deltas),
            Held::Projected { .. } => None,
        }
    }

    pub(crate) fn raw_mut(&mut self, family: &FamilyId) -> Option<&mut Vec<Delta>> {
        match self.held_mut(family)? {
            Held::Raw(deltas) => Some(deltas),
            Held::Projected { .. } => None,
        }
    }

    /// The deltas of a family without a clone here, none yet if it is new.
    pub(crate) fn raw_entry(&mut self, family: FamilyId) -> &mut Vec<Delta> {
        if !self.knows(&family) {
            self.hold(family, Loaded::Raw(Vec::new()), None);
        }
        self.raw_mut(&family).expect("a family without a clone")
    }

    /// Whether the family is projected here, held or not.
    pub(crate) fn contains_key(&self, family: &FamilyId) -> bool {
        self.slots.get(family).is_some_and(|slot| slot.projected)
    }

    /// Whether the family is here at all, projected or not, held or not.
    pub(crate) fn knows(&self, family: &FamilyId) -> bool {
        self.slots.contains_key(family)
    }

    pub(crate) fn is_loaded(&self, family: &FamilyId) -> bool {
        self.slots.get(family).is_some_and(|slot| slot.held.get().is_some())
    }

    /// Every family here, projected or not.
    pub(crate) fn ids(&self) -> Vec<FamilyId> {
        let mut ids: Vec<FamilyId> = self.slots.keys().copied().collect();
        ids.sort();
        ids
    }

    /// The projected families, held or not.
    pub(crate) fn keys(&self) -> impl Iterator<Item = &FamilyId> {
        self.slots.iter().filter(|(_, slot)| slot.projected).map(|(id, _)| id)
    }

    /// The families held now.
    pub(crate) fn loaded_ids(&self) -> Vec<FamilyId> {
        let mut ids: Vec<FamilyId> = self.slots.iter().filter(|(_, slot)| slot.held.get().is_some()).map(|(id, _)| *id).collect();
        ids.sort();
        ids
    }

    /// The projected families held now.
    pub(crate) fn iter_loaded(&self) -> impl Iterator<Item = (&FamilyId, &Family)> {
        self.slots.iter().filter_map(|(id, slot)| match slot.held.get()? {
            Held::Projected { family, .. } => Some((id, family.as_ref())),
            Held::Raw(_) => None,
        })
    }

    pub(crate) fn loaded_values_mut(&mut self) -> impl Iterator<Item = &mut Family> {
        self.slots.values_mut().filter_map(|slot| match slot.held.get_mut()? {
            Held::Projected { family, .. } => Some(family.as_mut()),
            Held::Raw(_) => None,
        })
    }

    /// How much of the family's log its stored snapshot covers, and whether
    /// that snapshot is in an older format.
    pub(crate) fn snapshotted(&self, family: &FamilyId) -> Option<(usize, bool)> {
        match self.slots.get(family)?.held.get()? {
            Held::Projected { covered, outdated, .. } => Some((*covered, *outdated)),
            Held::Raw(_) => None,
        }
    }

    /// Notes a snapshot covering `covers` of the family's log was stored.
    pub(crate) fn set_snapshotted(&mut self, family: &FamilyId, covers: usize) {
        if let Some(Held::Projected { covered, outdated, .. }) = self.slots.get_mut(family).and_then(|slot| slot.held.get_mut()) {
            *covered = covers;
            *outdated = false;
        }
    }

    /// How long since something last used the family.
    pub(crate) fn unused_for(&self, family: &FamilyId) -> Duration {
        let used = self.slots.get(family).map_or(0, |slot| slot.used.load(Ordering::Relaxed));
        Duration::from_millis(self.now().saturating_sub(used))
    }

    /// About how many bytes the family takes held, as it estimates it; none
    /// when it isn't held.
    pub(crate) fn weight(&self, family: &FamilyId) -> u64 {
        match self.slots.get(family).and_then(|slot| slot.held.get()) {
            Some(Held::Projected { family, .. }) => family.held_bytes(),
            Some(Held::Raw(deltas)) => deltas.iter().map(Delta::held_bytes).sum(),
            None => 0,
        }
    }

    /// Where the family's clone is, as last known.
    pub(crate) fn root(&self, family: &FamilyId) -> Option<&Path> {
        self.slots.get(family)?.root.as_deref()
    }

    pub(crate) fn loader(&self) -> Option<&Loader> {
        self.loader.as_ref()
    }

    fn held(&self, family: &FamilyId) -> Option<&Held> {
        let slot = self.slots.get(family)?;
        slot.used.store(self.now(), Ordering::Relaxed);
        if let Some(held) = slot.held.get() {
            return Some(held);
        }
        let Fetched { result, .. } = self.load_now(*family, slot.root.clone())?;
        Some(slot.held.get_or_init(|| result.into()))
    }

    fn held_mut(&mut self, family: &FamilyId) -> Option<&mut Held> {
        self.held(family)?;
        self.slots.get_mut(family)?.held.get_mut()
    }

    fn load_now(&self, family: FamilyId, root: Option<PathBuf>) -> Option<Fetched<Loaded>> {
        let loader = self.loader.as_ref()?;
        match loader.load_blocking(family, root) {
            Ok(Fetched { result: Ok(loaded), histories }) => Some(Fetched { result: loaded, histories }),
            Ok(Fetched { result: Err(error), .. }) | Err(error) => {
                warn!(%error, %family, "could not load the family");
                None
            }
        }
    }

    fn slot(&mut self, family: FamilyId) -> &mut Slot {
        let used = self.now();
        self.slots.entry(family).or_insert_with(|| Slot {
            held: OnceLock::new(),
            projected: false,
            root: None,
            used: AtomicU64::new(used),
        })
    }

    fn now(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl Index<&FamilyId> for Families {
    type Output = Family;

    fn index(&self, family: &FamilyId) -> &Family {
        self.get(family).expect("the family is projected here")
    }
}

/// Loads families on a thread of its own, from a store connection of its
/// own, so a reader can wait for one without the core's runtime.
#[derive(Clone)]
pub(crate) struct Loader {
    /// What someone waits for: a side, or a request. These go first.
    urgent: mpsc::UnboundedSender<Job>,
    /// What's loaded ahead of work no one waits on, as a start's rescans.
    later: mpsc::UnboundedSender<Job>,
    /// Counts the jobs asked for, to tell which came before a load.
    asked: Arc<AtomicU64>,
    loads: Arc<Loads>,
}

/// Whether someone waits for a family being loaded, which decides which of
/// the loader's queues it goes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Waits {
    Someone,
    NoOne,
}

/// Whether a job no one waits for was answered by an urgent load of its
/// family done after it was asked for, `loaded_urgently` being when that
/// load was done, as the jobs asked for counted then.
fn answered_already(job: &Job, loaded_urgently: Option<u64>) -> bool {
    !job.urgent && loaded_urgently.is_some_and(|done| done >= job.asked)
}

/// A family that takes this long to load is logged: it holds up whoever
/// waits for it, and anything queued behind it.
const SLOW_LOAD: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct Job {
    family: FamilyId,
    root: Option<PathBuf>,
    /// Threads whose histories to read whole in the family loaded, so the
    /// core needn't (ADR 0127).
    threads: Vec<ThreadId>,
    reply: Reply,
    urgent: bool,
    /// When it was asked for, as [`Loader::asked`] counts.
    asked: u64,
}

#[derive(Debug)]
enum Reply {
    Waiting(std::sync::mpsc::SyncSender<Fetched>),
    Later(oneshot::Sender<Fetched>),
}

/// What the loader loaded of a family.
#[derive(Debug)]
pub(crate) struct Fetched<T = Result<Loaded, CoreError>> {
    pub(crate) result: T,
    /// The histories the job asked for, read in the family loaded.
    pub(crate) histories: Vec<WholeRead>,
}

/// The `threads`' histories in `family`, just loaded: as the store kept
/// them, if they were read at its log's length (#650); else from its log
/// read once through the store's pool for them all, which the family
/// doesn't keep. With the histories read whole that are to be kept.
async fn read_histories(
    store: &Store,
    id: FamilyId,
    family: &Family,
    threads: &[ThreadId],
) -> (Vec<WholeRead>, Vec<(ThreadId, silt_store::StoredHistory)>) {
    let version = family.log_len();
    let mut histories = Vec::new();
    let mut unread = Vec::new();
    let mut grown = Vec::new();
    for thread in threads {
        let kept = match store.history(*thread).await {
            Ok(kept) => kept.and_then(|stored| WholeRead::from_store(*thread, &stored)),
            Err(error) => {
                warn!(%error, %thread, "could not read the history kept of the thread; it's read whole");
                None
            }
        };
        match kept {
            Some(whole) if whole.version() == version => histories.push(whole),
            Some(mut whole) if whole.version() < version => {
                if read_on(store, id, family, &mut whole).await {
                    grown.push(whole);
                } else {
                    unread.push(*thread);
                }
            }
            _ => unread.push(*thread),
        }
    }
    // Kept again at the log's length now, so the next start reads on from here.
    let mut to_store: Vec<(ThreadId, silt_store::StoredHistory)> =
        grown.iter().filter_map(|whole| Some((whole.thread, whole.to_store()?))).collect();
    histories.extend(grown);
    if unread.is_empty() {
        return (histories, to_store);
    }
    // A stored delta that no longer applied when it was loaded leaves the
    // log shorter than the store's; it's read as it's held then.
    let read: Vec<WholeRead> = if !family.log_decoded()
        && let Ok(stored) = store.stored_deltas(id).await
        && stored.len() == family.log_len()
        && let Ok(log) = stored.decode(0..stored.len())
    {
        unread.iter().map(|thread| read_whole_in(family, &log, *thread)).collect()
    } else {
        unread.iter().map(|thread| read_whole(family, *thread)).collect()
    };
    to_store.extend(read.iter().filter_map(|whole| Some((whole.thread, whole.to_store()?))));
    histories.extend(read);
    (histories, to_store)
}

/// Reads `whole`, kept at an earlier length of the family's log, on over
/// what the log added since: from the family where it knows them without
/// reading its log whole, else from the store, decoding only those.
async fn read_on(store: &Store, id: FamilyId, family: &Family, whole: &mut WholeRead) -> bool {
    let from = whole.version();
    if let Some(added) = family.log_since(from) {
        return whole.read_on(added);
    }
    let Ok(start) = i64::try_from(from) else {
        return false;
    };
    let added = match store.stored_deltas_in(id, start..i64::MAX).await {
        // As many as the log holds after it, else a stored delta no longer
        // applied and positions don't match.
        Ok(stored) if stored.len() == family.log_len() - from => stored.decode(0..stored.len()),
        _ => return false,
    };
    added.is_ok_and(|added| whole.read_on(&added))
}

/// Keeps the histories read whole in the store.
async fn keep_histories(store: &Store, family: FamilyId, histories: Vec<(ThreadId, silt_store::StoredHistory)>) {
    for (thread, history) in histories {
        if let Err(error) = store.put_history(family, thread, &history).await {
            warn!(%error, %thread, "could not keep the thread's history");
        }
    }
}

impl Loader {
    pub(crate) fn start(data_dir: &Path, loads: Arc<Loads>) -> std::io::Result<Self> {
        let (urgent, mut urgent_queue) = mpsc::unbounded_channel::<Job>();
        let (later, mut later_queue) = mpsc::unbounded_channel::<Job>();
        let dir = data_dir.to_owned();
        let counted = Arc::clone(&loads);
        let asked = Arc::new(AtomicU64::new(0));
        let asked_so_far = Arc::clone(&asked);
        std::thread::Builder::new().name("silt-loader".into()).spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(error) => {
                    warn!(%error, "families can't be loaded on demand");
                    return;
                }
            };
            runtime.block_on(async move {
                let store = Store::open(&dir).await;
                // Each family's last urgent load, by the count of jobs asked
                // for when it was done.
                let mut loaded_urgently: HashMap<FamilyId, u64> = HashMap::new();
                loop {
                    let job = tokio::select! {
                        biased;
                        Some(job) = urgent_queue.recv() => job,
                        Some(job) = later_queue.recv() => job,
                        else => break,
                    };
                    // Someone asked for it meanwhile, and its urgent load
                    // already answered whoever waited for this one too.
                    if answered_already(&job, loaded_urgently.get(&job.family).copied()) {
                        if let Reply::Later(reply) = job.reply {
                            let _ = reply.send(Fetched { result: Err(CoreError::LoadedAlready), histories: Vec::new() });
                        }
                        continue;
                    }
                    counted.loading(job.family);
                    let began = Instant::now();
                    let loaded = match &store {
                        Ok(store) => {
                            let repo = job.root.as_deref().and_then(|root| Repo::discover(root).ok());
                            load::family_unread(store, job.family, repo.as_ref()).await
                        }
                        Err(error) => Err(CoreError::Invalid(format!("the loader's store didn't open: {error}"))),
                    };
                    let (histories, to_store) = match (&store, &loaded) {
                        (Ok(store), Ok(Loaded::Projected { family, .. })) if !job.threads.is_empty() => {
                            read_histories(store, job.family, family, &job.threads).await
                        }
                        _ => (Vec::new(), Vec::new()),
                    };
                    let took = began.elapsed();
                    if took >= SLOW_LOAD {
                        let size = match &store {
                            Ok(store) => store.family_size(job.family).await.ok(),
                            Err(_) => None,
                        };
                        info!(family = %job.family, ms = took.as_millis(), size, waited = job.urgent, "a family took a while to load");
                    }
                    if job.urgent {
                        loaded_urgently.insert(job.family, asked_so_far.load(Ordering::Relaxed));
                    }
                    let fetched = Fetched { result: loaded, histories };
                    counted.idle();
                    match job.reply {
                        Reply::Waiting(reply) => {
                            let _ = reply.send(fetched);
                        }
                        Reply::Later(reply) => {
                            counted.ahead();
                            let _ = reply.send(fetched);
                        }
                    }
                    // Once the page that read them is answered.
                    if let Ok(store) = &store {
                        keep_histories(store, job.family, to_store).await;
                    }
                }
            });
        })?;
        Ok(Self { urgent, later, asked, loads })
    }

    fn ask(&self) -> u64 {
        self.asked.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Loads the family, waiting for it.
    fn load_blocking(&self, family: FamilyId, root: Option<PathBuf>) -> Result<Fetched, CoreError> {
        let began = Instant::now();
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.urgent
            .send(Job { family, root, threads: Vec::new(), reply: Reply::Waiting(reply), urgent: true, asked: self.ask() })
            .map_err(|_| CoreError::Invalid("the loader stopped".into()))?;
        let fetched = answer.recv().map_err(|_| CoreError::Invalid("the loader stopped".into()));
        let waited = began.elapsed();
        self.loads.waited(waited);
        debug!(%family, ms = waited.as_millis(), "waited for a family to load");
        fetched
    }

    /// Loads the family and reads the `threads`' histories in it, answering
    /// when done; ahead of what no one waits for when `waits` says someone
    /// does.
    pub(crate) fn load_later(
        &self,
        family: FamilyId,
        root: Option<PathBuf>,
        threads: Vec<ThreadId>,
        waits: Waits,
    ) -> oneshot::Receiver<Fetched> {
        let (reply, answer) = oneshot::channel();
        let urgent = waits == Waits::Someone;
        let queue = if urgent { &self.urgent } else { &self.later };
        let _ = queue.send(Job { family, root, threads, reply: Reply::Later(reply), urgent, asked: self.ask() });
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(urgent: bool, asked: u64) -> Job {
        let (reply, _) = oneshot::channel();
        Job { family: FamilyId(1), root: None, threads: Vec::new(), reply: Reply::Later(reply), urgent, asked }
    }

    #[test]
    fn a_load_no_one_waits_for_is_skipped_once_an_urgent_one_answered_it() {
        assert!(answered_already(&job(false, 3), Some(5)), "asked before the urgent load was done");
        assert!(answered_already(&job(false, 5), Some(5)));
        assert!(!answered_already(&job(false, 6), Some(5)), "asked after it: the family may have changed since");
        assert!(!answered_already(&job(false, 3), None), "no urgent load of it yet");
        assert!(!answered_already(&job(true, 3), Some(5)), "someone waits on it: always loaded");
    }
}
