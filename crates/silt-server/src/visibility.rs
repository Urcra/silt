//! Who sees what (ADR 0010, ADR 0013, ADR 0172). Visibility is per thread:
//! the thread's own setting, else its source's for a fork, else its
//! project's, else the org's default. A server is one org, so `org` means
//! everyone on it; only the owner sees a private thread, and a chat or a
//! person's memory belongs to no project anyone else sees.
//! A delta of a hidden thread still reaches a user when a thread they see
//! builds on it (a pull or a merge) or when it is offered to such a thread
//! in a merge request, since that is how private work gets shared.

use std::collections::{HashMap, HashSet};

use silt_crdt::VersionVector;
use silt_log::{MrOp, Op};
use silt_proto::Visibility;
use silt_sync::Room;
use silt_types::{Frontier, ThreadId};
use sqlx::sqlite::SqlitePool;

use crate::{UserId, id_from};

struct ThreadRow {
    owner: UserId,
    family: u128,
    setting: Option<Visibility>,
    forked_from: Option<ThreadId>,
    repo: String,
}

/// What one user can see.
#[derive(Debug, Default)]
pub(crate) struct Viewer {
    /// Unique to this snapshot, for caching what is worked out from it.
    serial: u64,
    threads: HashSet<ThreadId>,
    /// Families with at least one visible thread.
    families: HashSet<u128>,
    /// Families this user started.
    owned: HashSet<u128>,
    known_threads: HashSet<ThreadId>,
}

/// What one user's visibility is decided from.
#[derive(Default)]
struct Facts {
    /// Each project's own setting.
    projects: HashMap<String, Option<Visibility>>,
    /// Each multi-repo project's members' projects (ADR 0225).
    members: HashMap<String, Vec<String>>,
    /// The org's default, for a project without its own.
    default: Option<Visibility>,
    /// Threads that aren't deleted.
    threads: HashMap<ThreadId, ThreadRow>,
    /// Families the user started.
    owned: HashSet<u128>,
    /// Every thread, deleted ones too.
    known_threads: HashSet<ThreadId>,
}

fn level(text: Option<String>) -> Option<Visibility> {
    text.and_then(|text| text.parse().ok())
}

impl Facts {
    /// `forks` maps each fork to its source.
    async fn load(db: &SqlitePool, user: UserId, forks: &HashMap<ThreadId, ThreadId>) -> Result<Self, sqlx::Error> {
        let projects: HashMap<String, Option<Visibility>> = sqlx::query!("SELECT repo, visibility FROM projects")
            .fetch_all(db)
            .await?
            .into_iter()
            .map(|row| (row.repo, level(row.visibility)))
            .collect();
        let mut members: HashMap<String, Vec<String>> = HashMap::new();
        for row in sqlx::query!("SELECT project, source FROM project_members").fetch_all(db).await? {
            members.entry(row.project).or_default().push(row.source);
        }
        let default = Some(crate::orgs::settings(db).await?.default_visibility);
        let threads: HashMap<ThreadId, ThreadRow> = sqlx::query!(
            r#"SELECT id, family_id, owner_id AS "owner_id: UserId", visibility, repo FROM threads WHERE deleted_ms IS NULL"#
        )
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|row| {
            let id = ThreadId(id_from(&row.id));
            let thread = ThreadRow {
                owner: row.owner_id,
                family: id_from(&row.family_id),
                setting: level(row.visibility),
                forked_from: forks.get(&id).copied(),
                repo: row.repo,
            };
            (id, thread)
        })
        .collect();
        let owned = sqlx::query_scalar!("SELECT id FROM families WHERE owner_id = ?", user)
            .fetch_all(db)
            .await?
            .iter()
            .map(|id| id_from(id))
            .collect();
        let known_threads =
            sqlx::query_scalar!("SELECT id FROM threads").fetch_all(db).await?.iter().map(|id| ThreadId(id_from(id))).collect();
        Ok(Self { projects, members, default, threads, owned, known_threads })
    }

    /// The visibility the thread takes, following forks to their source and
    /// then the project and the org's default.
    fn effective(&self, mut thread: ThreadId) -> Visibility {
        let project =
            |repo: &str| self.projects.get(repo).cloned().flatten().or_else(|| self.default.clone()).unwrap_or(Visibility::Org);
        let fallback = |repo: &str| {
            if silt_types::is_personal(repo) {
                return Visibility::Private;
            }
            // Its threads hold every member's files, so they're seen only
            // where every member is (ADR 0225).
            let members = self.members.get(repo).map(Vec::as_slice).unwrap_or_default();
            if members.iter().any(|member| project(member) == Visibility::Private) {
                return Visibility::Private;
            }
            project(repo)
        };
        // Fork chains are short and acyclic, but stay safe against bad data.
        for _ in 0..64 {
            let Some(row) = self.threads.get(&thread) else {
                break;
            };
            if let Some(setting) = &row.setting {
                return setting.clone();
            }
            match row.forked_from {
                Some(source) if self.threads.contains_key(&source) => thread = source,
                _ => return fallback(&row.repo),
            }
        }
        Visibility::Private
    }

    /// Owners see their threads; everyone else, those of the org's projects
    /// that aren't private. A chat or memory stays its owner's, whatever
    /// it says (ADR 0059).
    fn sees(&self, user: UserId, thread: ThreadId, row: &ThreadRow) -> bool {
        row.owner == user || (!silt_types::is_personal(&row.repo) && self.effective(thread) == Visibility::Org)
    }
}

