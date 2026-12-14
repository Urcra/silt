//! A thread's `DiffStats` kept while its files stay as they are
//! (ADR 0169). A page asks for them again after every delta, and most
//! deltas are an agent's lines, which change no file: counting a large
//! thread's files again for each would hold up whoever answers.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use silt_crdt::{InodeId, InodeKind, VersionVector};
use silt_log::{ConvOp, Delta, Hide, Op};
use silt_proto::view::{DiffStat, DiffTotals, StatsPage};
use silt_types::{DeltaSpan, FamilyId, ThreadId};
use tokio::sync::oneshot;

use crate::core::{Core, CoreError, RepoBases, to_response};
use crate::off_core::Done;
use crate::protocol::Response;
use crate::views::{
    ChangeToRead, Compared, DiffRange, LaterChanges, Listed, ToCount, TurnRange, counted_stats, diff_range, git_base,
};
use silt_store::{BlobStore, DiffCounts};

/// How many diffs' stats are kept: the few a page shows at once.
const KEPT: usize = 16;

/// How long one answers a diff's first page at most. What a diff reads
/// outside the log, such as whether a blob was kept, clears them when it
/// changes; this bounds what that misses.
const KEPT_FOR: Duration = Duration::from_secs(30);

/// Whether stats kept this long may answer `page`. Only the first page,
/// which a page asks for again after each delta, counts them again once
/// they're old: a later page or a filter is of the files that first page
/// listed, and counting 200,000 again for each page scrolled to took as
/// long as the first count (ADR 0193).
fn fresh_for(age: Duration, page: &StatsPage) -> bool {
    !page.is_first() || age < KEPT_FOR
}

/// A diff of more files than this is counted off the side's turn: each
/// file's texts are read from git or the blobs, and 190,000 of them took
/// 25 s, while the side answered nothing else.
pub(crate) const COUNTED_IN_TURN: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Asked {
    thread: ThreadId,
    turn: Option<usize>,
    to_turn: Option<usize>,
    base: Option<String>,
    hide: (bool, bool),
}

struct Kept {
    family: FamilyId,
    /// How long the log was when these were counted, and its last delta
    /// then: the log has only grown since if that delta is still there.
    len: usize,
    last: Option<DeltaSpan>,
    at: Instant,
    answer: Counted,
    /// Where a whole thread's diff started when counted: patched by what a
    /// turn touched only while it starts there still (ADR 0211).
    from: Option<VersionVector>,
    /// The versions a turn's diff runs between: its stats are the same
    /// while they are, whatever else the log gained.
    range: Option<TurnVersions>,
}

/// Where a turn's diff starts and ends.
pub(crate) type TurnVersions = (VersionVector, VersionVector);

/// The versions `asked` runs between, for a diff of turns with nothing
/// hidden and no base: an ended turn's never change, so its stats are kept
/// for good, while its family records a large change too.
fn turn_versions(family: &silt_log::Family, thread: ThreadId, asked: &Asked) -> Option<TurnVersions> {
    if asked.turn.is_none() || asked.base.is_some() || asked.hide != (false, false) {
        return None;
    }
    let turns = TurnRange { turn: asked.turn, to_turn: asked.to_turn };
    match diff_range(family, thread, turns, None) {
        Ok(DiffRange::Versions { from, to }) => Some((from, to)),
        _ => None,
    }
}

/// Every file's stats, and their totals, counted once: each ask is
/// answered with the page of them it names (ADR 0193).
#[derive(Clone)]
pub(crate) struct Counted(Arc<(Vec<DiffStat>, DiffTotals)>, Option<Arc<Vec<Listed>>>);

impl Counted {
    fn new(stats: Vec<DiffStat>) -> Self {
        Self::with(stats, None)
    }

    /// With which file each of `stats` is, in their order, when known.
    fn with(stats: Vec<DiffStat>, listed: Option<Vec<Listed>>) -> Self {
        let totals = DiffTotals::of(&stats);
        Self(Arc::new((stats, totals)), listed.map(Arc::new))
    }

    fn page(&self, page: &StatsPage) -> Response {
        let (stats, totals) = &*self.0;
        to_response(Ok(page.of(stats, *totals)))
    }
}

/// Stats being counted off the turn, and who waits for them.
pub(crate) struct Counting {
    asked: Asked,
    family: FamilyId,
    len: usize,
    last: Option<DeltaSpan>,
    /// What was kept was forgotten this many times when counting started:
    /// if it was again since, what's counted may be stale, and isn't kept.
    forgotten: u64,
    from: Option<VersionVector>,
    range: Option<TurnVersions>,
}

#[derive(Default)]
pub(crate) struct KeptStats {
    kept: HashMap<Asked, Kept>,
    /// How many times stats were counted rather than found kept.
    counted: u64,
    /// How many times kept stats were patched by what a turn touched.
    patched: u64,
    forgotten: u64,
    waiting: HashMap<Asked, Vec<(StatsPage, oneshot::Sender<Response>)>>,
    /// The first page of each diff counted ahead, counted first, and how
    /// many files the diff has: the first page asking while the rest are
    /// counted is answered with it, as one starting the count would be,
    /// and asks again to wait for the rest (ADR 0193).
    listed: HashMap<Asked, (Counted, usize)>,
    /// Stats being read from disk off the turn, and who waits for them:
    /// decoding the heaviest thread's 191,000 took a second of the side
    /// (#766).
    reading: HashMap<Asked, Vec<AskedAgain>>,
    /// The log, by its length and last delta, each diff's kept stats were
    /// last read from disk for: not read again until it changes.
    read_for: HashMap<Asked, (usize, Option<DeltaSpan>)>,
}

/// A request for stats, asked again once they're read from disk.
pub(crate) struct AskedAgain {
    thread: String,
    turns: TurnRange,
    base: Option<String>,
    hide: Hide,
    page: StatsPage,
    reply: Option<oneshot::Sender<Response>>,
}

/// What stats read from disk off the turn are for: `asked`, as its family's
/// log was.
pub(crate) struct ReadKept {
    asked: Asked,
    len: usize,
    last: Option<DeltaSpan>,
    range: Option<TurnVersions>,
}

/// How many diffs' reads from disk are remembered, so as not to read again
/// while their log is the same.
const READ_FOR_AT_MOST: usize = 256;

impl KeptStats {
    /// Forgets what's kept of `family`, whose copy here was replaced or
    /// let go of.
    pub(crate) fn forget(&mut self, family: FamilyId) {
        self.kept.retain(|_, kept| kept.family != family);
        self.forgotten += 1;
    }

    /// Forgets what's kept of `threads`, moved to another family or gone.
    pub(crate) fn forget_threads(&mut self, threads: &std::collections::HashSet<ThreadId>) {
        if threads.is_empty() {
            return;
        }
        self.kept.retain(|asked, _| !threads.contains(&asked.thread));
        self.forgotten += 1;
    }

    /// Forgets everything: something a diff reads outside the log changed.
    pub(crate) fn clear(&mut self) {
        self.kept.clear();
        self.forgotten += 1;
    }

