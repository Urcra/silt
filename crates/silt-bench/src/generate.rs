//! A store shaped like a profile (ADR 0175): its projects' clones, threads,
//! forks, chats and checkouts, and families of conversation turns, tool
//! calls and edits, written through the store's own API rather than
//! recorded, so a store of gigabytes takes minutes. The same profile and
//! scale give the same store every time.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use exn::{Exn, ResultExt};
use serde_json::json;
use silt_crdt::{InodeId, InodeKind, Parent, TextOp};
use silt_daemon::protocol::Request;
use silt_log::{Author, Content, ConvOp, Delta, Family, GitOp, MrOp, Op, SNAPSHOT_FORMAT, SessionFile, SessionRef, TurnMark};
use silt_store::{CheckoutId, ImportRecord, SessionRecord, Snapshot, Store, ThreadRecord};
use silt_types::{ActorId, FamilyId, Frontier, GitOid, ThreadId};

use crate::daemon::Home;
use crate::fixtures::Words;
use crate::shape::{Dist, FamilyShape, LineBytes, Ops, Profile};
use crate::{BenchError, fail};

/// How much of a profile is generated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, clap::ValueEnum)]
pub enum Scale {
    /// Small enough for a GitHub Actions runner to build in a few minutes,
    /// its heaviest family still heavy enough to show a slower load.
    Ci,
    /// The profile as it is.
    Full,
}

/// What a scale keeps of a profile.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Factors {
    /// Of the families, projects, chats and checkouts.
    counts: f64,
    /// Of each family's deltas.
    deltas: f64,
    /// Of the heaviest families' deltas.
    heaviest: f64,
    /// The longest line of a session file.
    line_cap: u64,
    /// The most files in a project's clone, and the largest of them.
    clone_files: u64,
    file_cap: u64,
}

impl Scale {
    fn factors(self) -> Factors {
        match self {
            Self::Ci => {
                Factors { counts: 0.5, deltas: 0.25, heaviest: 0.25, line_cap: 16 << 10, clone_files: 10_000, file_cap: 4 << 10 }
            }
            // Clones' files are kept small even so: what a store's daemon
            // does with a clone depends on how many files it has more than
            // on how big they are, and some are gigabytes.
            Self::Full => {
                Factors { counts: 1.0, deltas: 1.0, heaviest: 1.0, line_cap: u64::MAX, clone_files: 250_000, file_cap: 8 << 10 }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub projects: Vec<ProjectPlan>,
    pub chats: usize,
    pub families: Vec<FamilyPlan>,
    /// How big the lines of a session file and the files of a clone are.
    pub lines: LineSizes,
    pub inserted_per_edit: Dist,
    pub file_bytes: Dist,
    line_cap: u64,
    file_cap: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LineSizes {
    pub user: Dist,
    pub assistant: Dist,
    pub tool_call: Dist,
    pub tool_result: Dist,
    pub other: Dist,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPlan {
    pub files: u64,
}

/// Where a family's threads belong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Project(usize),
    Chat(usize),
    /// No repository: a session run outside one.
    Nowhere,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FamilyPlan {
    pub place: Place,
    /// Its first thread and its forks.
    pub threads: u64,
    /// Whether its first thread has a checkout, with a session recorded in
    /// it; otherwise it was imported.
    pub checkout: bool,
    pub ops: Ops,
    /// The mean of each kind of line, for the heaviest families; the rest
    /// draw theirs from the store's.
    pub line_means: Option<LineBytes>,
    pub inserted_mean: Option<u64>,
    /// How many of its deltas its snapshot covers, if it has one.
    pub snapshot_covers: Option<u64>,
}

fn scaled(count: u64, factor: f64) -> u64 {
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss, reason = "a scaled count")]
    let scaled = (count as f64 * factor).round() as u64;
    scaled
}

fn share(total: u64, part: u64, of: u64) -> u64 {
    if of == 0 {
        return 0;
    }
    #[expect(clippy::cast_possible_truncation, reason = "a part of a u64")]
    let share = (u128::from(total) * u128::from(part) / u128::from(of)) as u64;
    share
}

/// `ops` scaled, keeping one of each kind it had.
fn scale_ops(ops: &Ops, factor: f64) -> Ops {
    let at_least_one = |count: u64| if count == 0 { 0 } else { scaled(count, factor).max(1) };
    Ops {
        user_lines: at_least_one(ops.user_lines),
        assistant_lines: at_least_one(ops.assistant_lines),
        tool_call_lines: at_least_one(ops.tool_call_lines),
        tool_result_lines: at_least_one(ops.tool_result_lines),
        other_lines: at_least_one(ops.other_lines),
        tool_calls: at_least_one(ops.tool_calls),
        session_starts: ops.session_starts,
        turn_marks: at_least_one(ops.turn_marks),
        other_conversation: at_least_one(ops.other_conversation),
        dirs: at_least_one(ops.dirs),
        files: at_least_one(ops.files),
        text_edits: at_least_one(ops.text_edits),
        inserted_bytes: at_least_one(ops.inserted_bytes),
        deleted_chars: at_least_one(ops.deleted_chars),
        contents_set: at_least_one(ops.contents_set),
        removes: at_least_one(ops.removes),
        moves: at_least_one(ops.moves),
        geneses: ops.geneses.min(1),
        commits: at_least_one(ops.commits),
        other_git: at_least_one(ops.other_git),
        forks: ops.forks,
        merges: ops.merges,
        merge_requests: ops.merge_requests,
        comments: at_least_one(ops.comments),
        page_writes: at_least_one(ops.page_writes),
        leases: at_least_one(ops.leases),
    }
}

/// The share of `mix` that `deltas` deltas get.
fn ops_of(mix: &Ops, deltas: u64) -> Ops {
    let total = mix.total().max(1);
    let part = |count: u64| share(deltas, count, total);
    let mut ops = Ops {
        user_lines: part(mix.user_lines).max(1),
        assistant_lines: part(mix.assistant_lines),
        tool_call_lines: part(mix.tool_call_lines),
        tool_result_lines: part(mix.tool_result_lines),
        other_lines: part(mix.other_lines),
        tool_calls: part(mix.tool_calls),
        session_starts: 1,
        turn_marks: part(mix.turn_marks),
        other_conversation: part(mix.other_conversation),
        dirs: part(mix.dirs),
        files: part(mix.files),
        text_edits: part(mix.text_edits),
        inserted_bytes: 0,
        deleted_chars: 0,
        contents_set: part(mix.contents_set),
        removes: part(mix.removes),
        moves: part(mix.moves),
        geneses: 1,
        commits: part(mix.commits),
        other_git: part(mix.other_git),
        forks: 0,
        merges: 0,
        merge_requests: 0,
        comments: part(mix.comments),
        page_writes: part(mix.page_writes),
        leases: part(mix.leases),
    };
    ops.inserted_bytes = share(ops.text_edits, mix.inserted_bytes, mix.text_edits.max(1));
    ops.deleted_chars = share(ops.text_edits, mix.deleted_chars, mix.text_edits.max(1));
    ops
}

fn means(shape: &FamilyShape) -> LineBytes {
    let mean = |bytes: u64, lines: u64| bytes.checked_div(lines).unwrap_or(0);
    LineBytes {
        user: mean(shape.line_bytes.user, shape.ops.user_lines),
        assistant: mean(shape.line_bytes.assistant, shape.ops.assistant_lines),
        tool_call: mean(shape.line_bytes.tool_call, shape.ops.tool_call_lines),
        tool_result: mean(shape.line_bytes.tool_result, shape.ops.tool_result_lines),
        other: mean(shape.line_bytes.other, shape.ops.other_lines),
    }
}

/// The quantile of the `index`th of `count` things spread evenly over
/// `0..=top`.
fn spread(index: u64, count: u64, top: f64) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "counts of families")]
    let quantile = (index as f64 + 0.5) / count.max(1) as f64 * top;
    quantile
}