/// The threads whose visibility isn't private, whoever asks: what may be
/// named outside Silt, as on a pull request (ADR 0042).
pub(crate) async fn not_private(db: &SqlitePool, forks: &HashMap<ThreadId, ThreadId>) -> Result<HashSet<ThreadId>, sqlx::Error> {
    let facts = Facts::load(db, UserId(0), forks).await?;
    Ok(facts.threads.keys().filter(|thread| facts.effective(**thread) != Visibility::Private).copied().collect())
}

/// The view of whoever may read every delta of a family. They skipped
/// nothing, so a thread added to it, such as a fork made elsewhere, gives
/// them nothing to read again (#766). Hashed apart from any partial view,
/// so becoming able to read it all still changes theirs.
fn whole_view() -> u64 {
    let hash = blake3::Hasher::new_derive_key("silt view: reads the whole family").finalize();
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"))
}

fn view_hash(threads: impl Iterator<Item = ThreadId>, shared: impl Iterator<Item = silt_types::DeltaId>) -> u64 {
    let mut hasher = blake3::Hasher::new();
    for thread in threads {
        hasher.update(&thread.0.to_be_bytes());
    }
    for id in shared {
        hasher.update(&id.actor.0.to_be_bytes());
        hasher.update(&id.lamport.0.to_be_bytes());
    }
    u64::from_le_bytes(hasher.finalize().as_bytes()[..8].try_into().expect("8 bytes"))
}

impl Viewer {
    /// `forks` maps each fork to its source.
    pub(crate) async fn load(
        db: &SqlitePool,
        user: UserId,
        forks: &HashMap<ThreadId, ThreadId>,
        serial: u64,
    ) -> Result<Self, sqlx::Error> {
        Ok(Self::decide(user, Facts::load(db, user, forks).await?, serial))
    }

    fn decide(user: UserId, facts: Facts, serial: u64) -> Self {
        let (threads, families) =
            facts.threads.iter().filter(|(id, row)| facts.sees(user, **id, row)).map(|(id, row)| (*id, row.family)).unzip();
        // Deleted threads are known too: an unknown thread counts as its
        // family owner's, which would hand them someone's deleted private
        // thread.
        Self { serial, threads, families, owned: facts.owned, known_threads: facts.known_threads }
    }

    pub(crate) fn serial(&self) -> u64 {
        self.serial
    }

    pub(crate) fn sees_thread(&self, thread: ThreadId) -> bool {
        self.threads.contains(&thread)
    }

    pub(crate) fn visible_threads(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.threads.iter().copied()
    }

    pub(crate) fn sees_family(&self, family: u128) -> bool {
        self.families.contains(&family) || self.owned.contains(&family)
    }