    fn keep(&mut self, asked: Asked, kept: Kept) {
        if self.kept.len() >= KEPT {
            self.kept.clear();
        }
        self.kept.insert(asked, kept);
    }

    #[cfg(test)]
    pub(crate) fn patched(&self) -> u64 {
        self.patched
    }

    #[cfg(test)]
    pub(crate) fn counted(&self) -> u64 {
        self.counted
    }
}

/// Whether a delta leaves every diff of its family as it was: an agent's
/// own lines, which are most of what a turn appends.
fn changes_no_diff(delta: &Delta) -> bool {
    matches!(delta.op, Op::Conv(ConvOp::Native { .. }))
}

/// Each file's texts read and counted.
fn count(changes: Vec<ChangeToRead>, bases: &mut RepoBases<'_>, kept: &DiffCounts) -> Counted {
    let listed = listed_of(&changes);
    Counted::with(counted_stats(changes, bases, Some(kept)), listed)
}

/// Which file each change is, if Silt holds every one.
fn listed_of(changes: &[ChangeToRead]) -> Option<Vec<Listed>> {
    changes.iter().map(ChangeToRead::listed).collect()
}

/// [`count`] on as many threads as the machine has cores but one, each
/// reading its share of the files with a repository of its own: reading
/// 200,000 files' texts on one thread took 40 s. A thread that panics
/// panics the count.
fn count_apart(changes: Vec<ChangeToRead>, root: Option<&Path>, blobs: &BlobStore, kept: &DiffCounts) -> Counted {
    let listed = listed_of(&changes);
    let threads = std::thread::available_parallelism().map_or(1, |cores| cores.get().saturating_sub(1)).clamp(1, 8);
    let share = changes.len().div_ceil(threads).max(1);
    let mut shares = Vec::new();
    let mut changes = changes.into_iter();
    loop {
        let some: Vec<ChangeToRead> = changes.by_ref().take(share).collect();
        if some.is_empty() {
            break;
        }
        shares.push(some);
    }
    let counted: Vec<Vec<DiffStat>> = std::thread::scope(|scope| {
        let counting: Vec<_> = shares
            .into_iter()
            .map(|some| {
                scope.spawn(move || {
                    let repo = root.and_then(|root| silt_git::Repo::discover(root).ok());
                    let (blobs, kept) = (blobs.reading_apart(), kept.reading_apart());
                    let mut bases = RepoBases::maybe(repo.as_ref(), &blobs);
                    counted_stats(some, &mut bases, Some(&kept))
                })
            })
            .collect();
        counting.into_iter().map(|share| share.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    });
    Counted::with(counted.concat(), listed)
}

/// How many files a turn may touch for a diff to be patched by them rather
/// than counted whole.
const PATCHED_AT_MOST: usize = 5000;

/// How a file was touched since its diff was counted.
#[derive(Default)]
struct Touch {
    created: bool,
    /// Moved or deleted.
    moved: bool,
}

/// Where a whole thread's diff starts, for one that can be patched by what
/// a turn touched: shown whole from where the thread started, nothing
/// hidden.
fn whole_from(family: &silt_log::Family, thread: ThreadId, asked: &Asked) -> Option<VersionVector> {
    if asked.turn.is_some() || asked.to_turn.is_some() || asked.base.is_some() || asked.hide != (false, false) {
        return None;
    }
    match diff_range(family, thread, TurnRange::default(), None) {
        Ok(DiffRange::Versions { from, .. }) => Some(from),
        _ => None,
    }
}

/// How long an agent stays quiet after its turn ends before its thread's
/// Changes are counted ahead.
pub(crate) const COUNT_AHEAD_AFTER: Duration = Duration::from_secs(1);

/// A diff's first page, counted, while the rest of its files are.
fn first_page(page: &StatsPage, first: &Counted, files: usize) -> Response {
    let mut answer = page.of(&first.0.0, DiffTotals { files: files as u64, ..DiffTotals::default() });
    (answer.matched, answer.counting) = (files as u64, true);
    to_response(Ok(answer))
}

/// A diff's changes counted off the turn: read already, or to read there.
enum Changes {
    Read(Vec<ChangeToRead>),
    Later(Box<LaterChanges>),
}

/// Where counted stats are kept across restarts: a diff's counts are the
/// same while its family's log is, and a start counting the heaviest
/// thread's again kept its Changes counting for seconds after it opened.
const KEPT_ON_DISK: &str = "kept-stats";

/// How many diffs' stats are kept on disk at most, the oldest let go of.
const ON_DISK_AT_MOST: usize = 256;

/// A diff's counted stats as kept on disk, with the log they're of.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct OnDisk {
    family: String,
    len: usize,
    last: Option<DeltaSpan>,
    /// When they were counted, in milliseconds since the epoch.
    counted_ms: i64,
    stats: Vec<DiffStat>,
    /// Which file each is, and where the diff started, so the first turn
    /// after a start patches them too (ADR 0211).
    #[serde(default)]
    listed: Option<Vec<Listed>>,
    #[serde(default)]
    from: Option<VersionVector>,
    #[serde(default)]
    range: Option<TurnVersions>,
}

fn on_disk_path(data_dir: &Path, asked: &Asked) -> std::path::PathBuf {
    let key = blake3::hash(format!("{asked:?}").as_bytes()).to_hex();
    data_dir.join(KEPT_ON_DISK).join(format!("{}.json.zst", &key[..32]))
}

/// The stats kept on disk for `asked`, if they're of the log as it is or
/// of the same turn's versions, and how long ago they were counted: a
/// turn's are as new as when counted, unless counted as of long ago.
fn read_on_disk(
    path: &Path,
    family: FamilyId,
    len: usize,
    last: Option<DeltaSpan>,
    range: Option<&TurnVersions>,
) -> Option<(OnDisk, Duration)> {
    let file = std::fs::File::open(path).ok()?;
    let kept: OnDisk = serde_json::from_reader(zstd::Decoder::new(file).ok()?).ok()?;
    let same_turn = range.is_some() && kept.range.as_ref() == range;
    if kept.family != family.to_string() || !(same_turn || (kept.len == len && kept.last == last)) {
        return None;
    }
    let age = match kept.counted_ms {
        counted_ms if counted_ms > 0 && same_turn => Duration::ZERO,
        counted_ms => Duration::from_millis(u64::try_from(crate::core::now_ms().saturating_sub(counted_ms)).unwrap_or(0)),
    };
    Some((kept, age))
}