impl Plan {
    pub fn new(profile: &Profile, scale: Scale) -> Self {
        Self::with(profile, scale.factors())
    }

    fn with(profile: &Profile, factors: Factors) -> Self {
        let counts = &profile.counts;
        let projects_count = scaled(counts.projects, factors.counts).max(1);
        // The busiest project, last, has the most files, which its heaviest
        // family's checkout holds.
        let projects: Vec<ProjectPlan> = (0..projects_count)
            .map(|index| {
                let files = if index + 1 == projects_count {
                    profile.projects.files.max
                } else {
                    profile.projects.files.at(spread(index, projects_count, 1.0))
                };
                ProjectPlan { files: scaled(files, factors.counts).clamp(1, factors.clone_files) }
            })
            .collect();
        let chats = scaled(counts.chats, factors.counts);
        let heaviest = profile.heaviest.distinct();
        let mut families: Vec<FamilyPlan> = heaviest
            .iter()
            .map(|shape| {
                let ops = scale_ops(&shape.ops, factors.heaviest);
                let deltas = ops.total();
                let uncovered = shape.deltas.saturating_sub(shape.snapshot_covers);
                FamilyPlan {
                    place: Place::Nowhere,
                    threads: shape.threads.max(1),
                    checkout: false,
                    ops,
                    line_means: Some(means(shape)),
                    inserted_mean: shape.ops.inserted_bytes.checked_div(shape.ops.text_edits),
                    snapshot_covers: (shape.snapshot_bytes > 0)
                        .then(|| deltas.saturating_sub(scaled(uncovered, factors.heaviest))),
                }
            })
            .collect();
        let all = counts.families.max(heaviest.len() as u64);
        let rest = scaled(all - heaviest.len() as u64, factors.counts);
        #[expect(clippy::cast_precision_loss, reason = "counts of families")]
        let below_heaviest = (all - heaviest.len() as u64) as f64 / all.max(1) as f64;
        let with_snapshot = share(rest, profile.families.snapshot_bytes.count, all);
        let forks_left = counts.forks.saturating_sub(heaviest.iter().map(|shape| shape.ops.forks).sum());
        let forks_left = scaled(forks_left, factors.counts);
        for index in 0..rest {
            // From the largest down, so forks and snapshots go to the larger.
            let rank = rest - 1 - index;
            let deltas = scaled(profile.families.deltas.at(spread(rank, rest, below_heaviest)), factors.deltas).max(8);
            let forks = u64::from(index < forks_left);
            let mut ops = ops_of(&profile.families.mix, deltas);
            ops.forks = forks;
            families.push(FamilyPlan {
                place: Place::Nowhere,
                threads: 1 + forks,
                checkout: false,
                ops,
                line_means: None,
                inserted_mean: None,
                snapshot_covers: (index < with_snapshot).then_some(deltas),
            });
        }

        let total = families.len() as u64;
        let nowhere = share(total, counts.threads_without_project, counts.threads.max(1));
        let chats = chats.min(total.saturating_sub(nowhere + 1));
        let in_projects = total - nowhere - chats;
        // Projects go from the fewest threads and files to the most; the
        // heaviest families are in the busiest.
        let weights: Vec<u64> =
            (0..projects_count).map(|index| profile.projects.threads.at(spread(index, projects_count, 1.0)).max(1)).collect();
        let weight: u64 = weights.iter().sum();
        for (index, family) in (0u64..).zip(families.iter_mut()) {
            family.place = if index < in_projects {
                let at = share(weight, index, in_projects);
                let mut below = 0;
                let project = (0..weights.len())
                    .rev()
                    .find(|project| {
                        below += weights[*project];
                        at < below
                    })
                    .unwrap_or(0);
                Place::Project(project)
            } else if index < in_projects + chats {
                Place::Chat(usize::try_from(index - in_projects).unwrap_or(0))
            } else {
                Place::Nowhere
            };
        }
        // The heaviest has a checkout, as the recorded sessions that make
        // families that heavy do. A checkout's family holds every file of its
        // clone, which only the heaviest family shows for the busiest
        // project's, so the other checkouts are in the other projects, as
        // many in each as the profile has.
        if let Some(first) = families.first_mut().filter(|_| counts.checkouts > 0) {
            first.checkout = true;
        }
        for project in 0..projects.len().saturating_sub(1) {
            let mut checkouts = profile.projects.checkouts.at(spread(project as u64, projects_count, 1.0));
            for family in families.iter_mut().rev() {
                if checkouts > 0 && !family.checkout && family.place == Place::Project(project) {
                    family.checkout = true;
                    checkouts -= 1;
                }
            }
        }
        let chats = usize::try_from(chats).unwrap_or(0);
        Self {
            projects,
            chats,
            families,
            lines: LineSizes {
                user: profile.lines.user.clone(),
                assistant: profile.lines.assistant.clone(),
                tool_call: profile.lines.tool_call.clone(),
                tool_result: profile.lines.tool_result.clone(),
                other: profile.lines.other.clone(),
            },
            inserted_per_edit: profile.edits.inserted_per_edit.clone(),
            file_bytes: profile.projects.file_bytes.clone(),
            line_cap: factors.line_cap,
            file_cap: factors.file_cap,
        }
    }

    /// The deltas it plans, beside those importing clones' files adds.
    #[cfg(test)]
    fn deltas(&self) -> u64 {
        self.families.iter().map(|family| family.ops.total()).sum()
    }

    #[cfg(test)]
    fn threads(&self) -> u64 {
        self.families.iter().map(|family| family.threads).sum()
    }
}

/// What a generated store holds, for the scenario to find its way around.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Generated {
    /// Each family's first thread, its deltas, and whether it has a
    /// checkout and is in a project.
    pub threads: Vec<GeneratedThread>,
    pub deltas: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GeneratedThread {
    pub id: String,
    pub deltas: u64,
    pub checkout: bool,
    pub in_project: bool,
    /// Files its agents made or renamed.
    pub files: u64,
    /// Its session, recorded in its checkout, if it has one.
    pub session: Option<String>,
}