    /// Whether the delta's own thread is visible. Threads the server hasn't
    /// been told about yet count as their family owner's.
    fn sees_thread_in(&self, family: u128, thread: ThreadId) -> bool {
        self.sees_thread(thread) || (!self.known_threads.contains(&thread) && self.owned.contains(&family))
    }

    /// Whether this user may read every delta of a family whose deltas are
    /// of `threads`: they see each.
    pub(crate) fn reads_whole(&self, family: u128, mut threads: impl Iterator<Item = ThreadId>) -> bool {
        threads.all(|thread| self.sees_thread_in(family, thread))
    }

    /// [`Self::view_of`] for a user who [reads the whole](Self::reads_whole)
    /// family.
    pub(crate) fn whole_view(&self) -> u64 {
        whole_view()
    }

    /// A fingerprint of what this user sees in a family: the visible threads
    /// and the hidden deltas shared with them. It changes when something
    /// becomes readable that a client may have skipped, so the client then
    /// reads the family again from the start.
    pub(crate) fn view_of(&self, family: u128, room: &Room) -> u64 {
        if self.reads_whole(family, room.deltas().iter().map(|delta| delta.thread)) {
            return whole_view();
        }
        let readable = self.readable(family, room);
        let mut threads: Vec<ThreadId> = Vec::new();
        let mut shared = Vec::new();
        for (delta, readable) in room.deltas().iter().zip(readable) {
            if self.sees_thread_in(family, delta.thread) {
                threads.push(delta.thread);
            } else if readable {
                shared.push(delta.span.first());
            }
        }
        threads.sort();
        threads.dedup();
        view_hash(threads.into_iter(), shared.into_iter())
    }

    /// Every id of `room` this user may read: their threads' deltas and what
    /// those build on.
    pub(crate) fn readable_history(&self, family: u128, room: &Room) -> VersionVector {
        let readable = self.readable(family, room);
        let tips: Frontier =
            room.deltas().iter().zip(readable).filter(|(_, readable)| *readable).map(|(delta, _)| delta.span.last()).collect();
        room.graph().version_vector(&tips)
    }

    /// Positions in `room` of the deltas this user may read.
    pub(crate) fn readable(&self, family: u128, room: &Room) -> Vec<bool> {
        let deltas = room.deltas();
        if deltas.iter().all(|delta| self.sees_thread_in(family, delta.thread)) {
            return vec![true; deltas.len()];
        }
        let mut shared: Vec<_> = deltas
            .iter()
            .filter(|delta| match &delta.op {
                Op::Mr(MrOp::Opened { target, .. }) => self.sees_thread(*target),
                _ => self.sees_thread_in(family, delta.thread),
            })
            .map(|delta| delta.span.last())
            .collect();
        shared.sort();
        shared.dedup();
        let reachable = room.graph().version_vector(&shared.into_iter().collect::<Frontier>());
        deltas.iter().map(|delta| self.sees_thread_in(family, delta.thread) || reachable.contains(delta.span.first())).collect()
    }