/// Keeps counted stats on disk, written aside and moved into place, and
/// lets go of the oldest past [`ON_DISK_AT_MOST`].
fn write_on_disk(path: &Path, kept: &OnDisk) -> std::io::Result<()> {
    let dir = path.parent().expect("in the kept stats' folder");
    std::fs::create_dir_all(dir)?;
    let aside = path.with_extension("tmp");
    let mut encoder = zstd::Encoder::new(std::fs::File::create(&aside)?, 3)?;
    serde_json::to_writer(&mut encoder, kept)?;
    encoder.finish()?.sync_all()?;
    std::fs::rename(&aside, path)?;
    let mut kept: Vec<(std::time::SystemTime, std::path::PathBuf)> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    if kept.len() > ON_DISK_AT_MOST {
        kept.sort();
        for (_, old) in &kept[..kept.len() - ON_DISK_AT_MOST] {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(())
}

impl Core {
    /// Answers a thread's `DiffStats`, counted once for each state of its
    /// files, and off the turn when they're many.
    pub(crate) fn diff_stats_asked(
        &mut self,
        thread: &str,
        turns: TurnRange,
        base: Option<&str>,
        hide: Hide,
        page: StatsPage,
        reply: Option<oneshot::Sender<Response>>,
    ) {
        let thread = match self.find_thread(thread) {
            Ok(thread) => thread,
            Err(error) => {
                if let Some(reply) = reply {
                    let _ = reply.send(to_response::<()>(Err(error)));
                }
                return;
            }
        };
        // Against a branch, the diff is of git's state, which no delta tells of.
        if base.and_then(git_base).is_some() {
            if let Some(reply) = reply {
                let _ = reply.send(self.stats_answer(self.diff_stats(thread, turns, base, hide), &page));
            }
            return;
        }
        let asked = Asked {
            thread,
            turn: turns.turn,
            to_turn: turns.to_turn,
            base: base.map(str::to_owned),
            hide: (hide.git, hide.others),
        };
        let family_id = self.thread_records()[&thread].family;
        let Some(family) = self.families.get(&family_id) else {
            if let Some(reply) = reply {
                let _ = reply.send(self.stats_answer(self.diff_stats(thread, turns, base, hide), &page));
            }
            return;
        };
        // What's known of the log without reading it whole, which for a long
        // family left read is gigabytes held (#650).
        let len = family.log_len();
        let last = len.checked_sub(1).and_then(|at| family.log_since(at)).and_then(|tail| tail.first()).map(|delta| delta.span);
        let recording = self.thread_recording_large_change(thread);
        if let Some(kept) = self.kept_stats.kept.get_mut(&asked) {
            let same_last = match kept.len.checked_sub(1) {
                None => true,
                Some(at) => family.log_since(at).and_then(|tail| tail.first()).map(|delta| delta.span) == kept.last,
            };
            let grown_only = kept.len <= len && same_last;
            let added_no_diff = family.log_since(kept.len).is_some_and(|added| added.iter().all(changes_no_diff));
            let kept_fresh = grown_only && fresh_for(kept.at.elapsed(), &page) && added_no_diff;
            if kept_fresh || (kept.range.is_some() && kept.range == turn_versions(family, thread, &asked)) {
                (kept.len, kept.last) = (len, last);
                let counted = kept.answer.clone();
                if let Some(reply) = reply {
                    let _ = reply.send(self.counted_answer(&counted, &page));
                }
                return;
            }
            // Counted again for each chunk a large change or a first scan
            // records, its files were listed on this side between chunks and
            // counted on every core but one: recording took three times as
            // long with its Changes open. What was counted is answered, still
            // counting, until it's recorded.
            if grown_only && recording {
                let (stats, totals) = &*kept.answer.0;
                let mut answer = page.of(stats, *totals);
                answer.counting = true;
                if let Some(reply) = reply {
                    let _ = reply.send(to_response(Ok(answer)));
                }
                return;
            }
        }
        // A whole thread's diff after a turn: what it touched is counted
        // again, the rest kept (ADR 0211).
        // Where it starts is looked for only when there's something to patch.
        let patchable = self.kept_stats.kept.get(&asked).is_some_and(|kept| kept.answer.1.is_some() && kept.from.is_some());
        let from = if patchable { whole_from(family, thread, &asked) } else { None };
        let started = Instant::now();
        if let Some((counted, touched)) = self.patched(&asked, thread, family_id, from.as_ref()) {
            self.kept_stats.patched += 1;
            self.pulse.note("stats_patched", touched as u64);
            self.pulse.note_since("patched_ms", started);
            if let Some(reply) = reply {
                let _ = reply.send(self.counted_answer(&counted, &page));
            }
            self.keep_on_disk(&asked, family_id, len, last, &counted, from.clone(), None, true);
            let kept = Kept { family: family_id, len, last, at: Instant::now(), answer: counted, from, range: None };
            self.kept_stats.keep(asked, kept);
            return;
        }
        if let Some(waiting) = self.kept_stats.waiting.get_mut(&asked) {
            let Some(reply) = reply else {
                return;
            };
            let listed = self.kept_stats.listed.remove_entry(&asked);
            match listed {
                Some((_, (first, files))) if page.is_first() && page.limit() <= first.0.0.len() => {
                    let _ = reply.send(first_page(&page, &first, files));
                }
                Some((asked, listed)) => {
                    self.kept_stats.listed.insert(asked, listed);
                    waiting.push((page, reply));
                }
                None => waiting.push((page, reply)),
            }
            return;
        }
        // Counted before the daemon started, of the log as it is: answered now.
        // Counted a while ago, they're counted again behind the answer, for
        // what a diff reads outside the log, as whether a blob was kept.
        let mut reply = reply;
        let on_disk = on_disk_path(&self.data_dir, &asked);
        let range = turn_versions(&self.families[&family_id], thread, &asked);
        let read_already = self.kept_stats.read_for.get(&asked) == Some(&(len, last));
        if !read_already && on_disk.exists() {
            let again = AskedAgain {
                thread: thread.to_string(),
                turns,
                base: base.map(str::to_owned),
                hide,
                page: page.clone(),
                reply: reply.take(),
            };
            let waiting = self.kept_stats.reading.entry(asked.clone()).or_default();
            waiting.push(again);
            if waiting.len() == 1 {
                let read = ReadKept { asked, len, last, range: range.clone() };
                self.off_core(
                    move || read_on_disk(&on_disk, family_id, len, last, range.as_ref()),
                    move |found| Done::KeptRead(Box::new((read, found.flatten()))),
                );
            }
            return;
        }
        // A turn's files compared off the turn first: the side answers
        // everyone else meanwhile (#850).
        let thread_id = thread.to_string();
        if self.park_stats_for_compare(&thread_id, turns, base, hide, &page, &mut reply) {
            return;
        }
        let from = from.or_else(|| whole_from(self.families.get(&family_id)?, thread, &asked));
        let first = if page.is_first() { page.limit() } else { 0 };
        let to_count = match self.diff_changes_to_count(thread, turns, base, hide, first) {
            Ok(Some((_, to_count))) => to_count,
            Ok(None) => {
                if let Some(reply) = reply {
                    let _ = reply.send(self.stats_answer(self.diff_stats(thread, turns, base, hide), &page));
                }
                return;
            }
            Err(error) => {
                if let Some(reply) = reply {
                    let _ = reply.send(to_response::<()>(Err(error)));
                }
                return;
            }
        };
        self.kept_stats.counted += 1;
        let repo = self.family_repo(family_id).ok();
        let (files, listed, changes) = match to_count {
            ToCount::Ready(changes) if changes.len() <= COUNTED_IN_TURN => {
                let counted = count(changes, &mut RepoBases::maybe(repo.as_ref(), self.store.blobs()), self.store.diff_counts());
                if let Some(reply) = reply {
                    let _ = reply.send(self.counted_answer(&counted, &page));
                }
                self.keep_on_disk(&asked, family_id, len, last, &counted, from.clone(), range.clone(), true);
                let kept = Kept { family: family_id, len, last, at: Instant::now(), answer: counted, from, range };
                self.kept_stats.keep(asked, kept);
                return;
            }
            ToCount::Ready(changes) => {
                let listed = changes.iter().take(first).cloned().collect();
                (changes.len(), listed, Changes::Read(changes))
            }
            ToCount::Later { first, later } => (later.len(), first, Changes::Later(later)),
        };
        self.pulse.note("files_counted_later", files as u64);
        let counting = Counting {
            asked: asked.clone(),
            family: family_id,
            len,
            last,
            forgotten: self.kept_stats.forgotten,
            from: from.clone(),
            range,
        };
        // More files than a diff read whole has: its first page is counted
        // now and answered while the rest are, saying they're being counted.
        // The page asks again, and waits for them (ADR 0193).
        // Counted ahead, with no one asking, it's counted all the same for
        // whoever asks while the rest are.
        if page.is_first() && files > StatsPage::FIRST {
            let first = count(listed, &mut RepoBases::maybe(repo.as_ref(), self.store.blobs()), self.store.diff_counts());
            match reply.take() {
                Some(reply) => {
                    let _ = reply.send(first_page(&page, &first, files));
                }
                None => {
                    self.kept_stats.listed.insert(asked.clone(), (first, files));
                }
            }
        }
        let waiting = reply.map(|reply| (page, reply)).into_iter().collect();
        self.kept_stats.waiting.insert(asked, waiting);
        let (blobs, kept) = (self.store.blobs().clone(), self.store.diff_counts().clone());
        // A repository is opened on the thread that reads it.
        let root = repo.map(|repo| repo.root().to_path_buf());
        self.off_core(
            move || {
                let changes = match changes {
                    Changes::Read(changes) => changes,
                    Changes::Later(later) => later.read(),
                };
                count_apart(changes, root.as_deref(), &blobs, &kept)
            },
            move |stats| Done::Counted(Box::new((counting, stats))),
        );
    }

    /// The changes of a page of a whole thread's diff, from the files its
    /// kept stats list in the diff's order: only the page's files are read.
    /// Comparing every file the thread touched again for each page took as
    /// long as its stats had, after them (#877). `None` unless the stats are
    /// of the log as it is, and the files read are those they list.
    pub(crate) fn kept_diff_page(
        &self,
        thread: ThreadId,
        turns: TurnRange,
        base: Option<&str>,
        hide: Hide,
        page: &crate::protocol::FilePage,
    ) -> Option<Vec<ChangeToRead>> {
        let asked = Asked {
            thread,
            turn: turns.turn,
            to_turn: turns.to_turn,
            base: base.map(str::to_owned),
            hide: (hide.git, hide.others),
        };
        let kept = self.kept_stats.kept.get(&asked)?;
        let listed = kept.answer.1.as_ref()?;
        let family = self.families.get(&kept.family)?;
        let from = whole_from(family, thread, &asked)?;
        if kept.from.as_ref() != Some(&from) {
            return None;
        }
        // From what's known of the log without reading it whole. A log let go
        // of since says nothing of its last delta; it only grows, and what's
        // kept of a family whose log is replaced is forgotten, so one as long
        // as when its stats were counted is the same log.
        let same_last = match kept.len.checked_sub(1) {
            None => true,
            Some(at) => match family.log_since(at).and_then(|tail| tail.first()) {
                Some(delta) => Some(delta.span) == kept.last,
                None => kept.len == family.log_len(),
            },
        };
        let added_no_diff =
            kept.len == family.log_len() || family.log_since(kept.len).is_some_and(|added| added.iter().all(changes_no_diff));
        if !same_last || kept.len > family.log_len() || !added_no_diff || kept.at.elapsed() >= KEPT_FOR {
            return None;
        }
        let (stats, _) = &*kept.answer.0;
        let end = page.offset.saturating_add(page.limit).min(listed.len());
        let start = page.offset.min(end);
        let to = family.graph().version_vector(&family.thread_head(thread));
        let view = family.thread_view(thread);
        let tree = view.tree();
        let compared = listed[start..end]
            .iter()
            .map(|listed| Compared {
                inode: listed.inode,
                old_path: listed.old_path.clone(),
                new_path: (tree.kind(listed.inode) == Some(InodeKind::File)).then(|| tree.placed_path(listed.inode)).flatten(),
            })
            .collect();
        let changes = self.changes_compared(family, &from, &to, None, None, compared);
        let same = changes.len() == end - start
            && changes.iter().zip(&stats[start..end]).all(|(change, stat)| change.path() == stat.path);
        same.then_some(changes)
    }

    /// `asked`'s kept stats patched by what was added to the log since they
    /// were counted, and how many files that touched: those files counted
    /// again, every other as kept. `None` when that can't be told from the
    /// files touched alone, as a directory moved or the diff's start did,
    /// and it's counted whole instead.
    fn patched(
        &self,
        asked: &Asked,
        thread: ThreadId,
        family_id: FamilyId,
        from: Option<&VersionVector>,
    ) -> Option<(Counted, usize)> {
        let kept = self.kept_stats.kept.get(asked)?;
        let listed = kept.answer.1.as_ref()?;
        if kept.family != family_id || kept.from.as_ref() != Some(from?) {
            return None;
        }
        let family = self.families.get(&family_id)?;
        let same_last = match kept.len.checked_sub(1) {
            None => true,
            Some(at) => family.log_since(at)?.first().map(|delta| delta.span) == kept.last,
        };
        if !same_last || family.log_len() < kept.len {
            return None;
        }
        let to = family.graph().version_vector(&family.thread_head(thread));
        // The tree at the thread's head, as its view keeps it.
        let view = family.thread_view(thread);
        let tree = view.tree();
        let mut touched: HashMap<InodeId, Touch> = HashMap::new();
        // Other threads' deltas are no part of this one's diff.
        for delta in family.log_since(kept.len)?.iter().filter(|delta| to.contains(delta.span.first())) {
            match &delta.op {
                Op::Conv(_) | Op::Lease { .. } | Op::Mr(_) | Op::Comment(_) | Op::Page(_) => {}
                Op::Text { inode, .. } | Op::SetContent { inode, .. } | Op::SetExecutable { inode, .. } => {
                    touched.entry(*inode).or_default();
                }
                Op::Create { kind: InodeKind::File, .. } => {
                    touched.entry(InodeId(delta.span.first())).or_default().created = true
                }
                Op::Create { kind: InodeKind::Dir, .. } => {}
                Op::Move { inode, .. } | Op::Delete { inode } if tree.kind(*inode) == Some(InodeKind::File) => {
                    touched.entry(*inode).or_default().moved = true;
                }
                _ => return None,
            }
            if touched.len() > PATCHED_AT_MOST {
                return None;
            }
        }
        let at: HashMap<InodeId, usize> = listed.iter().enumerate().map(|(at, listed)| (listed.inode, at)).collect();
        let mut compared = Vec::with_capacity(touched.len());
        for (inode, touch) in &touched {
            let old_path = match at.get(inode) {
                Some(&at) => listed[at].old_path.clone(),
                None if touch.created => None,
                // Unchanged until now, it's where it was when the diff started.
                None if !touch.moved => tree.placed_path(*inode),
                None => return None,
            };
            let new_path = (tree.kind(*inode) == Some(InodeKind::File)).then(|| tree.placed_path(*inode)).flatten();
            compared.push(Compared { inode: *inode, old_path, new_path });
        }
        let changed = self.changes_compared(family, from?, &to, None, None, compared);
        let fresh_listed = listed_of(&changed)?;
        let repo = self.family_repo(family_id).ok();
        let fresh =
            counted_stats(changed, &mut RepoBases::maybe(repo.as_ref(), self.store.blobs()), Some(self.store.diff_counts()));
        let (stats, _) = &*kept.answer.0;
        let mut rows: Vec<(DiffStat, Listed)> = stats
            .iter()
            .zip(listed.iter())
            .filter(|(_, listed)| !touched.contains_key(&listed.inode))
            .map(|(stat, listed)| (stat.clone(), listed.clone()))
            .chain(fresh.into_iter().zip(fresh_listed))
            .collect();
        rows.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
        let (stats, listed): (Vec<DiffStat>, Vec<Listed>) = rows.into_iter().unzip();
        Some((Counted::with(stats, Some(listed)), touched.len()))
    }

    /// Counts `thread`'s Changes as a page first asks for them, the whole
    /// thread's and its last turn's, with no one waiting: an agent's turn
    /// just ended, so the page opens with them counted (ADR 0206). Only
    /// once the agent stayed quiet for [`COUNT_AHEAD_AFTER`]: one going on
    /// with another turn by then has its count at that turn's end, so an
    /// agent's turns in a row each hold the files' side for none. Each is
    /// a job of the background's, behind every request: a page opened as
    /// the turn ends goes first, and counts what it asks for itself.
    pub(crate) fn count_ahead(&mut self, thread: ThreadId) {
        let Some(turns) = self.turns_of(thread) else {
            return;
        };
        let background = self.background.sender.clone();
        let after = self.count_ahead_after;
        let count = move || {
            let _ = background.send(crate::core::Event::Job {
                name: "diff stats: count ahead",
                job: Box::new(move |core| Box::pin(async move { core.count_ahead_now(thread, turns) })),
            });
        };
        if after.is_zero() {
            count();
        } else {
            tokio::spawn(async move {
                tokio::time::sleep(after).await;
                count();
            });
        }
    }

    /// How many turns `thread` has, if its family is held.
    fn turns_of(&self, thread: ThreadId) -> Option<usize> {
        let family_id = self.thread_records().get(&thread)?.family;
        Some(crate::views::prompt_marks(self.families.get(&family_id)?, thread).len())
    }

    /// [`Self::count_ahead`] of `thread` as it was at its `turns`th turn's
    /// end, unless it's had another since.
    fn count_ahead_now(&mut self, thread: ThreadId, turns: usize) {
        if self.turns_of(thread) != Some(turns) {
            return;
        }
        self.pulse.count("counted_ahead", 1);
        let page = StatsPage { offset: 0, limit: Some(StatsPage::FIRST), filter: None };
        let id = thread.to_string();
        self.diff_stats_asked(&id, TurnRange::default(), None, Hide::default(), page.clone(), None);
        if turns > 0 {
            let _ = self.background.sender.send(crate::core::Event::Job {
                name: "diff stats: count ahead",
                job: Box::new(move |core| {
                    Box::pin(async move {
                        let last = TurnRange { turn: Some(turns), to_turn: None };
                        core.diff_stats_asked(&thread.to_string(), last, None, Hide::default(), page, None);
                    })
                }),
            });
        }
    }

    /// Answers those waiting for stats counted off the turn, and keeps them
    /// unless what's kept was forgotten meanwhile.
    /// Answers those waiting for stats read from disk off the turn, and keeps
    /// them; counted again behind the answer when counted a while ago, and
    /// counted when there were none.
    pub(crate) fn kept_read(&mut self, read: ReadKept, found: Option<(OnDisk, Duration)>) {
        let ReadKept { asked, len, last, range } = read;
        let waiting = self.kept_stats.reading.remove(&asked).unwrap_or_default();
        if self.kept_stats.read_for.len() >= READ_FOR_AT_MOST {
            self.kept_stats.read_for.clear();
        }
        self.kept_stats.read_for.insert(asked.clone(), (len, last));
        let family = self.thread_records().get(&asked.thread).map(|record| record.family);
        let (Some((kept, age)), Some(family)) = (found, family) else {
            for again in waiting {
                let AskedAgain { thread, turns, base, hide, page, reply } = again;
                self.diff_stats_asked(&thread, turns, base.as_deref(), hide, page, reply);
            }
            return;
        };
        self.pulse.note("stats_kept_on_disk", kept.stats.len() as u64);
        let listed = kept.listed.filter(|listed| listed.len() == kept.stats.len());
        let counted = Counted::with(kept.stats, listed);
        let mut recount = None;
        for again in waiting {
            if let Some(reply) = again.reply {
                let _ = reply.send(self.counted_answer(&counted, &again.page));
            }
            recount.get_or_insert((again.thread, again.turns, again.base, again.hide, again.page));
        }
        // Counted again before keeping these, which would answer it.
        if age >= KEPT_FOR
            && let Some((thread, turns, base, hide, page)) = recount
        {
            self.diff_stats_asked(&thread, turns, base.as_deref(), hide, page, None);
        }
        let kept = Kept { family, len, last, at: Instant::now(), answer: counted, from: kept.from, range };
        self.kept_stats.keep(asked, kept);
    }

    pub(crate) fn counted(&mut self, counting: Counting, counted: Option<Counted>) {
        let waiting = self.kept_stats.waiting.remove(&counting.asked).unwrap_or_default();
        self.kept_stats.listed.remove(&counting.asked);
        let Some(counted) = counted else {
            for (_, reply) in waiting {
                let _ = reply.send(Response::error("the diff's files couldn't be counted"));
            }
            return;
        };
        for (page, reply) in waiting {
            let _ = reply.send(self.counted_answer(&counted, &page));
        }
        let (family, len, last) = (counting.family, counting.len, counting.last);
        // What a diff reads outside the log changed meanwhile: the counts are
        // still those of the log, so they're kept on disk, as counted long
        // ago, and counted again behind the answer they give after a start.
        let fresh = counting.forgotten == self.kept_stats.forgotten;
        let Counting { asked, from, range, .. } = counting;
        self.keep_on_disk(&asked, family, len, last, &counted, from.clone(), range.clone(), fresh);
        if fresh {
            self.kept_stats.keep(asked, Kept { family, len, last, at: Instant::now(), answer: counted, from, range });
        }
    }

    /// Keeps counted stats on disk for the next start, off the turn.
    #[expect(clippy::too_many_arguments, reason = "what's kept on disk, each said once")]
    fn keep_on_disk(
        &self,
        asked: &Asked,
        family: FamilyId,
        len: usize,
        last: Option<DeltaSpan>,
        counted: &Counted,
        from: Option<VersionVector>,
        range: Option<TurnVersions>,
        fresh: bool,
    ) {
        let path = on_disk_path(&self.data_dir, asked);
        let counted = counted.clone();
        let counted_ms = if fresh { crate::core::now_ms() } else { 0 };
        tokio::task::spawn_blocking(move || {
            let listed = counted.1.as_deref().cloned();
            let kept =
                OnDisk { family: family.to_string(), len, last, counted_ms, stats: counted.0.0.clone(), listed, from, range };
            if let Err(error) = write_on_disk(&path, &kept) {
                tracing::debug!(%error, "couldn't keep a diff's counted stats on disk");
            }
        });
    }

    /// Whether one of `thread`'s checkouts is still being recorded a chunk
    /// a turn: a large change, or its first scan.
    fn thread_recording_large_change(&self, thread: ThreadId) -> bool {
        let first_scans = self.first_captures.iter().map(|(checkout, queued)| (*checkout, queued.len()));
        self.large_changes_left()
            .chain(first_scans)
            .any(|(checkout, left)| left > 0 && self.checkouts.get(&checkout).is_some_and(|held| held.record.thread == thread))
    }

    fn counted_answer(&self, counted: &Counted, page: &StatsPage) -> Response {
        self.pulse.note("files", counted.0.1.files);
        counted.page(page)
    }

    fn stats_answer(&self, stats: Result<Vec<DiffStat>, CoreError>, page: &StatsPage) -> Response {
        match stats {
            Ok(stats) => self.counted_answer(&Counted::new(stats), page),
            Err(error) => to_response::<()>(Err(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use silt_log::{Author, SessionFile};

    use silt_proto::view::DiffStatsPage;

    use super::*;
    use crate::protocol::{Request, Response};
    use crate::sides::tests::{Pair, SESSION, on_a_deep_stack};

    fn asked(pair: &Pair, page: StatsPage) -> Request {
        let thread = pair.thread.to_string();
        Request::DiffStats { thread, turn: None, to_turn: None, base: None, hide_git: false, hide_others: false, page }
    }

    fn page_of(answer: Response) -> DiffStatsPage {
        let Response::Ok { data } = answer else {
            panic!("the stats are answered: {answer:?}");
        };
        serde_json::from_value(data).expect("a page of stats")
    }

    /// The paths of the thread's diff's first page, as a page is answered.
    async fn stats(pair: &mut Pair) -> Vec<String> {
        let asked = asked(pair, StatsPage::default());
        page_of(pair.ask(asked).await).stats.into_iter().map(|stat| stat.path).collect()
    }

    /// Has the session's tool `tool` write `name`, and waits for it to be
    /// recorded.
    async fn tool_writes(pair: &mut Pair, tool: &str, name: &str) {
        let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": tool}));
        std::fs::write(pair.root.join(name), "written\n").expect("writes");
        let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": tool}));
        pair.settle().await;
    }

    #[test]
    fn a_diff_too_large_to_read_whole_answers_its_first_page_before_the_rest_are_counted() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            let many = StatsPage::FIRST + 50;
            for n in 0..many {
                std::fs::write(pair.root.join(format!("f{n:03}.txt")), "written\n").expect("writes");
            }
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            pair.settle().await;

            let first = page_of(pair.ask(asked(&pair, StatsPage::default())).await);
            assert!(first.counting, "answered while the rest are counted");
            assert_eq!((first.totals.files, first.totals.added, first.matched), (many as u64, 0, many as u64));
            assert_eq!(first.stats.len(), StatsPage::FIRST);
            assert!(first.stats.iter().all(|stat| stat.added == 1), "the page's own files are counted");

            // Asked again, it waits for the count.
            let again = page_of(pair.ask(asked(&pair, StatsPage::default())).await);
            assert!(!again.counting);
            assert_eq!((again.totals.files, again.totals.added), (many as u64, many as u64));
            assert_eq!(pair.files.kept_stats.counted(), 1, "counted once");
        });
    }

    #[test]
    fn only_a_diffs_first_page_counts_its_files_again_once_they_were_kept_a_while() {
        let (new, old) = (Duration::from_secs(1), KEPT_FOR + Duration::from_secs(1));
        let first = StatsPage::default();
        let later = StatsPage { offset: 300, ..StatsPage::default() };
        let filtered = StatsPage { filter: Some("src".into()), ..StatsPage::default() };
        assert!(fresh_for(new, &first) && fresh_for(new, &later));
        assert!(!fresh_for(old, &first), "the first page counts them again");
        assert!(fresh_for(old, &later) && fresh_for(old, &filtered), "later pages are of what it listed");
        assert!(!fresh_for(old, &StatsPage { filter: Some(" ".into()), ..StatsPage::default() }));
    }

    #[test]
    fn a_threads_stats_are_counted_again_only_when_its_files_change() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            tool_writes(&mut pair, "t1", "one.txt").await;
            assert_eq!(stats(&mut pair).await, ["one.txt"]);
            assert_eq!(
                (pair.files.kept_stats.counted(), pair.agent.kept_stats.counted()),
                (1, 0),
                "the files' side answers a diff"
            );

            // The agent's lines change no file.
            let session = pair.agent.session(SESSION).expect("its session").reference();
            for line in ["{\"said\":1}", "{\"said\":2}"] {
                let said = ConvOp::Native { session: session.clone(), file: SessionFile::Main, line: line.to_owned() };
                pair.agent.append_conv(pair.family, pair.thread, Author::User, said).await.expect("appends");
                pair.settle().await;
                assert_eq!(stats(&mut pair).await, ["one.txt"]);
            }
            assert_eq!(pair.files.kept_stats.counted(), 1, "not counted again for them");

            tool_writes(&mut pair, "t2", "two.txt").await;
            assert_eq!(stats(&mut pair).await, ["one.txt", "two.txt"]);
            assert_eq!(
                (pair.files.kept_stats.counted(), pair.files.kept_stats.patched()),
                (1, 1),
                "only the file written is counted, the rest kept (ADR 0211)"
            );
        });
    }

    #[test]
    fn a_diff_patched_by_what_each_turn_touched_is_the_diff_counted_whole() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            pair.settle().await;
            tool_writes(&mut pair, "t1", "one.txt").await;
            std::fs::create_dir(pair.root.join("dir")).expect("makes a folder");
            tool_writes(&mut pair, "t2", "dir/two.txt").await;
            let all = StatsPage { offset: 0, limit: Some(1000), filter: None };
            page_of(pair.ask(asked(&pair, all.clone())).await);
            let root = pair.root.clone();
            type Change<'a> = Box<dyn Fn() + 'a>;
            let turns: [(&str, Change<'_>); 5] = [
                (
                    "a file from the start edited",
                    Box::new(|| std::fs::write(root.join("README.md"), "hello\nagain\n").expect("writes")),
                ),
                ("a file written, removed", Box::new(|| std::fs::remove_file(root.join("one.txt")).expect("removes"))),
                (
                    "a file written, renamed",
                    Box::new(|| std::fs::rename(root.join("dir/two.txt"), root.join("dir/three.txt")).expect("renames")),
                ),
                (
                    "a file from the start, as it was",
                    Box::new(|| std::fs::write(root.join("README.md"), "hello\n").expect("writes")),
                ),
                (
                    "a file in a new folder",
                    Box::new(|| {
                        std::fs::create_dir(root.join("new")).expect("makes a folder");
                        std::fs::write(root.join("new/four.txt"), "four\nlines\n").expect("writes");
                    }),
                ),
            ];
            for (n, (what, change)) in turns.iter().enumerate() {
                let tool = format!("u{n}");
                let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": tool}));
                pair.settle().await;
                change();
                let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": tool}));
                pair.settle().await;
                let patched_before = pair.files.kept_stats.patched();
                let patched = page_of(pair.ask(asked(&pair, all.clone())).await);
                assert_eq!(pair.files.kept_stats.patched(), patched_before + 1, "{what}: patched");
                // Counted whole, kept stats aside.
                let whole = pair.files.diff_stats(pair.thread, TurnRange::default(), None, Hide::default()).expect("counts");
                assert_eq!((patched.stats.clone(), patched.totals), (whole.clone(), DiffTotals::of(&whole)), "{what}");
            }
        });
    }

    #[test]
    fn a_page_of_a_threads_diff_is_read_from_the_files_its_stats_listed() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            pair.settle().await;
            tool_writes(&mut pair, "t1", "one.txt").await;
            std::fs::create_dir(pair.root.join("dir")).expect("makes a folder");
            tool_writes(&mut pair, "t2", "dir/two.txt").await;
            tool_writes(&mut pair, "t3", "three.txt").await;
            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "u1"}));
            pair.settle().await;
            std::fs::rename(pair.root.join("README.md"), pair.root.join("GUIDE.md")).expect("renames");
            std::fs::rename(pair.root.join("dir/two.txt"), pair.root.join("dir/four.txt")).expect("renames");
            std::fs::write(pair.root.join("one.txt"), "written\nand again\n").expect("writes");
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "u1"}));
            pair.settle().await;
            // As a daemon holds a family between turns, its log let go of (ADR 0116).
            pair.files.release_log(pair.family).await;
            let listed = page_of(pair.ask(asked(&pair, StatsPage { offset: 0, limit: Some(1000), filter: None })).await);
            assert_eq!(listed.stats[0].old_path.as_deref(), Some("README.md"), "a file from the start, moved");
            pair.files.release_log(pair.family).await;
            assert!(!pair.files.families.get(&pair.family).expect("held").log_decoded());

            use crate::protocol::FilePage;
            use crate::views::Only;
            let pages = [
                FilePage { offset: 0, limit: 2 },
                FilePage { offset: 2, limit: 2 },
                FilePage { offset: 1, limit: 50 },
                FilePage { offset: 9, limit: 5 },
            ];
            let diff = |pair: &Pair, page: FilePage| {
                let only = Only { files: Some(page), path: None };
                pair.files.diff(pair.thread, TurnRange::default(), None, only, Hide::default()).expect("diffs")
            };
            for page in &pages {
                let read = pair.files.kept_diff_page(pair.thread, TurnRange::default(), None, Hide::default(), page);
                assert!(read.is_some(), "{page:?} is read from the stats' files");
            }
            let from_stats: Vec<String> = pages.iter().map(|page| diff(&pair, *page)).collect();
            assert!(from_stats[0].contains("rename from README.md"), "{}", from_stats[0]);
            pair.files.kept_stats.clear();
            let compared: Vec<String> = pages.iter().map(|page| diff(&pair, *page)).collect();
            assert_eq!(from_stats, compared, "as every file compared gives");
        });
    }

    #[test]
    fn a_diff_of_many_files_is_counted_off_the_turn_once_for_everyone_asking() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            let many = COUNTED_IN_TURN + 1;
            for n in 0..many {
                std::fs::write(pair.root.join(format!("f{n:03}.txt")), "written\n").expect("writes");
            }
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            pair.settle().await;

            let first = StatsPage { offset: 0, limit: Some(150), filter: None };
            let filtered = StatsPage { offset: 5, limit: None, filter: Some("F1".into()) };
            let mut answers = [pair.send(asked(&pair, first)), pair.send(asked(&pair, filtered))];
            let mut answered = [None, None];
            while answered.iter().any(Option::is_none) {
                if pair.agent_turns().await + pair.files_turns().await == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                for (answer, slot) in answers.iter_mut().zip(&mut answered) {
                    if slot.is_none() {
                        *slot = answer.try_recv().ok();
                    }
                }
            }
            let [first, filtered] = answered.map(|answer| page_of(answer.expect("answered")));
            let totals = DiffTotals { files: many as u64, added: many as u64, removed: 0, size: first.totals.size };
            assert_eq!((first.totals, filtered.totals), (totals, totals), "each page says what every file adds up to");
            assert_eq!((first.matched, first.offset, first.stats.len()), (many as u64, 0, 150));
            assert!(first.stats.iter().all(|stat| stat.added == 1 && stat.removed == 0), "{:?}", first.stats);
            // Counted in shares on several threads, and listed in their order still.
            assert!(first.stats.windows(2).all(|pair| pair[0].path < pair[1].path), "{:?}", first.stats);
            // f100 to f199, from the sixth on.
            assert_eq!((filtered.matched, filtered.offset, filtered.stats.len()), (100, 5, 95));
            assert_eq!(filtered.stats[0].path, "f105.txt");
            assert_eq!(pair.files.kept_stats.counted(), 1, "counted once for both");

            let rest = page_of(pair.ask(asked(&pair, StatsPage { offset: 150, limit: Some(150), filter: None })).await);
            assert_eq!((rest.offset, rest.stats.len()), (150, many - 150));
            assert_eq!(rest.stats[0].path, "f150.txt");
            assert_eq!(pair.files.kept_stats.counted(), 1, "then kept, and paged from what's kept");
        });
    }

    #[test]
    fn a_large_diffs_files_written_are_viewed_off_the_turn_and_those_kept_only_when_they_changed() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            let many = COUNTED_IN_TURN + 1;
            for n in 0..many {
                std::fs::write(pair.root.join(format!("f{n:03}.txt")), format!("written\n{n}\n")).expect("writes");
            }
            std::fs::write(pair.root.join("README.md"), "hello\nagain\n").expect("writes");
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            pair.settle().await;

            let all = StatsPage { offset: 0, limit: Some(1000), filter: None };
            let page = page_of(pair.ask(asked(&pair, all.clone())).await);
            assert_eq!((page.totals.files, page.totals.added, page.totals.removed), (many as u64 + 1, 2 * many as u64 + 1, 0));
            assert_eq!((page.stats[0].path.as_str(), page.stats[0].added), ("README.md", 1), "in the paths' order");
            assert!(page.stats[1..].iter().all(|stat| stat.added == 2 && stat.removed == 0), "{:?}", page.stats);
            assert!(page.stats.windows(2).all(|pair| pair[0].path < pair[1].path), "{:?}", page.stats);

            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "t3"}));
            std::fs::write(pair.root.join("README.md"), "hello\n").expect("writes back");
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "t3"}));
            pair.settle().await;
            let page = page_of(pair.ask(asked(&pair, all)).await);
            assert_eq!(page.totals.files, many as u64, "README.md was touched, and is as it was");
            assert!(page.stats.iter().all(|stat| stat.path.starts_with('f')), "{:?}", page.stats);
        });
    }

    #[test]
    fn an_agents_turn_end_counts_its_threads_changes_before_a_page_asks() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            pair.files.count_ahead_after = Duration::ZERO;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write it"}));
            pair.settle().await;
            tool_writes(&mut pair, "t1", "one.txt").await;
            assert_eq!(pair.files.kept_stats.counted(), 0, "nothing's counted while the turn goes on");
            let _stopped = pair.hook("Stop", json!({}));
            pair.settle().await;
            assert_eq!(pair.files.kept_stats.counted(), 2, "the thread's Changes and its turn's");

            let page = page_of(pair.ask(asked(&pair, StatsPage::default())).await);
            assert_eq!(page.stats.iter().map(|stat| stat.path.as_str()).collect::<Vec<_>>(), ["one.txt"]);
            let thread = pair.thread.to_string();
            let turn = Request::DiffStats {
                thread,
                turn: Some(1),
                to_turn: None,
                base: None,
                hide_git: false,
                hide_others: false,
                page: StatsPage::default(),
            };
            let turned = page_of(pair.ask(turn).await);
            assert_eq!(turned.stats.iter().map(|stat| stat.path.as_str()).collect::<Vec<_>>(), ["one.txt"]);
            assert_eq!(pair.files.kept_stats.counted(), 2, "both answered from what was counted ahead");
        });
    }

    #[test]
    fn an_agent_going_on_with_another_turn_at_once_has_nothing_counted_ahead_until_it_stops() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            // Its wait runs out only when this test says.
            pair.files.count_ahead_after = Duration::from_secs(3600);
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write it"}));
            pair.settle().await;
            tool_writes(&mut pair, "t1", "one.txt").await;
            let _stopped = pair.hook("Stop", json!({}));
            pair.settle().await;
            let ended = pair.files.turns_of(pair.thread).expect("held");
            let _again = pair.hook("UserPromptSubmit", json!({"prompt": "go on"}));
            pair.settle().await;
            pair.files.count_ahead_now(pair.thread, ended);
            pair.settle().await;
            assert_eq!(pair.files.kept_stats.counted(), 0, "its next turn began before the wait ran out");

            let _stopped = pair.hook("Stop", json!({}));
            pair.settle().await;
            let ended = pair.files.turns_of(pair.thread).expect("held");
            pair.files.count_ahead_now(pair.thread, ended);
            pair.settle().await;
            assert_eq!(pair.files.kept_stats.counted(), 2, "counted once it stopped and stayed quiet");
        });
    }

    #[test]
    fn an_ended_turns_stats_are_kept_while_the_log_grows_and_the_running_turns_counted_again() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write one"}));
            pair.settle().await;
            tool_writes(&mut pair, "t1", "one.txt").await;
            let _stopped = pair.hook("Stop", json!({}));
            pair.settle().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write two"}));
            pair.settle().await;
            tool_writes(&mut pair, "t2", "two.txt").await;
            let thread = pair.thread.to_string();
            let turn = |turn| Request::DiffStats {
                thread: thread.clone(),
                turn: Some(turn),
                to_turn: None,
                base: None,
                hide_git: false,
                hide_others: false,
                page: StatsPage::default(),
            };
            let paths = |answer| page_of(answer).stats.into_iter().map(|stat| stat.path).collect::<Vec<_>>();
            assert_eq!(paths(pair.ask(turn(1)).await), ["one.txt"]);
            assert_eq!(paths(pair.ask(turn(2)).await), ["two.txt"]);
            assert_eq!(pair.agent.kept_stats.counted(), 2, "a turn's diff is the agent's side's");
            let asked = Asked { thread: pair.thread, turn: Some(1), to_turn: None, base: None, hide: (false, false) };
            let on_disk = on_disk_path(&pair.agent.data_dir, &asked);
            for _ in 0..500 {
                if on_disk.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(on_disk.exists(), "kept on disk");

            tool_writes(&mut pair, "t3", "three.txt").await;
            assert_eq!(paths(pair.ask(turn(1)).await), ["one.txt"]);
            assert_eq!(pair.agent.kept_stats.counted(), 2, "the ended turn's kept, though the log grew");
            // As a daemon started again finds them, the log longer than when counted.
            pair.agent.kept_stats = KeptStats::default();
            assert_eq!(paths(pair.ask(turn(1)).await), ["one.txt"]);
            assert_eq!(pair.agent.kept_stats.counted(), 0, "answered from what was kept on disk");
            assert_eq!(paths(pair.ask(turn(2)).await), ["three.txt", "two.txt"]);
            assert_eq!(pair.agent.kept_stats.counted(), 1, "the running turn ends further on: counted again");
        });
    }

    #[test]
    fn stats_counted_before_a_restart_answer_without_counting_while_the_log_is_the_same() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            tool_writes(&mut pair, "t1", "one.txt").await;
            assert_eq!(stats(&mut pair).await, ["one.txt"]);
            assert_eq!(pair.files.kept_stats.counted(), 1);
            let asked = Asked { thread: pair.thread, turn: None, to_turn: None, base: None, hide: (false, false) };
            let on_disk = on_disk_path(&pair.files.data_dir, &asked);
            for _ in 0..500 {
                if on_disk.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(on_disk.exists(), "kept on disk");

            // As a daemon started again finds them: nothing kept in memory.
            pair.files.kept_stats = KeptStats::default();
            assert_eq!(stats(&mut pair).await, ["one.txt"]);
            assert_eq!(pair.files.kept_stats.counted(), 0, "answered from what was kept on disk");

            // Its files changed since: counted again.
            pair.files.kept_stats = KeptStats::default();
            tool_writes(&mut pair, "t2", "two.txt").await;
            assert_eq!(stats(&mut pair).await, ["one.txt", "two.txt"]);
            assert_eq!(pair.files.kept_stats.counted(), 1);
        });
    }
}