/// Bump when the generator changes, so no stale store is measured.
const GENERATOR: u32 = 5;
/// The data dir's name in a generated store's dir, as [`Home`] names it.
const DATA: &str = "silt";
const READY: &str = "ready";
const WARM_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The store generated from `profile` at `scale` in `fixtures`, built the
/// first time it's asked for, then started once and stopped as a daemon
/// leaves it: its digests and search index written, its checkouts scanned.
/// Built in place, as the store names its clones by their paths.
///
/// It's kept for the `silt` that warmed it: another build may write
/// digests or search rows another way, and a store warmed by an older one
/// would measure its first start after an update, not its steady state.
/// Stores of the same scale kept for another build are removed.
pub async fn cached(
    fixtures: &Path,
    profile: &Profile,
    scale: Scale,
    silt: &Path,
) -> Result<(PathBuf, Generated), Exn<BenchError>> {
    let failed = || BenchError("cannot generate the real-shaped store".into());
    let json = serde_json::to_vec(profile).or_raise(failed)?;
    let warmed_by = fs::read(silt).or_raise(|| BenchError(format!("cannot read {}", silt.display())))?;
    let key = fnv1a(&json) ^ u64::from(GENERATOR) ^ fnv1a(&warmed_by).rotate_left(1);
    let prefix = format!("real-shape-{scale:?}-").to_lowercase();
    let dir = fixtures.join(format!("{prefix}{key:016x}"));
    if !dir.join(READY).is_file() {
        for entry in fs::read_dir(fixtures).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                fs::remove_dir_all(entry.path()).or_raise(failed)?;
            }
        }
        eprintln!("silt-bench: generating a store shaped like the profile at {scale:?} scale in {}", dir.display());
        build_apart(&json, scale, &dir)?;
        let generated = fs::read(dir.join("generated.json")).or_raise(failed)?;
        let generated: Generated = serde_json::from_slice(&generated).or_raise(failed)?;
        warm(silt, &dir, &generated, profile.heaviest.distinct().len()).await?;
        fs::write(dir.join(READY), "").or_raise(failed)?;
    }
    let generated = fs::read(dir.join("generated.json")).or_raise(failed)?;
    Ok((dir.join(DATA), serde_json::from_slice(&generated).or_raise(failed)?))
}

/// Builds the store in a process of its own (`silt-bench generate`), so
/// what writing it took is given back before a daemon starts on it: the
/// allocator keeps freed memory for this process otherwise.
fn build_apart(profile: &[u8], scale: Scale, dir: &Path) -> Result<(), Exn<BenchError>> {
    let failed = || BenchError("cannot generate the real-shaped store".into());
    fs::create_dir_all(dir).or_raise(failed)?;
    let profile_path = dir.join("profile.json");
    fs::write(&profile_path, profile).or_raise(failed)?;
    let bench = std::env::current_exe().or_raise(failed)?;
    let scale = match scale {
        Scale::Ci => "ci",
        Scale::Full => "full",
    };
    let status = Command::new(bench)
        .arg("generate")
        .arg(dir)
        .args(["--scale", scale])
        .arg("--profile")
        .arg(&profile_path)
        .status()
        .or_raise(failed)?;
    if !status.success() {
        return Err(fail(format!("generating the store in {} failed: {status}", dir.display())));
    }
    Ok(())
}

/// What `silt-bench generate` runs: the store `profile` describes at
/// `scale`, built in `dir`.
pub async fn generate(profile: &Profile, scale: Scale, dir: &Path) -> Result<(), Exn<BenchError>> {
    build(&Plan::new(profile, scale), dir).await.map(|_| ())
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3))
}

/// Starts a daemon on the new store and waits until it has nothing left to
/// do: digests, the search index, threads' history rows (ADR 0214), and
/// each recorded session's checkout scanned as its agent's last turn ended,
/// as a store a daemon ran on has.
/// Then opens the first `opened` threads, the heaviest families', as the
/// person whose store it was had, and waits again: what that keeps (the
/// histories read whole, #650) is there.
async fn warm(silt: &Path, dir: &Path, generated: &Generated, opened: usize) -> Result<(), Exn<BenchError>> {
    let failed = || BenchError("cannot warm the generated store".into());
    let started = std::time::Instant::now();
    let home = Home::new(silt, dir);
    let daemon = home.start()?;
    home.request(&Request::Threads)?;
    for session in generated.threads.iter().filter_map(|thread| thread.session.as_deref()) {
        for (event, reason) in [("Stop", None), ("SessionEnd", Some("logout"))] {
            let input = json!({ "session_id": session, "hook_event_name": event, "reason": reason });
            home.request(&Request::Hook { event: event.to_owned(), input })?;
        }
    }
    let store = Store::open(&home.data).await.or_raise(failed)?;
    let deadline = std::time::Instant::now() + WARM_TIMEOUT;
    settle(&daemon, &store, deadline).await?;
    for thread in generated.threads.iter().take(opened) {
        let page = Request::HistoryRead {
            thread: thread.id.clone(),
            offset: 0,
            limit: usize::MAX,
            known: None,
            cut: true,
            tail: Some(50),
            before: None,
        };
        home.request(&page)?;
    }
    settle(&daemon, &store, deadline).await?;
    store.close().await;
    daemon.stop()?;
    eprintln!("silt-bench: the generated store's first start settled in {:.1?}", started.elapsed());
    Ok(())
}

/// Waits until the daemon has no search left to index nor history rows to
/// write, and has been idle for three half seconds running.
async fn settle(daemon: &crate::daemon::Daemon, store: &Store, deadline: std::time::Instant) -> Result<(), Exn<BenchError>> {
    let failed = || BenchError("cannot warm the generated store".into());
    let mut quiet = 0;
    while quiet < 3 {
        if std::time::Instant::now() > deadline {
            return Err(fail("the daemon was still busy with the generated store after 30 minutes"));
        }
        let ran = crate::measure::cpu_ns(daemon.pid())?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let busy = Duration::from_nanos(crate::measure::cpu_ns(daemon.pid())?.saturating_sub(ran));
        let pending = store.pending_search().await.or_raise(failed)?;
        let rows_behind = store.history_rows_behind().await.or_raise(failed)?;
        quiet = if pending.is_empty() && rows_behind == 0 && busy < Duration::from_millis(50) { quiet + 1 } else { 0 };
    }
    Ok(())
}