    #[cfg(test)]
    pub(crate) fn seeing(threads: impl IntoIterator<Item = ThreadId>) -> Self {
        Self { threads: threads.into_iter().collect(), ..Self::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: UserId = UserId(1);
    const OTHER: UserId = UserId(2);

    fn thread(owner: UserId, repo: &str, setting: Option<Visibility>, forked_from: Option<ThreadId>) -> ThreadRow {
        ThreadRow { owner, family: 7, setting, forked_from, repo: repo.to_owned() }
    }

    fn facts(threads: Vec<(u128, ThreadRow)>) -> Facts {
        Facts {
            projects: HashMap::from([("org/repo".to_owned(), None), ("org/secret".to_owned(), Some(Visibility::Private))]),
            default: Some(Visibility::Org),
            threads: threads.into_iter().map(|(id, row)| (ThreadId(id), row)).collect(),
            ..Facts::default()
        }
    }

    fn sees(facts: Facts, id: u128) -> bool {
        Viewer::decide(ME, facts, 0).sees_thread(ThreadId(id))
    }

    #[test]
    fn everyone_on_the_server_sees_threads_their_project_does_not_hide() {
        assert!(sees(facts(vec![(1, thread(OTHER, "org/repo", None, None))]), 1));
        assert!(sees(facts(vec![(1, thread(OTHER, "unknown/repo", None, None))]), 1), "the org's default");
        assert!(!sees(facts(vec![(1, thread(OTHER, "org/secret", None, None))]), 1));
    }

    #[test]
    fn the_org_s_default_applies_to_projects_without_a_setting() {
        let private = Facts { default: Some(Visibility::Private), ..facts(vec![(1, thread(OTHER, "org/repo", None, None))]) };
        assert!(!sees(private, 1));
    }

    #[test]
    fn owners_always_see_their_threads() {
        assert!(sees(facts(vec![(1, thread(ME, "org/secret", Some(Visibility::Private), None))]), 1));
        assert!(sees(facts(vec![(1, thread(ME, "unknown/repo", None, None))]), 1));
    }

    #[test]
    fn chats_and_memory_stay_their_owner_s() {
        let chat = thread(OTHER, silt_types::CHATS, Some(Visibility::Org), None);
        assert!(!sees(facts(vec![(1, chat)]), 1));
    }

    #[test]
    fn forks_take_their_source_s_setting_unless_they_have_one() {
        let source = thread(OTHER, "org/repo", Some(Visibility::Private), None);
        let fork = thread(OTHER, "org/repo", None, Some(ThreadId(1)));
        let shown = thread(OTHER, "org/repo", Some(Visibility::Org), Some(ThreadId(1)));
        let viewer = Viewer::decide(ME, facts(vec![(1, source), (2, fork), (3, shown)]), 0);
        assert!(!viewer.sees_thread(ThreadId(2)));
        assert!(viewer.sees_thread(ThreadId(3)));
    }

    #[test]
    fn a_fork_cycle_hides_the_thread() {
        let one = thread(OTHER, "org/repo", None, Some(ThreadId(2)));
        let two = thread(OTHER, "org/repo", None, Some(ThreadId(1)));
        assert!(!sees(facts(vec![(1, one), (2, two)]), 1));
    }

    /// A room of the family holding a file made on `THREAD` and a fork of it.
    fn forked_room() -> Room {
        use silt_crdt::{InodeKind, Parent};
        use silt_log::{Author, Content, Family};
        let mut family = Family::new();
        let mut write = |thread: u128, parents: Frontier, op: Op| {
            let delta = family.delta(silt_types::ActorId(1), ThreadId(thread), Author::User, 0, parents, op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            delta
        };
        let file = Op::Create {
            kind: InodeKind::File,
            parent: Parent::Root,
            name: "a.rs".into(),
            content: Content::Empty,
            executable: false,
        };
        let made = write(1, Frontier::root(), file);
        let forked = write(2, Frontier::single(made.span.last()), Op::Fork { from: ThreadId(1) });
        let mut room = Room::new(1);
        room.push(vec![made]).expect("pushes");
        room.push(vec![forked]).expect("pushes");
        room
    }

    #[test]
    fn a_family_read_whole_has_one_view_whatever_threads_join_it() {
        let room = forked_room();
        let both = Viewer::seeing([ThreadId(1), ThreadId(2)]);
        assert_eq!(both.view_of(7, &room), both.whole_view());
        assert!(both.reads_whole(7, room.deltas().iter().map(|delta| delta.thread)));
    }

    #[test]
    fn reading_part_of_a_family_or_all_of_it_changes_the_view() {
        let room = forked_room();
        let whole = Viewer::seeing([ThreadId(1), ThreadId(2)]).view_of(7, &room);
        // The fork hidden, as a private one, or the source's taken away.
        let part = Viewer::seeing([ThreadId(1)]).view_of(7, &room);
        assert_ne!(part, whole, "access taken away, and given");
        let nothing = Viewer::seeing([]).view_of(7, &room);
        assert_eq!(nothing, view_hash(std::iter::empty(), std::iter::empty()));
        assert_ne!(nothing, whole, "seeing none of it is not reading it whole");
    }
}