/// Builds the store `plan` describes in `dir`: the data dir, and the
/// clones, checkouts and chats beside it.
pub async fn build(plan: &Plan, dir: &Path) -> Result<Generated, Exn<BenchError>> {
    let failed = || BenchError(format!("cannot generate a store in {}", dir.display()));
    let data = dir.join(DATA);
    fs::create_dir_all(&data).or_raise(failed)?;
    let started = std::time::Instant::now();
    let mut words = Words(0x5EED_0175_0000_0001);
    let pool = Pool::new(&mut words);
    let mut projects = Vec::new();
    for (index, project) in plan.projects.iter().enumerate() {
        projects.push(clone_for(plan, &dir.join("projects").join(format!("p{index}")), index, project.files, &pool, &mut words)?);
    }
    eprintln!("silt-bench: {} clones written in {:.1?}", projects.len(), started.elapsed());
    let mut chats = Vec::new();
    for index in 0..plan.chats {
        let path = dir.join("chats").join(format!("chat{index}"));
        let repo = silt_git::Repo::init_chat(&path).or_raise(failed)?;
        chats.push(Clone { path, project: silt_types::CHATS.to_owned(), head: repo.head_commit().or_raise(failed)? });
    }

    let store = Store::open(&data).await.or_raise(failed)?;
    for clone in &projects {
        store.remember_clone(&clone.project, &clone.path).await.or_raise(failed)?;
    }
    let mut generated = Generated { threads: Vec::new(), deltas: 0 };
    let mut ids = Words(0x1D5_0175_0000_0002);
    for (index, family) in plan.families.iter().enumerate() {
        let clone = match family.place {
            Place::Project(project) => Some(&projects[project]),
            Place::Chat(chat) => Some(&chats[chat]),
            Place::Nowhere => None,
        };
        let checkout = match (family.checkout, clone) {
            (true, Some(clone)) => Some(checkout_of(clone, &dir.join("checkouts").join(format!("c{index}")))?),
            _ => None,
        };
        let thread = write_family(&store, plan, family, clone, checkout.as_ref(), &pool, &mut words, &mut ids).await?;
        generated.deltas += thread.deltas;
        generated.threads.push(thread);
        if index % 100 == 99 {
            eprintln!("silt-bench: {} families written in {:.1?}", index + 1, started.elapsed());
        }
    }
    store.checkpoint().await.or_raise(failed)?;
    store.close().await;
    let json = serde_json::to_vec_pretty(&generated).or_raise(failed)?;
    fs::write(dir.join("generated.json"), json).or_raise(failed)?;
    eprintln!("silt-bench: {} families of {} deltas written in {:.1?}", plan.families.len(), generated.deltas, started.elapsed());
    Ok(generated)
}

/// A project's clone, or a chat's folder.
struct Clone {
    path: PathBuf,
    project: String,
    head: Option<GitOid>,
}

/// Text to cut lines and files from, and images' base64, so writing
/// gigabytes doesn't take generating each byte of them.
struct Pool {
    text: String,
    images: String,
}

const POOL_BYTES: usize = 4 << 20;

impl Pool {
    fn new(words: &mut Words) -> Self {
        Self { text: words.text(POOL_BYTES), images: words.token(POOL_BYTES) }
    }

    fn cut(&self, words: &mut Words, bytes: usize) -> String {
        Self::cut_from(&self.text, words, bytes)
    }

    /// Base64 of no image in particular: it compresses no better than an
    /// image's would.
    fn image(&self, words: &mut Words, bytes: usize) -> String {
        Self::cut_from(&self.images, words, bytes)
    }

    fn cut_from(pool: &str, words: &mut Words, bytes: usize) -> String {
        let mut text = String::with_capacity(bytes);
        while text.len() < bytes {
            #[expect(clippy::cast_possible_truncation, reason = "an offset into the pool")]
            let from = (words.next() % (POOL_BYTES as u64 / 2)) as usize;
            let take = (bytes - text.len()).min(POOL_BYTES - from);
            text.push_str(&pool[from..from + take]);
        }
        text
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<(), Exn<BenchError>> {
    let output = Command::new("git").args(args).current_dir(dir).output().or_raise(|| BenchError("cannot run git".into()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(fail(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim())))
    }
}

/// A project's clone of `files` files, in one commit, its origin a remote
/// that names the project.
fn clone_for(
    plan: &Plan,
    path: &Path,
    index: usize,
    files: u64,
    pool: &Pool,
    words: &mut Words,
) -> Result<Clone, Exn<BenchError>> {
    let failed = || BenchError(format!("cannot write {}", path.display()));
    for file in 0..files {
        let dir = path.join(format!("src/m{}", file / 50));
        if file % 50 == 0 {
            fs::create_dir_all(&dir).or_raise(failed)?;
        }
        let bytes = plan.file_bytes.at(words.unit()).clamp(16, plan.file_cap);
        fs::write(dir.join(format!("f{file}.rs")), pool.cut(words, usize::try_from(bytes).unwrap_or(16))).or_raise(failed)?;
    }
    git(path, &["init", "-q", "-b", "main"])?;
    git(path, &["config", "gc.auto", "0"])?;
    git(path, &["remote", "add", "origin", &format!("https://example.com/bench/p{index}.git")])?;
    git(path, &["add", "."])?;
    git(path, &["-c", "user.name=bench", "-c", "user.email=bench@example.com", "commit", "-q", "-m", "files"])?;
    let repo = silt_git::Repo::discover(path).or_raise(failed)?;
    let path = silt_os::canonicalize(path).or_raise(failed)?;
    Ok(Clone { path, project: repo.project().or_raise(failed)?, head: repo.head_commit().or_raise(failed)? })
}

/// A checkout of its own for a thread: a clone of `clone`, naming the same
/// project.
fn checkout_of(clone: &Clone, path: &Path) -> Result<Clone, Exn<BenchError>> {
    let failed = || BenchError(format!("cannot clone {}", clone.path.display()));
    fs::create_dir_all(path.parent().expect("in the checkouts dir")).or_raise(failed)?;
    git(Path::new("/"), &["clone", "-q", "--local", &clone.path.to_string_lossy(), &path.to_string_lossy()])?;
    let origin = format!("https://example.com/bench/{}.git", clone.project.rsplit('/').next().unwrap_or("p"));
    git(path, &["remote", "set-url", "origin", &origin])?;
    let path = silt_os::canonicalize(path).or_raise(failed)?;
    Ok(Clone { path, project: clone.project.clone(), head: clone.head })
}

fn id(ids: &mut Words) -> u128 {
    (u128::from(ids.next()) << 64) | u128::from(ids.next())
}

fn uuid(ids: &mut Words) -> String {
    uuid::Uuid::from_u128(id(ids)).to_string()
}

/// One family being written: its deltas applied as they're made, stored in
/// batches, and its snapshot taken where the plan says. Its log is let go
/// of once stored, so a family of gigabytes isn't held whole.
struct Writer<'a> {
    store: &'a Store,
    id: FamilyId,
    family: Family,
    batch: Vec<Delta>,
    /// About how many bytes of text `batch` holds.
    batch_bytes: usize,
    time_ms: i64,
    snapshot_at: Option<u64>,
}

const BATCH: usize = 5_000;
const BATCH_BYTES: usize = 64 << 20;
/// 2026-06-01, when the generated store's first session starts.
const FIRST_MS: i64 = 1_780_272_000_000;

impl Writer<'_> {
    fn push(&mut self, actor: ActorId, thread: ThreadId, author: Author, op: Op) -> Delta {
        let parents = self.family.thread_head(thread);
        self.push_after(actor, thread, author, parents, op)
    }

    fn push_after(&mut self, actor: ActorId, thread: ThreadId, author: Author, parents: Frontier, op: Op) -> Delta {
        self.time_ms += 1_500;
        let delta = self.family.delta(actor, thread, author, self.time_ms, parents, op);
        self.family.apply(delta.clone(), &mut HashMap::new()).expect("a generated delta applies");
        self.batch.push(delta.clone());
        delta
    }

    /// Counts `bytes` of text in what was just pushed.
    fn weigh(&mut self, bytes: usize) {
        self.batch_bytes += bytes;
    }

    async fn settle(&mut self, force: bool) -> Result<(), Exn<BenchError>> {
        let failed = || BenchError("cannot store a generated family".into());
        let due = self.snapshot_at.is_some_and(|at| self.family.log_len() as u64 >= at);
        if force || due || self.batch.len() >= BATCH || self.batch_bytes >= BATCH_BYTES {
            self.store.append_deltas_unindexed(self.id, &std::mem::take(&mut self.batch)).await.or_raise(failed)?;
            self.batch_bytes = 0;
            self.family.note_logged().or_raise(failed)?;
            // Nothing the generator does reads a family's log back.
            self.family.release_log(Box::new(|| unreachable!("the generator never reads a family's log back")));
        }
        if due {
            self.snapshot_at = None;
            let taken = self.family.snapshot().or_raise(failed)?;
            let parts = silt_log::snapshot_cuts(&taken.data);
            let snapshot =
                Snapshot { format: SNAPSHOT_FORMAT, covers: self.family.log_len() as u64, data: taken.data.clone(), parts };
            let states: Vec<&[u8]> = taken.files.iter().map(|file| file.data.as_slice()).collect();
            self.store.put_snapshot_with_states(self.id, &snapshot, &states).await.or_raise(failed)?;
            let reader = self.store.file_states().clone();
            self.family.snapshot_stored(&taken, std::sync::Arc::new(move |hashes| reader.read_many(hashes)));
        }
        Ok(())
    }
}

/// One thread's session as it's written.
struct Session {
    thread: ThreadId,
    actor: ActorId,
    reference: SessionRef,
    cwd: String,
    parent: Option<String>,
    /// The directories its agent makes files in, with their names.
    dirs: Vec<(InodeId, String)>,
    /// The files its agent made or rewrote, and hasn't removed.
    files: Vec<AgentFile>,
    /// Its clone's files it hasn't touched, which it may remove or rewrite
    /// as a build's output is.
    clone: Vec<AgentFile>,
    /// Its clone's files that are no longer where they were.
    gone: Vec<String>,
    made: u64,
    line: u64,
}

struct AgentFile {
    inode: InodeId,
    parent: Parent,
    dir: String,
    name: String,
    length: usize,
    /// Where it was in the clone, if it was one of its files.
    origin: Option<String>,
}

impl AgentFile {
    fn path(&self) -> String {
        if self.dir.is_empty() { self.name.clone() } else { format!("{}/{}", self.dir, self.name) }
    }
}

/// Each file `import` made.
fn imported_files(deltas: &[Delta]) -> Vec<AgentFile> {
    let mut dirs: HashMap<InodeId, String> = HashMap::new();
    let mut files = Vec::new();
    for delta in deltas {
        let Op::Create { kind, parent, name, .. } = &delta.op else { continue };
        let dir = match parent {
            Parent::Dir(dir) => dirs.get(dir).cloned().unwrap_or_default(),
            _ => String::new(),
        };
        let mut file =
            AgentFile { inode: InodeId(delta.span.first()), parent: *parent, dir, name: name.clone(), length: 0, origin: None };
        file.origin = Some(file.path());
        match kind {
            InodeKind::Dir => {
                dirs.insert(file.inode, file.path());
            }
            _ => files.push(file),
        }
    }
    files
}

impl Session {
    fn author(&self, tool: Option<&str>) -> Author {
        Author::Agent {
            agent: self.reference.agent.clone(),
            session: self.reference.id.clone(),
            tool_use_id: tool.map(str::to_owned),
        }
    }
}

/// How many of `total` fall to the `index`th of `count` even shares.
fn even(total: u64, index: u64, count: u64) -> u64 {
    share(total, index + 1, count) - share(total, index, count)
}

#[expect(clippy::too_many_arguments, reason = "the parts of one generated family")]
async fn write_family(
    store: &Store,
    plan: &Plan,
    shape: &FamilyPlan,
    clone: Option<&Clone>,
    checkout: Option<&Clone>,
    pool: &Pool,
    words: &mut Words,
    ids: &mut Words,
) -> Result<GeneratedThread, Exn<BenchError>> {
    let failed = || BenchError("cannot write a generated family".into());
    let family_id = FamilyId(id(ids));
    let mut writer = Writer {
        store,
        id: family_id,
        family: Family::new(),
        batch: Vec::new(),
        batch_bytes: 0,
        time_ms: FIRST_MS + i64::try_from(words.next() % (180 * 86_400_000)).unwrap_or(0),
        snapshot_at: shape.snapshot_covers,
    };
    let root = checkout.or(clone);
    let record = ThreadRecord {
        id: ThreadId(id(ids)),
        family: family_id,
        repo_root: root.map(|clone| clone.path.clone()).unwrap_or_default(),
        repo: clone.map(|clone| clone.project.clone()).unwrap_or_default(),
        created_ms: writer.time_ms,
        owner: String::new(),
    };
    store.create_thread(&record).await.or_raise(failed)?;
    let main = record.id;
    let actor = ActorId(id(ids));
    let files = match (checkout, root.and_then(|clone| clone.head)) {
        (Some(checkout), Some(head)) => silt_git::Repo::discover(&checkout.path)
            .and_then(|repo| repo.files_at(head))
            .or_raise(failed)?
            .into_iter()
            .map(|file| silt_checkout::ImportFile { path: file.path, oid: file.oid, executable: false })
            .collect(),
        _ => Vec::new(),
    };
    // A checkout's files are all in its family from the start, as a new
    // thread's are, so its first scan finds nothing to record.
    let genesis = root
        .and_then(|clone| clone.head)
        .filter(|_| checkout.is_some() || shape.ops.geneses > 0)
        .map(|head| (head, Some("main".to_owned())));
    let imported = silt_checkout::import(&mut writer.family, actor, main, genesis, &files, writer.time_ms).or_raise(failed)?;
    let clone_files = imported_files(&imported);
    writer.batch.extend(imported);

    let cwd = root.map(|clone| clone.path.to_string_lossy().into_owned()).unwrap_or_else(|| "/home/bench/scratch".to_owned());
    let mut sessions = vec![new_session(main, actor, &cwd, ids)];
    sessions[0].clone = clone_files;
    start_session(&mut writer, &sessions[0], words);

    let ops = &shape.ops;
    let turns = ops.user_lines.max(1);
    let forks = shape.threads.saturating_sub(1);
    // Forks come in the first half, each going on in turn with the rest.
    let fork_at: Vec<u64> = (0..forks).map(|fork| (fork + 1) * turns / (2 * (forks + 1))).collect();
    let mut merge_requests_left = ops.merge_requests;
    let mut merges_left = ops.merges;
    let agent_files = ops.files.saturating_sub(files.len() as u64);
    let agent_dirs = ops.dirs.saturating_sub(files_dirs(&files));
    for turn in 0..turns {
        for at in &fork_at {
            if *at == turn {
                let thread = ThreadId(id(ids));
                let fork_record = ThreadRecord { id: thread, created_ms: writer.time_ms, ..record.clone() };
                store.create_thread(&fork_record).await.or_raise(failed)?;
                let actor = ActorId(id(ids));
                writer.push(actor, thread, Author::User, Op::Fork { from: main });
                let session = new_session(thread, actor, &cwd, ids);
                start_session(&mut writer, &session, words);
                sessions.push(session);
            }
        }
        let which = usize::try_from(turn % sessions.len() as u64).unwrap_or(0);
        let session = &mut sessions[which];
        let budget = TurnBudget {
            tool_calls: even(ops.tool_call_lines, turn, turns),
            results: even(ops.tool_result_lines, turn, turns),
            assistant: even(ops.assistant_lines, turn, turns),
            other: even(ops.other_lines, turn, turns),
            marks: even(ops.turn_marks, turn, turns),
            edits: even(ops.text_edits, turn, turns),
            files: even(agent_files, turn, turns),
            dirs: even(agent_dirs, turn, turns),
            contents: even(ops.contents_set, turn, turns),
            moves: even(ops.moves, turn, turns),
            removes: even(ops.removes, turn, turns),
            commits: even(ops.commits, turn, turns),
        };
        write_turn(&mut writer, plan, shape, session, &budget, root, pool, words, ids);
        if which != 0 && merge_requests_left > 0 {
            merge_requests_left -= 1;
            let fork = session.thread;
            let opened = MrOp::Opened { target: main, title: words.sentence(5), summary: words.sentence(30) };
            let mr = writer.push(session.actor, fork, Author::User, Op::Mr(opened)).span.first();
            writer.push(actor, main, Author::User, Op::Mr(MrOp::Approved { mr }));
            let parents: Frontier =
                writer.family.thread_head(main).ids().iter().chain(writer.family.thread_head(fork).ids()).copied().collect();
            writer.push_after(actor, main, Author::User, parents, Op::Merge { from: fork, mr: Some(mr) });
        } else if which != 0 && merges_left > 0 {
            merges_left -= 1;
            let fork = session.thread;
            let parents: Frontier =
                writer.family.thread_head(fork).ids().iter().chain(writer.family.thread_head(main).ids()).copied().collect();
            writer.push_after(session.actor, fork, Author::User, parents, Op::Merge { from: main, mr: None });
        }
        writer.settle(false).await?;
    }
    writer.settle(true).await?;
    if writer.snapshot_at.is_some() {
        writer.snapshot_at = Some(0);
        writer.settle(true).await?;
    }

    let main_session = &sessions[0];
    match checkout {
        Some(checkout) => {
            let moved = main_session.files.iter().filter_map(|file| file.origin.clone().filter(|origin| *origin != file.path()));
            for gone in main_session.gone.iter().cloned().chain(moved) {
                fs::remove_file(checkout.path.join(gone)).or_raise(failed)?;
            }
            for file in &main_session.files {
                let text = file_text(&writer.family, main, file.inode);
                let at = checkout.path.join(file.path());
                fs::create_dir_all(at.parent().expect("in the checkout")).or_raise(failed)?;
                fs::write(at, text).or_raise(failed)?;
            }
            let record = store.add_checkout(main, &checkout.path, actor, false, writer.time_ms).await.or_raise(failed)?;
            let session = SessionRecord {
                agent: main_session.reference.agent.clone(),
                session_id: main_session.reference.id.clone(),
                thread: main,
                checkout_id: CheckoutId(record.id.0),
            };
            store.add_session(&session, writer.time_ms).await.or_raise(failed)?;
            store.session_ended(&session.agent, &session.session_id, writer.time_ms).await.or_raise(failed)?;
        }
        None => {
            let import = ImportRecord {
                agent: silt_agents::claude::AGENT.to_owned(),
                session_id: main_session.reference.id.clone(),
                thread: main,
                family: family_id,
            };
            store.add_import(&import, writer.time_ms).await.or_raise(failed)?;
        }
    }
    Ok(GeneratedThread {
        id: main.to_string(),
        deltas: writer.family.log_len() as u64,
        checkout: checkout.is_some(),
        in_project: matches!(shape.place, Place::Project(_)),
        files: sessions.iter().map(|session| session.made).sum(),
        session: checkout.map(|_| main_session.reference.id.clone()),
    })
}

fn files_dirs(files: &[silt_checkout::ImportFile]) -> u64 {
    let mut dirs: Vec<&str> = files.iter().filter_map(|file| file.path.rsplit_once('/').map(|(dir, _)| dir)).collect();
    dirs.sort_unstable();
    dirs.dedup();
    dirs.len() as u64
}

fn start_session(writer: &mut Writer<'_>, session: &Session, words: &mut Words) {
    let started = ConvOp::SessionStarted {
        session: session.reference.clone(),
        cwd: session.cwd.clone(),
        checkout_root: session.cwd.clone(),
    };
    writer.push(session.actor, session.thread, session.author(None), Op::Conv(started));
    writer.push(session.actor, session.thread, Author::User, Op::Conv(ConvOp::Title(words.sentence(6))));
}

fn new_session(thread: ThreadId, actor: ActorId, cwd: &str, ids: &mut Words) -> Session {
    Session {
        thread,
        actor,
        reference: SessionRef { agent: silt_agents::claude::AGENT.to_owned(), id: uuid(ids) },
        cwd: cwd.to_owned(),
        parent: None,
        dirs: Vec::new(),
        files: Vec::new(),
        clone: Vec::new(),
        gone: Vec::new(),
        made: 0,
        line: 0,
    }
}

fn file_text(family: &Family, thread: ThreadId, inode: InodeId) -> String {
    match family.thread_view(thread).file(inode) {
        Some(silt_log::FileView::Text(text)) => text,
        _ => String::new(),
    }
}

struct TurnBudget {
    tool_calls: u64,
    results: u64,
    assistant: u64,
    other: u64,
    marks: u64,
    edits: u64,
    files: u64,
    dirs: u64,
    contents: u64,
    moves: u64,
    removes: u64,
    commits: u64,
}

/// A prompt, then its tool calls with what they changed and their results,
/// the agent's answer and the rest of what the session file says, with the
/// turn's marks as hooks record them.
#[expect(clippy::too_many_arguments, reason = "the parts of one generated turn")]
fn write_turn(
    writer: &mut Writer<'_>,
    plan: &Plan,
    shape: &FamilyPlan,
    session: &mut Session,
    budget: &TurnBudget,
    root: Option<&Clone>,
    pool: &Pool,
    words: &mut Words,
    ids: &mut Words,
) {
    let size = |kind: Kind, words: &mut Words| -> usize {
        let bytes = match (shape.line_means, kind) {
            (Some(means), kind) => kind.of(&means),
            (None, kind) => kind.dist(&plan.lines).at(words.unit()),
        };
        usize::try_from(bytes.clamp(64, plan.line_cap)).unwrap_or(64)
    };
    let mut marks = budget.marks;
    let mark = |writer: &mut Writer<'_>, session: &Session, turn: TurnMark, marks: &mut u64| {
        if *marks > 0 {
            *marks -= 1;
            let op = ConvOp::Turn { session: session.reference.clone(), mark: turn };
            writer.push(session.actor, session.thread, session.author(None), Op::Conv(op));
        }
    };
    let bytes = size(Kind::User, words);
    native(writer, session, Kind::User, bytes, None, pool, words);
    mark(writer, session, TurnMark::PromptSubmitted, &mut marks);

    let calls = budget.tool_calls.max(budget.results).max(1);
    for call in 0..calls {
        let tool = format!("toolu_{:024x}", ids.next());
        if call < budget.tool_calls {
            let bytes = size(Kind::ToolCall, words);
            native(writer, session, Kind::ToolCall, bytes, Some(&tool), pool, words);
        }
        mark(writer, session, TurnMark::ToolStarted { tool_use_id: tool.clone(), tool: "Edit".into() }, &mut marks);
        for _ in 0..even(budget.dirs, call, calls) {
            new_dir(writer, session, &tool);
        }
        for _ in 0..even(budget.files, call, calls) {
            new_file(writer, session, &tool);
        }
        for _ in 0..even(budget.edits, call, calls) {
            if session.files.is_empty() {
                new_file(writer, session, &tool);
            }
            edit(writer, plan, shape, session, &tool, pool, words);
        }
        for _ in 0..even(budget.contents, call, calls) {
            match pick_any(session, words) {
                Some(Picked::Clone(at)) => {
                    let file = session.clone.swap_remove(at);
                    session.files.push(file);
                    set_empty(writer, session, session.files.len() - 1, &tool);
                }
                Some(Picked::Made(at)) => set_empty(writer, session, at, &tool),
                None => {}
            }
        }
        for _ in 0..even(budget.moves, call, calls) {
            if let Some(at) = pick(session, words) {
                session.made += 1;
                let name = format!("m{}.rs", session.made);
                let file = &mut session.files[at];
                file.name.clone_from(&name);
                let op = Op::Move { inode: file.inode, parent: file.parent, name };
                writer.push(session.actor, session.thread, session.author(Some(&tool)), op);
            }
        }
        for _ in 0..even(budget.removes, call, calls) {
            let file = match pick_any(session, words) {
                Some(Picked::Clone(at)) => session.clone.swap_remove(at),
                Some(Picked::Made(at)) => session.files.swap_remove(at),
                None => continue,
            };
            session.gone.extend(file.origin);
            writer.push(session.actor, session.thread, session.author(Some(&tool)), Op::Delete { inode: file.inode });
        }
        if call < budget.results {
            let bytes = size(Kind::ToolResult, words);
            native(writer, session, Kind::ToolResult, bytes, Some(&tool), pool, words);
        }
        mark(writer, session, TurnMark::ToolFinished { tool_use_id: tool }, &mut marks);
    }
    for _ in 0..budget.other {
        let bytes = size(Kind::Other, words);
        native(writer, session, Kind::Other, bytes, None, pool, words);
    }
    for _ in 0..budget.assistant {
        let bytes = size(Kind::Assistant, words);
        native(writer, session, Kind::Assistant, bytes, None, pool, words);
    }
    if let Some(head) = root.and_then(|clone| clone.head) {
        for _ in 0..budget.commits {
            let op = Op::Git(GitOp::Committed { commit: head, branch: Some("main".into()) });
            writer.push(session.actor, session.thread, session.author(None), op);
        }
    }
    mark(writer, session, TurnMark::Stopped, &mut marks);
    while marks > 0 {
        let tool = format!("toolu_{:024x}", ids.next());
        mark(writer, session, TurnMark::ToolStarted { tool_use_id: tool.clone(), tool: "Read".into() }, &mut marks);
        mark(writer, session, TurnMark::ToolFinished { tool_use_id: tool }, &mut marks);
    }
}

/// One of the session's files, if it has any.
fn pick(session: &Session, words: &mut Words) -> Option<usize> {
    (!session.files.is_empty()).then(|| usize::try_from(words.next() % session.files.len() as u64).unwrap_or(0))
}

enum Picked {
    Made(usize),
    Clone(usize),
}

/// One of the session's files or its clone's untouched ones, if there are
/// any.
fn pick_any(session: &Session, words: &mut Words) -> Option<Picked> {
    let (made, clone) = (session.files.len() as u64, session.clone.len() as u64);
    let at = words.next().checked_rem(made + clone)?;
    let index = |at: u64| usize::try_from(at).unwrap_or(0);
    Some(if at < made { Picked::Made(index(at)) } else { Picked::Clone(index(at - made)) })
}

fn set_empty(writer: &mut Writer<'_>, session: &mut Session, at: usize, tool: &str) {
    session.files[at].length = 0;
    let op = Op::SetContent { inode: session.files[at].inode, content: Content::Empty };
    writer.push(session.actor, session.thread, session.author(Some(tool)), op);
}

fn new_dir(writer: &mut Writer<'_>, session: &mut Session, tool: &str) {
    let name = format!("bench-{}-{}", session.line, session.dirs.len());
    let create =
        Op::Create { kind: InodeKind::Dir, parent: Parent::Root, name: name.clone(), content: Content::Empty, executable: false };
    let delta = writer.push(session.actor, session.thread, session.author(Some(tool)), create);
    session.dirs.push((InodeId(delta.span.first()), name));
}

fn new_file(writer: &mut Writer<'_>, session: &mut Session, tool: &str) {
    if session.dirs.is_empty() {
        new_dir(writer, session, tool);
    }
    session.made += 1;
    let dir = usize::try_from(session.made % session.dirs.len() as u64).unwrap_or(0);
    let name = format!("f{}.rs", session.made);
    let create = Op::Create {
        kind: InodeKind::File,
        parent: Parent::Dir(session.dirs[dir].0),
        name: name.clone(),
        content: Content::Empty,
        executable: false,
    };
    let delta = writer.push(session.actor, session.thread, session.author(Some(tool)), create);
    let (parent, dir) = (Parent::Dir(session.dirs[dir].0), session.dirs[dir].1.clone());
    session.files.push(AgentFile { inode: InodeId(delta.span.first()), parent, dir, name, length: 0, origin: None });
}

fn edit(
    writer: &mut Writer<'_>,
    plan: &Plan,
    shape: &FamilyPlan,
    session: &mut Session,
    tool: &str,
    pool: &Pool,
    words: &mut Words,
) {
    let Some(at) = pick(session, words) else { return };
    #[expect(clippy::cast_precision_loss, reason = "a share of bytes")]
    let deleting =
        words.unit() < shape.ops.deleted_chars as f64 / (shape.ops.deleted_chars + shape.ops.inserted_bytes).max(1) as f64;
    let file = &mut session.files[at];
    let op = if deleting && file.length > 0 {
        let len = file.length.min(usize::try_from(words.next() % 400 + 1).unwrap_or(1));
        file.length -= len;
        TextOp::Delete { pos: file.length, len }
    } else {
        let bytes = shape.inserted_mean.unwrap_or_else(|| plan.inserted_per_edit.at(words.unit()));
        let content = pool.cut(words, usize::try_from(bytes.clamp(1, 64 << 10)).unwrap_or(1));
        writer.weigh(content.len());
        let pos = file.length;
        file.length += content.len();
        TextOp::Insert { pos, content }
    };
    let inode = file.inode;
    writer.push(session.actor, session.thread, session.author(Some(tool)), Op::Text { inode, op });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    User,
    Assistant,
    ToolCall,
    ToolResult,
    Other,
}

impl Kind {
    fn of(self, means: &LineBytes) -> u64 {
        match self {
            Self::User => means.user,
            Self::Assistant => means.assistant,
            Self::ToolCall => means.tool_call,
            Self::ToolResult => means.tool_result,
            Self::Other => means.other,
        }
    }

    fn dist(self, lines: &LineSizes) -> &Dist {
        match self {
            Self::User => &lines.user,
            Self::Assistant => &lines.assistant,
            Self::ToolCall => &lines.tool_call,
            Self::ToolResult => &lines.tool_result,
            Self::Other => &lines.other,
        }
    }
}

const IMAGE_ABOVE: usize = 8 << 10;
const RESULT_TEXT: usize = 4 << 10;

/// A line of the session's file as Claude Code writes it, about `bytes`
/// long.
fn native(
    writer: &mut Writer<'_>,
    session: &mut Session,
    kind: Kind,
    bytes: usize,
    tool: Option<&str>,
    pool: &Pool,
    words: &mut Words,
) {
    session.line += 1;
    let uuid = format!("00000000-0000-4000-8000-{:012x}", session.line);
    let mut line = json!({
        "parentUuid": session.parent,
        "isSidechain": false,
        "uuid": uuid,
        "timestamp": silt_agents::time::format_timestamp(writer.time_ms),
        "userType": "external",
        "cwd": session.cwd,
        "sessionId": session.reference.id,
        "version": "2.1.0",
        "gitBranch": "main",
    });
    let body = bytes.saturating_sub(line.to_string().len() + 120).max(8);
    // A long tool result is mostly a screenshot: the real store's search
    // holds a fortieth of its tool results' bytes.
    let (text, image) = match kind {
        Kind::ToolResult if body > IMAGE_ABOVE => (pool.cut(words, RESULT_TEXT), Some(pool.image(words, body - RESULT_TEXT))),
        _ => (pool.cut(words, body), None),
    };
    let result = match image {
        Some(data) => json!([
            { "type": "text", "text": text },
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": data } },
        ]),
        None => json!(text),
    };
    let tool = tool.unwrap_or("toolu_0");
    let fields = match kind {
        Kind::User => json!({ "type": "user", "message": { "role": "user", "content": text } }),
        Kind::Assistant => json!({
            "type": "assistant",
            "message": { "role": "assistant", "model": "claude-opus-4", "content": [{ "type": "text", "text": text }] },
        }),
        Kind::ToolCall => json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "model": "claude-opus-4",
                "content": [{ "type": "tool_use", "id": tool, "name": "Edit", "input": { "file_path": "src/lib.rs", "new_string": text } }],
            },
        }),
        Kind::ToolResult => json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": tool, "content": result }] },
        }),
        Kind::Other => json!({ "type": "attachment", "attachment": { "type": "hook_success", "stdout": text, "exitCode": 0 } }),
    };
    if let (serde_json::Value::Object(line), serde_json::Value::Object(fields)) = (&mut line, fields) {
        line.extend(fields);
    }
    session.parent = Some(uuid);
    let op = ConvOp::Native { session: session.reference.clone(), file: SessionFile::Main, line: line.to_string() };
    writer.push(session.actor, session.thread, session.author(None), Op::Conv(op));
    writer.weigh(bytes);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn heavy_desktop() -> Profile {
        serde_json::from_str(include_str!("../profiles/heavy-desktop.json")).expect("the committed profile reads")
    }

    /// A plan small enough for a test to write in a second or two.
    pub(crate) fn tiny(profile: &Profile) -> Plan {
        let factors = Factors { counts: 0.02, deltas: 0.05, heaviest: 0.002, line_cap: 2 << 10, clone_files: 20, file_cap: 256 };
        Plan::with(profile, factors)
    }

    #[test]
    fn the_same_profile_and_scale_plan_the_same_store() {
        let profile = heavy_desktop();
        assert_eq!(Plan::new(&profile, Scale::Ci), Plan::new(&profile, Scale::Ci));
    }

    #[test]
    fn the_ci_scale_is_smaller_and_keeps_the_heaviest_family_heavy() {
        let profile = heavy_desktop();
        let (ci, full) = (Plan::new(&profile, Scale::Ci), Plan::new(&profile, Scale::Full));
        assert!(ci.deltas() * 3 < full.deltas(), "{} deltas at ci, {} in full", ci.deltas(), full.deltas());
        assert!(ci.threads() < full.threads());
        assert!(ci.families.len() < full.families.len());
        let heaviest = profile.heaviest.by_deltas[0].deltas;
        assert!(full.families[0].ops.total().abs_diff(heaviest) < heaviest / 50, "the full scale is the profile as it is");
        assert!(ci.families[0].ops.total() >= 50_000, "the heaviest family stays heavy enough to load slowly");
        assert!(ci.families[0].checkout, "the heaviest family has a checkout");
        assert!(ci.line_cap < full.line_cap && ci.projects.iter().all(|project| project.files <= 10_000));
    }

    #[test]
    fn a_plan_keeps_the_profiles_places_and_counts() {
        let profile = heavy_desktop();
        let full = Plan::new(&profile, Scale::Full);
        assert_eq!(full.families.len() as u64, profile.counts.families);
        assert_eq!(full.projects.len() as u64, profile.counts.projects);
        let nowhere = full.families.iter().filter(|family| family.place == Place::Nowhere).count() as u64;
        assert!(nowhere.abs_diff(profile.counts.threads_without_project) <= 2, "{nowhere} families of no project");
        assert_eq!(full.chats as u64, profile.counts.chats);
        let forks: u64 = full.families.iter().map(|family| family.threads - 1).sum();
        assert_eq!(forks, profile.counts.forks);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_is_written_the_same_every_time() {
        let profile = heavy_desktop();
        let plan = tiny(&profile);
        let (first, second) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("tempdir"));
        let one = build(&plan, first.path()).await.expect("builds");
        let two = build(&plan, second.path()).await.expect("builds again");
        assert_eq!(serde_json::to_value(&one).expect("json"), serde_json::to_value(&two).expect("json"));
        assert_eq!(one.threads.len(), plan.families.len());
        // Snapshots hold where the store is, so they're left out.
        let shape = |dir: &Path| {
            let profile = crate::profile::profile(&dir.join(DATA)).expect("profiles");
            let heaviest: Vec<(u64, Ops)> = profile.heaviest.distinct().iter().map(|shape| (shape.deltas, shape.ops)).collect();
            (profile.counts, profile.families.deltas, profile.families.mix, profile.lines, heaviest)
        };
        assert_eq!(shape(first.path()), shape(second.path()));
    }
}
