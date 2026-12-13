use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

use silt_types::{ActorId, DeltaId, Lamport};

use crate::VersionVector;

mod move_log;

use move_log::MoveLog;

/// A file or directory, named by the delta that created it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct InodeId(pub DeltaId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InodeKind {
    Dir,
    File,
    Symlink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Parent {
    Root,
    Trash,
    Dir(InodeId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TreeOp {
    Create { kind: InodeKind, parent: Parent, name: String },
    Move { inode: InodeId, parent: Parent, name: String },
    Delete { inode: InodeId },
}

/// One tree operation. A `Create` makes the inode `InodeId(id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEvent {
    pub id: DeltaId,
    pub op: TreeOp,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TreeError {
    #[error("inode {0:?} does not exist")]
    UnknownInode(InodeId),
    #[error("name {0:?} is not a valid file name")]
    InvalidName(String),
}

/// Total order on operations that agrees with causality: a later operation
/// always has a higher lamport, and the actor breaks ties between concurrent
/// ones. Last-writer-wins registers use it as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Stamp(Lamport, ActorId);

impl From<DeltaId> for Stamp {
    fn from(id: DeltaId) -> Self {
        Self(id.lamport, id.actor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Placement {
    parent: Parent,
    name: String,
    placed_by: Stamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LogEntry {
    stamp: Stamp,
    inode: InodeId,
    target: Placement,
    previous: Option<Placement>,
}

impl LogEntry {
    fn id(&self) -> DeltaId {
        DeltaId::new(self.stamp.1, self.stamp.0)
    }
}

/// A [`Placement`] as encoded, its name borrowed: what checking an encoding
/// needs, without allocating a name for each.
#[derive(Deserialize)]
struct PlacementRef<'a> {
    parent: Parent,
    #[serde(borrow)]
    _name: &'a str,
    _placed_by: Stamp,
}

/// A [`LogEntry`] as encoded, decoded without allocating, to check one and
/// find where the next starts.
#[derive(Deserialize)]
struct LogEntryRef<'a> {
    stamp: Stamp,
    inode: InodeId,
    #[serde(borrow)]
    target: PlacementRef<'a>,
    #[serde(borrow)]
    _previous: Option<PlacementRef<'a>>,
}

/// A map's encoding gone past without keeping it, to find what follows.
struct Passed<K, V>(std::marker::PhantomData<(K, V)>);

impl<'de, K: Deserialize<'de>, V: Deserialize<'de>> Deserialize<'de> for Passed<K, V> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visit<K, V>(std::marker::PhantomData<(K, V)>);
        impl<'de, K: Deserialize<'de>, V: Deserialize<'de>> serde::de::Visitor<'de> for Visit<K, V> {
            type Value = Passed<K, V>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a map")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<K, V>()?.is_some() {}
                Ok(Passed(std::marker::PhantomData))
            }
        }
        deserializer.deserialize_map(Visit(std::marker::PhantomData))
    }
}

/// The replicated directory structure of a worktree.
///
/// Uses the move operation of Kleppmann et al., "A highly-available move
/// operation for replicated trees": operations are applied in stamp order,
/// undoing and redoing later ones when an earlier one arrives late, and a move
/// that would put a directory inside itself is skipped. Deleting is a move to
/// the trash, so a concurrent edit or move never loses an inode.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileTree {
    kinds: HashMap<InodeId, InodeKind>,
    placements: HashMap<InodeId, Placement>,
    log: MoveLog,
}

impl FileTree {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many inodes were ever created, live or trashed.
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    pub fn kind(&self, inode: InodeId) -> Option<InodeKind> {
        self.kinds.get(&inode).copied()
    }

    /// Every inode ever created, live or trashed, in id order.
    pub fn inodes(&self) -> Vec<InodeId> {
        let mut inodes: Vec<InodeId> = self.kinds.keys().copied().collect();
        inodes.sort();
        inodes
    }

    /// Whether the inode is reachable from the root rather than the trash.
    pub fn is_live(&self, inode: InodeId) -> bool {
        let mut current = inode;
        for _ in 0..=self.placements.len() {
            match self.placements.get(&current).map(|placement| placement.parent) {
                Some(Parent::Root) => return true,
                Some(Parent::Dir(parent)) => current = parent,
                Some(Parent::Trash) | None => return false,
            }
        }
        false
    }

    /// Checks that `event` would apply, without applying it.
    pub fn check(&self, event: &TreeEvent) -> Result<(), TreeError> {
        match &event.op {
            TreeOp::Create { name, .. } => {
                if !is_valid_name(name) {
                    return Err(TreeError::InvalidName(name.clone()));
                }
            }
            TreeOp::Move { inode, parent, name } => {
                if !self.kinds.contains_key(inode) {
                    return Err(TreeError::UnknownInode(*inode));
                }
                if *parent != Parent::Trash && !is_valid_name(name) {
                    return Err(TreeError::InvalidName(name.clone()));
                }
            }
            TreeOp::Delete { inode } => {
                if !self.kinds.contains_key(inode) {
                    return Err(TreeError::UnknownInode(*inode));
                }
            }
        }
        Ok(())
    }

    pub fn apply(&mut self, event: &TreeEvent) -> Result<(), TreeError> {
        let stamp = Stamp::from(event.id);
        if self.log.contains(stamp) {
            return Ok(());
        }
        let (inode, parent, name) = match &event.op {
            TreeOp::Create { kind, parent, name } => {
                if !is_valid_name(name) {
                    return Err(TreeError::InvalidName(name.clone()));
                }
                let inode = InodeId(event.id);
                self.kinds.insert(inode, *kind);
                (inode, *parent, name.clone())
            }
            TreeOp::Move { inode, parent, name } => (*inode, *parent, name.clone()),
            TreeOp::Delete { inode } => {
                let name = self.placements.get(inode).map(|placement| placement.name.clone()).unwrap_or_default();
                (*inode, Parent::Trash, name)
            }
        };
        if !self.kinds.contains_key(&inode) {
            return Err(TreeError::UnknownInode(inode));
        }
        if parent != Parent::Trash && !is_valid_name(&name) {
            return Err(TreeError::InvalidName(name));
        }
        let target = Placement { parent, name, placed_by: stamp };
        self.apply_in_order(stamp, inode, target);
        Ok(())
    }

    /// The tree as of the version containing exactly the ids for which
    /// `contains` holds, to read its paths and kinds: the move log
    /// replayed without later operations. It is a view, with no log of
    /// its own, so it's read, not applied to.
    ///
    /// The operations before the first left out are this tree's own, so
    /// only those after it are undone and done again: a version near the
    /// head, as most diffs are, replays a few of a long family's hundreds
    /// of thousands (#667).
    pub fn at(&self, contains: impl Fn(DeltaId) -> bool) -> FileTree {
        let kinds: HashMap<InodeId, InodeKind> =
            self.kinds.iter().filter(|(inode, _)| contains(inode.0)).map(|(inode, kind)| (*inode, *kind)).collect();
        // What it moves and where are in the version too, as they are
        // whenever a delta's parents are; a peer's deltas may not be.
        let own = |entry: &LogEntry| {
            contains(entry.id())
                && kinds.contains_key(&entry.inode)
                && match entry.target.parent {
                    Parent::Dir(parent) => kinds.contains_key(&parent),
                    Parent::Root | Parent::Trash => true,
                }
        };
        let mut tail: Vec<LogEntry> = Vec::new();
        self.log.for_each(|entry| {
            if !tail.is_empty() || !own(entry) {
                tail.push(entry.clone());
            }
        });
        let mut tree = FileTree { kinds, placements: self.placements.clone(), log: MoveLog::default() };
        for entry in tail.iter().rev() {
            tree.undo(entry);
        }
        for entry in &tail {
            if contains(entry.id()) && tree.kinds.contains_key(&entry.inode) && tree.allowed(entry.inode, &entry.target) {
                tree.placements.insert(entry.inode, entry.target.clone());
            }
        }
        tree
    }

    /// The paths of [`Self::at`] the version `version` holds, as
    /// `self.at(|id| version.contains(id)).paths()`, without copying the
    /// tree. A version holds each actor's deltas up to a lamport, so what
    /// it leaves out of the log starts no earlier than the move log says
    /// (`first_left_out`), and only the entries from there are read; what
    /// replaying them changes is kept beside the tree's own placements. A
    /// long family's tree holds every inode it ever made: copying it, and
    /// reading its whole log, was most of a merge request's view (#700).
    pub fn paths_at(&self, version: &VersionVector) -> BTreeMap<String, InodeId> {
        let Some(from) = self.log.first_left_out(|actor| version.get(actor)) else {
            return self.paths();
        };
        let held = |id: DeltaId| version.contains(id);
        let kind = |inode: InodeId| held(inode.0).then(|| self.kinds.get(&inode).copied()).flatten();
        let own = |entry: &LogEntry| {
            held(entry.id())
                && kind(entry.inode).is_some()
                && match entry.target.parent {
                    Parent::Dir(parent) => kind(parent).is_some(),
                    Parent::Root | Parent::Trash => true,
                }
        };
        let mut tail: Vec<LogEntry> = Vec::new();
        self.log.for_each_from(from, |entry| {
            if !tail.is_empty() || !own(entry) {
                tail.push(entry.clone());
            }
        });
        let mut view = Overlay { base: &self.placements, changed: HashMap::new() };
        for entry in tail.iter().rev() {
            view.changed.insert(entry.inode, entry.previous.clone());
        }
        for entry in &tail {
            if held(entry.id()) && kind(entry.inode).is_some() && view.allowed(entry.inode, &entry.target, kind) {
                view.changed.insert(entry.inode, Some(entry.target.clone()));
            }
        }
        let placements =
            view.base.iter().filter(|(inode, _)| !view.changed.contains_key(inode)).chain(
                view.changed.iter().filter_map(|(inode, placement)| placement.as_ref().map(|placement| (inode, placement))),
            );
        let mut paths = BTreeMap::new();
        self.collect_from(placements, Parent::Root, "", &mut paths);
        paths
    }

    /// [`Self::at`] by replaying the whole log, as it was done before.
    #[cfg(test)]
    fn at_by_replay(&self, contains: impl Fn(DeltaId) -> bool) -> FileTree {
        let mut tree = FileTree {
            kinds: self.kinds.iter().filter(|(inode, _)| contains(inode.0)).map(|(inode, kind)| (*inode, *kind)).collect(),
            placements: HashMap::new(),
            log: MoveLog::default(),
        };
        self.log.for_each(|entry| {
            if contains(entry.id()) && tree.kinds.contains_key(&entry.inode) && tree.allowed(entry.inode, &entry.target) {
                tree.placements.insert(entry.inode, entry.target.clone());
            }
        });
        tree
    }

    /// The tree as [`Self::encode`] encodes it, its move log left encoded
    /// (ADR 0188).
    pub fn decode(bytes: &[u8]) -> Result<Self, postcard::Error> {
        let (_, placed) = postcard::take_from_bytes::<Passed<InodeId, InodeKind>>(bytes)?;
        let kinds = || postcard::take_from_bytes::<Kinds>(bytes).map(|(kinds, _)| kinds);
        let placements = || postcard::take_from_bytes::<Placements>(placed).map(|(placements, _)| placements);
        let log = || {
            let (_, logged) = postcard::take_from_bytes::<Passed<InodeId, PlacementRef<'_>>>(placed)?;
            let (len, sealed) = postcard::take_from_bytes::<usize>(logged)?;
            MoveLog::from_sealed(sealed, len)
        };
        let (kinds, placements, log) = decode_apart(kinds, placements, log);
        Ok(Self { kinds: kinds?, placements: placements?, log: log? })
    }

    /// The tree encoded with postcard, as its `Serialize` does, without
    /// decoding the move log's encoded entries.
    pub fn encode(&self) -> Result<Vec<u8>, postcard::Error> {
        let out = postcard::to_extend(&self.kinds, Vec::new())?;
        let out = postcard::to_extend(&self.placements, out)?;
        self.log.encode_into(out)
    }

    /// Encodes the move log's newest entries, which are kept decoded until
    /// then: something that applies operations calls it now and then.
    pub fn seal(&mut self) {
        self.log.seal();
    }

    /// Every live file, symlink and directory by path. Names claimed by more
    /// than one inode keep the name for the earliest placement; the others get
    /// a deterministic ` (conflict <inode id>)` suffix.
    pub fn paths(&self) -> BTreeMap<String, InodeId> {
        let mut paths = BTreeMap::new();
        self.collect_paths(Parent::Root, "", &mut paths);
        paths
    }

    /// The path `inode`'s own name and its directories' names make, if it's
    /// live. It's its path in [`Self::paths`] unless a name on the way is
    /// claimed more than once: walking up costs the depth, not the tree.
    pub fn placed_path(&self, inode: InodeId) -> Option<String> {
        let mut names = Vec::new();
        let mut current = inode;
        for _ in 0..=self.placements.len() {
            let placement = self.placements.get(&current)?;
            names.push(placement.name.as_str());
            match placement.parent {
                Parent::Root => {
                    names.reverse();
                    return Some(names.join("/"));
                }
                Parent::Dir(parent) => current = parent,
                Parent::Trash => return None,
            }
        }
        None
    }

    pub fn path_of(&self, inode: InodeId) -> Option<String> {
        self.paths().into_iter().find_map(|(path, found)| (found == inode).then_some(path))
    }

    /// Whether every inode is placed and reaches the root or the trash without
    /// passing through itself.
    pub fn is_well_formed(&self) -> bool {
        self.kinds.keys().all(|inode| {
            let mut current = *inode;
            for _ in 0..=self.placements.len() {
                match self.placements.get(&current).map(|placement| placement.parent) {
                    Some(Parent::Root | Parent::Trash) => return true,
                    Some(Parent::Dir(parent)) => current = parent,
                    None => return false,
                }
            }
            false
        })
    }

    fn apply_in_order(&mut self, stamp: Stamp, inode: InodeId, target: Placement) {
        let later = self.log.split_after(stamp);
        for entry in later.iter().rev() {
            self.undo(entry);
        }
        let entry = self.do_move(stamp, inode, target);
        self.log.push(entry);
        for entry in later {
            let redone = self.do_move(entry.stamp, entry.inode, entry.target);
            self.log.push(redone);
        }
    }

    fn do_move(&mut self, stamp: Stamp, inode: InodeId, target: Placement) -> LogEntry {
        let previous = self.placements.get(&inode).cloned();
        if self.allowed(inode, &target) {
            self.placements.insert(inode, target.clone());
        }
        LogEntry { stamp, inode, target, previous }
    }

    fn undo(&mut self, entry: &LogEntry) {
        match &entry.previous {
            Some(previous) => self.placements.insert(entry.inode, previous.clone()),
            None => self.placements.remove(&entry.inode),
        };
    }

    fn allowed(&self, inode: InodeId, target: &Placement) -> bool {
        let Parent::Dir(parent) = target.parent else {
            return true;
        };
        if self.kinds.get(&parent) != Some(&InodeKind::Dir) {
            return false;
        }
        !self.is_ancestor_or_self(inode, parent)
    }

    fn is_ancestor_or_self(&self, ancestor: InodeId, of: InodeId) -> bool {
        let mut current = of;
        for _ in 0..=self.placements.len() {
            if current == ancestor {
                return true;
            }
            match self.placements.get(&current).map(|placement| placement.parent) {
                Some(Parent::Dir(parent)) => current = parent,
                _ => return false,
            }
        }
        true
    }

    fn collect_paths(&self, dir: Parent, prefix: &str, paths: &mut BTreeMap<String, InodeId>) {
        self.collect_from(self.placements.iter(), dir, prefix, paths);
    }

    /// Lists the paths under `dir` that `placements` place there.
    fn collect_from<'a>(
        &self,
        placements: impl Iterator<Item = (&'a InodeId, &'a Placement)>,
        dir: Parent,
        prefix: &str,
        paths: &mut BTreeMap<String, InodeId>,
    ) {
        let mut children: Children = HashMap::new();
        // A long family's trash holds most of what it ever made.
        for (inode, placement) in placements.filter(|(_, placement)| placement.parent != Parent::Trash) {
            children.entry(placement.parent).or_default().push((placement.name.as_str(), placement.placed_by, *inode));
        }
        self.collect_under(&mut children, &[dir], prefix, paths);
    }

    /// Lists what is in `dirs`, which are one directory: directories created
    /// under one name in one place, concurrently, hold their creators' files
    /// together rather than one of them being renamed.
    fn collect_under(&self, children: &mut Children<'_>, dirs: &[Parent], prefix: &str, paths: &mut BTreeMap<String, InodeId>) {
        let mut listed: Vec<(&str, Stamp, InodeId)> = Vec::new();
        for dir in dirs {
            listed.extend(children.remove(dir).unwrap_or_default());
        }
        // By name, and each name's claimants earliest first.
        listed.sort_unstable();
        // Names claimed more than once are rare, and only they need the
        // names already taken.
        let mut taken: Option<HashSet<String>> = None;
        let mut start = 0;
        while start < listed.len() {
            let name = listed[start].0;
            let end = start + listed[start..].iter().take_while(|(claimed, ..)| *claimed == name).count();
            if end == start + 1 {
                self.collect_entry(children, prefix, name.to_owned(), &[listed[start].2], paths);
            } else {
                let claimants = listed[start..end].iter().map(|(_, stamp, inode)| (*stamp, *inode)).collect();
                for (rank, entry) in entries(claimants, &self.kinds).into_iter().enumerate() {
                    let name = if rank == 0 {
                        name.to_owned()
                    } else {
                        let taken = taken.get_or_insert_with(|| listed.iter().map(|(name, ..)| (*name).to_owned()).collect());
                        conflict_name(name, entry[0], taken)
                    };
                    self.collect_entry(children, prefix, name, &entry, paths);
                }
            }
            start = end;
        }
    }

    /// Lists one entry of a directory: a file, or directories holding their
    /// files together, under `name`.
    fn collect_entry(
        &self,
        children: &mut Children<'_>,
        prefix: &str,
        name: String,
        entry: &[InodeId],
        paths: &mut BTreeMap<String, InodeId>,
    ) {
        let first = entry[0];
        let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        if self.kinds.get(&first) == Some(&InodeKind::Dir) {
            let merged: Vec<Parent> = entry.iter().map(|inode| Parent::Dir(*inode)).collect();
            self.collect_under(children, &merged, &path, paths);
        }
        paths.insert(path, first);
    }
}

/// The things claiming one name, earliest first: each file on its own, and
/// all directories together as one.
type Decoded<T> = Result<T, postcard::Error>;
type Kinds = HashMap<InodeId, InodeKind>;
type Placements = HashMap<InodeId, Placement>;

/// The tree's three parts decoded at once: each takes about a third of a
/// long family's tree, the longest part of loading it.
#[cfg(not(target_arch = "wasm32"))]
fn decode_apart(
    kinds: impl FnOnce() -> Decoded<Kinds> + Send,
    placements: impl FnOnce() -> Decoded<Placements> + Send,
    log: impl FnOnce() -> Decoded<MoveLog>,
) -> (Decoded<Kinds>, Decoded<Placements>, Decoded<MoveLog>) {
    std::thread::scope(|scope| {
        let kinds = scope.spawn(kinds);
        let placements = scope.spawn(placements);
        let log = log();
        (kinds.join().expect("decoding doesn't panic"), placements.join().expect("decoding doesn't panic"), log)
    })
}

/// A browser's replica has no threads to decode on.
#[cfg(target_arch = "wasm32")]
fn decode_apart(
    kinds: impl FnOnce() -> Decoded<Kinds>,
    placements: impl FnOnce() -> Decoded<Placements>,
    log: impl FnOnce() -> Decoded<MoveLog>,
) -> (Decoded<Kinds>, Decoded<Placements>, Decoded<MoveLog>) {
    (kinds(), placements(), log())
}

fn entries(mut claimants: Vec<(Stamp, InodeId)>, kinds: &HashMap<InodeId, InodeKind>) -> Vec<Vec<InodeId>> {
    claimants.sort();
    let mut entries: Vec<Vec<InodeId>> = Vec::new();
    let mut dirs: Option<usize> = None;
    for (_, inode) in claimants {
        if kinds.get(&inode) != Some(&InodeKind::Dir) {
            entries.push(vec![inode]);
            continue;
        }
        match dirs {
            Some(index) => entries[index].push(inode),
            None => {
                dirs = Some(entries.len());
                entries.push(vec![inode]);
            }
        }
    }
    entries
}

/// A name for a claimant that lost `name`, unlike any other in the
/// directory. Every replica sees the same names in the same order, so they
/// all pick the same one.
fn conflict_name(name: &str, inode: InodeId, taken: &mut HashSet<String>) -> String {
    let base = format!("{name} (conflict {})", inode.0);
    let mut candidate = base.clone();
    let mut again = 1;
    while !taken.insert(candidate.clone()) {
        again += 1;
        candidate = format!("{base} {again}");
    }
    candidate
}

/// Each directory's entries: their names, and the inodes claiming them.
type Children<'a> = HashMap<Parent, Vec<(&'a str, Stamp, InodeId)>>;

/// A tree's placements with what a version's replay changed laid over
/// them: `None` where it leaves an inode unplaced.
struct Overlay<'a> {
    base: &'a HashMap<InodeId, Placement>,
    changed: HashMap<InodeId, Option<Placement>>,
}

impl Overlay<'_> {
    fn get(&self, inode: InodeId) -> Option<&Placement> {
        match self.changed.get(&inode) {
            Some(changed) => changed.as_ref(),
            None => self.base.get(&inode),
        }
    }

    /// As [`FileTree::allowed`], over these placements and the kinds
    /// `kind` tells.
    fn allowed(&self, inode: InodeId, target: &Placement, kind: impl Fn(InodeId) -> Option<InodeKind>) -> bool {
        let Parent::Dir(parent) = target.parent else {
            return true;
        };
        if kind(parent) != Some(InodeKind::Dir) {
            return false;
        }
        let bound = self.base.len() + self.changed.len();
        let mut current = parent;
        for _ in 0..=bound {
            if current == inode {
                return false;
            }
            match self.get(current).map(|placement| placement.parent) {
                Some(Parent::Dir(up)) => current = up,
                _ => return true,
            }
        }
        false
    }
}

/// Whether `name` may name a file or directory: no separators, no `.` or
/// `..`, nothing git would treat as its own directory.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0']) && !is_git_dir_name(name)
}

/// Names git itself refuses to track because a filesystem may treat them as
/// `.git`: any case, trailing dots or spaces (NTFS), and the 8.3 short name.
/// A peer must never be able to place files in a repository's git
/// directory, where hooks and config run code.
pub fn is_git_dir_name(name: &str) -> bool {
    let name = name.trim_end_matches(['.', ' ']);
    name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("git~1")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(actor: u128, lamport: u64) -> DeltaId {
        DeltaId::new(ActorId(actor), Lamport(lamport))
    }

    fn create(id: DeltaId, kind: InodeKind, parent: Parent, name: &str) -> TreeEvent {
        TreeEvent { id, op: TreeOp::Create { kind, parent, name: name.into() } }
    }

    fn mv(id: DeltaId, inode: DeltaId, parent: Parent, name: &str) -> TreeEvent {
        TreeEvent { id, op: TreeOp::Move { inode: InodeId(inode), parent, name: name.into() } }
    }

    fn apply_all(events: &[TreeEvent]) -> FileTree {
        let mut tree = FileTree::new();
        for event in events {
            tree.apply(event).expect("applies");
        }
        tree
    }

    fn path_list(tree: &FileTree) -> Vec<String> {
        tree.paths().into_keys().collect()
    }

    fn moved_about() -> FileTree {
        apply_all(&[
            create(id(1, 0), InodeKind::Dir, Parent::Root, "src"),
            create(id(1, 1), InodeKind::File, Parent::Dir(InodeId(id(1, 0))), "a.rs"),
            mv(id(1, 2), id(1, 1), Parent::Root, "b.rs"),
            create(id(1, 3), InodeKind::Dir, Parent::Root, "docs"),
            mv(id(1, 4), id(1, 1), Parent::Dir(InodeId(id(1, 3))), "c.rs"),
        ])
    }

    /// A long family's tree, shaped as the real-shaped store's heaviest:
    /// most of what it made is in the trash, its log is sealed in parts,
    /// and a fork by another actor came last.
    #[test]
    fn a_long_familys_versions_list_the_paths_their_trees_do() {
        let mut tree = FileTree::new();
        let dir = id(1, 0);
        tree.apply(&create(dir, InodeKind::Dir, Parent::Root, "src")).expect("applies");
        let mut lamport = 1;
        let mut kept = Vec::new();
        for n in 0..6_000u64 {
            let file = id(1, lamport);
            tree.apply(&create(file, InodeKind::File, Parent::Dir(InodeId(dir)), &format!("f{n}.rs"))).expect("applies");
            lamport += 1;
            if n % 50 == 0 {
                kept.push(file);
            } else {
                tree.apply(&TreeEvent { id: id(1, lamport), op: TreeOp::Delete { inode: InodeId(file) } }).expect("applies");
                lamport += 1;
            }
            if n % 1_000 == 0 {
                tree.seal();
            }
        }
        let forked = lamport;
        for n in 0..20u64 {
            tree.apply(&create(id(2, lamport), InodeKind::File, Parent::Dir(InodeId(dir)), &format!("fork{n}.rs")))
                .expect("applies");
            lamport += 1;
            tree.apply(&mv(id(1, lamport), kept[n as usize], Parent::Root, &format!("moved{n}.rs"))).expect("applies");
            lamport += 1;
        }
        tree.seal();
        for version in [
            [(ActorId(1), Lamport(u64::MAX))].into_iter().collect::<VersionVector>(),
            [(ActorId(1), Lamport(forked)), (ActorId(2), Lamport(u64::MAX))].into_iter().collect(),
            [(ActorId(1), Lamport(forked))].into_iter().collect(),
            [(ActorId(1), Lamport(forked / 2)), (ActorId(2), Lamport(forked + 10))].into_iter().collect(),
        ] {
            assert_eq!(tree.paths_at(&version), tree.at(|id| version.contains(id)).paths(), "{version:?}");
        }
    }

    #[test]
    fn a_sealed_move_log_encodes_as_serde_does_and_decodes_back() {
        let mut tree = moved_about();
        let serde = postcard::to_allocvec(&tree).expect("encodes");
        assert_eq!(tree.encode().expect("encodes"), serde, "open");
        tree.seal();
        assert_eq!(tree.encode().expect("encodes"), serde, "sealed");
        assert_eq!(postcard::to_allocvec(&tree).expect("encodes"), serde, "serde reads the sealed entries");
        let decoded = FileTree::decode(&serde).expect("decodes");
        assert_eq!(decoded.paths(), tree.paths());
        let from_serde: FileTree = postcard::from_bytes(&serde).expect("decodes");
        assert_eq!(from_serde.paths(), tree.paths());
    }

    #[test]
    fn a_tree_decodes_its_parts_apart_as_they_were_encoded_and_refuses_them_damaged() {
        let mut tree = moved_about();
        tree.seal();
        let encoded = tree.encode().expect("encodes");
        let decoded = FileTree::decode(&encoded).expect("decodes");
        assert_eq!((&decoded.kinds, &decoded.placements), (&tree.kinds, &tree.placements));
        let entries = |tree: &FileTree| {
            let mut entries = Vec::new();
            tree.log.for_each(|entry| entries.push(postcard::to_allocvec(entry).expect("encodes")));
            entries
        };
        assert_eq!(entries(&decoded), entries(&tree));
        for cut in 0..encoded.len() {
            assert!(FileTree::decode(&encoded[..cut]).is_err(), "cut at {cut}");
        }
        // A name in the placements' part and in the log's.
        let names = |name: &[u8]| {
            encoded.windows(name.len()).enumerate().filter(|(_, at)| *at == name).map(|(at, _)| at).collect::<Vec<_>>()
        };
        let at = names(b"c.rs");
        assert!(at.len() >= 2, "placed and logged");
        for start in names(b"src").into_iter().chain(at) {
            let mut damaged = encoded.clone();
            damaged[start] = 0xff;
            assert!(FileTree::decode(&damaged).is_err(), "a name that isn't UTF-8 at {start}");
        }
    }

    #[test]
    fn a_move_log_out_of_stamp_order_is_refused() {
        let tree = moved_about();
        let mut entries = Vec::new();
        tree.log.for_each(|entry| entries.push(entry.clone()));
        entries.swap(1, 3);
        let mut encoded = postcard::to_extend(&tree.kinds, Vec::new()).expect("encodes");
        encoded = postcard::to_extend(&tree.placements, encoded).expect("encodes");
        encoded = postcard::to_extend(&entries, encoded).expect("encodes");
        assert!(FileTree::decode(&encoded).is_err());
        assert!(postcard::from_bytes::<FileTree>(&encoded).is_err());
    }

    #[test]
    fn the_newest_moves_are_read_without_the_rest() {
        let mut events = vec![create(id(1, 0), InodeKind::Dir, Parent::Root, "d")];
        events.extend((1..1200).map(|lamport| mv(id(1, lamport), id(1, 0), Parent::Root, &format!("d{}", lamport % 7))));
        let mut tree = apply_all(&events[..1000]);
        tree.seal();
        for event in &events[1000..] {
            tree.apply(event).expect("applies");
        }
        let stamps = |from: Stamp| {
            let mut seen = Vec::new();
            tree.log.for_each_from(from, |entry| seen.push(entry.stamp));
            seen
        };
        let all = stamps(Stamp::from(id(0, 0)));
        assert_eq!(all.len(), 1200);
        for lamport in [0, 1, 255, 256, 257, 511, 999, 1000, 1001, 1199, 1200] {
            let from = Stamp::from(id(1, lamport));
            let expected: Vec<Stamp> = all.iter().copied().filter(|stamp| *stamp >= from).collect();
            assert_eq!(stamps(from), expected, "from {lamport}");
            assert_eq!(tree.log.contains(from), lamport < 1200, "{lamport}");
        }
        assert!(!tree.log.contains(Stamp::from(id(2, 500))), "between two sealed entries");
    }

    #[test]
    fn views_and_late_operations_read_a_sealed_log_as_an_open_one() {
        let open = moved_about();
        let mut sealed = moved_about();
        sealed.seal();
        for upto in 0..6 {
            let within = |id: DeltaId| id.lamport.0 < upto;
            assert_eq!(sealed.at(within).paths(), open.at(within).paths(), "as of {upto}");
        }
        let late = mv(id(2, 3), id(1, 1), Parent::Root, "late.rs");
        let mut open = open;
        open.apply(&late).expect("applies");
        sealed.apply(&late).expect("applies");
        assert_eq!(sealed.paths(), open.paths());
        assert_eq!(sealed.log.len(), 6);
        sealed.apply(&late).expect("a known operation is a no-op");
        assert_eq!(sealed.log.len(), 6);
        sealed.seal();
        sealed.apply(&mv(id(1, 4), id(1, 1), Parent::Root, "again.rs")).expect("known, sealed");
        assert_eq!(sealed.paths(), open.paths());
    }

    #[test]
    fn creates_nested_paths() {
        let tree = apply_all(&[
            create(id(1, 0), InodeKind::Dir, Parent::Root, "src"),
            create(id(1, 1), InodeKind::File, Parent::Dir(InodeId(id(1, 0))), "main.rs"),
            create(id(1, 2), InodeKind::File, Parent::Root, "README.md"),
        ]);
        assert_eq!(path_list(&tree), vec!["README.md", "src", "src/main.rs"]);
    }

    #[test]
    fn concurrent_moves_of_two_dirs_into_each_other_never_cycle() {
        let base = [create(id(1, 0), InodeKind::Dir, Parent::Root, "a"), create(id(1, 1), InodeKind::Dir, Parent::Root, "b")];
        let a_into_b = mv(id(1, 2), id(1, 0), Parent::Dir(InodeId(id(1, 1))), "a");
        let b_into_a = mv(id(2, 2), id(1, 1), Parent::Dir(InodeId(id(1, 0))), "b");

        let mut first = apply_all(&base);
        first.apply(&a_into_b).expect("applies");
        first.apply(&b_into_a).expect("applies");
        let mut second = apply_all(&base);
        second.apply(&b_into_a).expect("applies");
        second.apply(&a_into_b).expect("applies");

        assert!(first.is_well_formed());
        assert_eq!(first.paths(), second.paths());
        assert_eq!(path_list(&first), vec!["b", "b/a"]);
    }

    #[test]
    fn delete_moves_to_trash_and_hides_the_subtree() {
        let tree = apply_all(&[
            create(id(1, 0), InodeKind::Dir, Parent::Root, "old"),
            create(id(1, 1), InodeKind::File, Parent::Dir(InodeId(id(1, 0))), "x"),
            TreeEvent { id: id(1, 2), op: TreeOp::Delete { inode: InodeId(id(1, 0)) } },
        ]);
        assert!(tree.paths().is_empty());
        assert!(tree.is_well_formed());
    }

    #[test]
    fn name_conflicts_keep_the_earliest_placement() {
        let tree = apply_all(&[
            create(id(2, 5), InodeKind::File, Parent::Root, "lib.rs"),
            create(id(1, 7), InodeKind::File, Parent::Root, "lib.rs"),
        ]);
        let paths = tree.paths();
        assert_eq!(paths["lib.rs"], InodeId(id(2, 5)));
        assert_eq!(paths["lib.rs (conflict 00000000000000000000000000000001.7)"], InodeId(id(1, 7)));
    }

    #[test]
    fn directories_made_at_once_under_one_name_are_one_directory() {
        let a = InodeId(id(1, 0));
        let b = InodeId(id(2, 0));
        let tree = apply_all(&[
            create(id(1, 0), InodeKind::Dir, Parent::Root, "src"),
            create(id(2, 0), InodeKind::Dir, Parent::Root, "src"),
            create(id(1, 1), InodeKind::File, Parent::Dir(a), "a.rs"),
            create(id(2, 1), InodeKind::File, Parent::Dir(b), "b.rs"),
            create(id(1, 2), InodeKind::File, Parent::Dir(a), "same.rs"),
            create(id(2, 2), InodeKind::File, Parent::Dir(b), "same.rs"),
        ]);
        let paths = tree.paths();
        assert_eq!(paths["src"], a);
        assert_eq!(paths["src/a.rs"], InodeId(id(1, 1)));
        assert_eq!(paths["src/b.rs"], InodeId(id(2, 1)));
        assert_eq!(paths["src/same.rs"], InodeId(id(1, 2)));
        assert_eq!(paths["src/same.rs (conflict 00000000000000000000000000000002.2)"], InodeId(id(2, 2)));
        assert_eq!(paths.len(), 5, "{paths:?}");
    }

    #[test]
    fn a_placed_path_is_built_from_names_and_trash_has_none() {
        let src = InodeId(id(1, 0));
        let tree = apply_all(&[
            create(id(1, 0), InodeKind::Dir, Parent::Root, "src"),
            create(id(1, 1), InodeKind::File, Parent::Dir(src), "main.rs"),
            create(id(1, 2), InodeKind::File, Parent::Dir(src), "old.rs"),
            TreeEvent { id: id(1, 3), op: TreeOp::Delete { inode: InodeId(id(1, 2)) } },
            create(id(2, 5), InodeKind::File, Parent::Root, "lib.rs"),
            create(id(1, 7), InodeKind::File, Parent::Root, "lib.rs"),
        ]);
        assert_eq!(tree.placed_path(InodeId(id(1, 1))).as_deref(), Some("src/main.rs"));
        assert_eq!(tree.placed_path(src).as_deref(), Some("src"));
        assert_eq!(tree.placed_path(InodeId(id(1, 2))), None);
        assert_eq!(tree.placed_path(InodeId(id(9, 9))), None);
        // The loser of a name has it as its placed path, not as its path.
        assert_eq!(tree.placed_path(InodeId(id(1, 7))).as_deref(), Some("lib.rs"));
        assert_eq!(tree.paths()["lib.rs"], InodeId(id(2, 5)));
    }

    #[test]
    fn a_conflict_name_never_hides_a_real_file() {
        let tree = apply_all(&[
            create(id(2, 5), InodeKind::File, Parent::Root, "lib.rs"),
            create(id(1, 7), InodeKind::File, Parent::Root, "lib.rs"),
            create(id(3, 9), InodeKind::File, Parent::Root, "lib.rs (conflict 00000000000000000000000000000001.7)"),
        ]);
        let paths = tree.paths();
        assert_eq!(paths.len(), 3, "{paths:?}");
        assert_eq!(paths["lib.rs (conflict 00000000000000000000000000000001.7)"], InodeId(id(3, 9)));
        assert_eq!(paths["lib.rs (conflict 00000000000000000000000000000001.7) 2"], InodeId(id(1, 7)));
    }

    #[test]
    fn moves_into_files_are_ignored() {
        let tree = apply_all(&[
            create(id(1, 0), InodeKind::File, Parent::Root, "f"),
            create(id(1, 1), InodeKind::File, Parent::Root, "g"),
            mv(id(1, 2), id(1, 1), Parent::Dir(InodeId(id(1, 0))), "g"),
        ]);
        assert_eq!(path_list(&tree), vec!["f", "g"]);
    }

    #[test]
    fn rejects_unknown_inodes_and_bad_names() {
        let mut tree = FileTree::new();
        assert_eq!(tree.apply(&mv(id(1, 1), id(9, 9), Parent::Root, "x")), Err(TreeError::UnknownInode(InodeId(id(9, 9)))));
        assert_eq!(
            tree.apply(&create(id(1, 0), InodeKind::File, Parent::Root, "a/b")),
            Err(TreeError::InvalidName("a/b".into()))
        );
    }

    #[test]
    fn earlier_versions_leave_out_later_operations() {
        let tree = apply_all(&[
            create(id(1, 0), InodeKind::Dir, Parent::Root, "a"),
            create(id(1, 1), InodeKind::File, Parent::Root, "f"),
            mv(id(1, 2), id(1, 1), Parent::Dir(InodeId(id(1, 0))), "g"),
            create(id(2, 3), InodeKind::File, Parent::Root, "late"),
        ]);
        assert_eq!(path_list(&tree), vec!["a", "a/g", "late"]);
        let before_move = tree.at(|id| id.lamport.0 <= 1);
        assert_eq!(path_list(&before_move), vec!["a", "f"]);
        let without_actor_2 = tree.at(|id| id.actor == ActorId(1));
        assert_eq!(path_list(&without_actor_2), vec!["a", "a/g"]);
    }

    proptest::proptest! {
        #[test]
        fn a_version_rewound_from_the_head_is_the_one_replayed(
            ops in proptest::collection::vec((0u8..3, 0u8..2, 0u8..16, 0u8..16, 0u8..3, 1u64..40), 1..40),
            cut in 0u64..40,
            actor in 1u128..3,
            mask in proptest::prelude::any::<u64>(),
        ) {
            let mut tree = FileTree::new();
            let mut inodes: Vec<InodeId> = Vec::new();
            let mut used = HashSet::new();
            for (index, (kind, actor, inode, parent, name, lamport)) in ops.into_iter().enumerate() {
                let id = id(u128::from(actor) + 1, lamport * 64 + index as u64);
                if !used.insert(id) {
                    continue;
                }
                let dirs: Vec<InodeId> = inodes.iter().copied().filter(|inode| tree.kind(*inode) == Some(InodeKind::Dir)).collect();
                let parent = match usize::from(parent) % (dirs.len() + 1) {
                    0 => Parent::Root,
                    at => Parent::Dir(dirs[at - 1]),
                };
                let name = NAMES[usize::from(name)];
                let event = match (kind, inodes.get(usize::from(inode) % inodes.len().max(1))) {
                    (1, Some(inode)) => TreeEvent { id, op: TreeOp::Move { inode: *inode, parent, name: name.into() } },
                    (2, Some(inode)) => TreeEvent { id, op: TreeOp::Delete { inode: *inode } },
                    _ => {
                        let kind = if inode % 2 == 0 { InodeKind::Dir } else { InodeKind::File };
                        TreeEvent { id, op: TreeOp::Create { kind, parent, name: name.into() } }
                    }
                };
                if tree.apply(&event).is_ok() && matches!(event.op, TreeOp::Create { .. }) {
                    inodes.push(InodeId(id));
                }
            }
            let kinds = |tree: &FileTree| tree.inodes().into_iter().map(|inode| (inode, tree.kind(inode))).collect::<Vec<_>>();
            let by_lamport = |id: DeltaId| id.lamport.0 / 64 <= cut;
            let by_actor = |id: DeltaId| id.actor == ActorId(actor);
            let by_mask = |id: DeltaId| mask >> (id.lamport.0 % 64) & 1 == 1;
            for (rewound, replayed) in [
                (tree.at(by_lamport), tree.at_by_replay(by_lamport)),
                (tree.at(by_actor), tree.at_by_replay(by_actor)),
                (tree.at(by_mask), tree.at_by_replay(by_mask)),
                (tree.at(|_| true), tree.at_by_replay(|_| true)),
            ] {
                proptest::prop_assert_eq!(rewound.paths(), replayed.paths());
                proptest::prop_assert_eq!(&rewound.placements, &replayed.placements);
                proptest::prop_assert_eq!(kinds(&rewound), kinds(&replayed));
            }
        }
    }

    proptest::proptest! {
        #[test]
        fn a_versions_paths_are_its_trees_without_copying_it(
            ops in proptest::collection::vec((0u8..4, 0u8..3, 0u8..16, 0u8..16, 0u8..3, 1u64..60, 0u8..8), 1..60),
            held in proptest::collection::vec(proptest::option::of(0u64..60), 3),
        ) {
            let mut tree = FileTree::new();
            let mut inodes: Vec<InodeId> = Vec::new();
            let mut used = HashSet::new();
            for (index, (kind, actor, inode, parent, name, lamport, seal)) in ops.into_iter().enumerate() {
                let id = id(u128::from(actor) + 1, lamport * 64 + index as u64);
                if !used.insert(id) {
                    continue;
                }
                let dirs: Vec<InodeId> = inodes.iter().copied().filter(|inode| tree.kind(*inode) == Some(InodeKind::Dir)).collect();
                let parent = match usize::from(parent) % (dirs.len() + 1) {
                    0 => Parent::Root,
                    at => Parent::Dir(dirs[at - 1]),
                };
                let name = NAMES[usize::from(name)];
                let chosen = inodes.get(usize::from(inode) % inodes.len().max(1)).copied();
                let event = match (kind, chosen) {
                    // A move of a directory may put it inside itself, which
                    // replaying refuses; a move of one in the trash restores it.
                    (1 | 3, Some(inode)) => TreeEvent { id, op: TreeOp::Move { inode, parent, name: name.into() } },
                    (2, Some(inode)) => TreeEvent { id, op: TreeOp::Delete { inode } },
                    _ => {
                        let kind = if inode % 2 == 0 { InodeKind::Dir } else { InodeKind::File };
                        TreeEvent { id, op: TreeOp::Create { kind, parent, name: name.into() } }
                    }
                };
                if tree.apply(&event).is_ok() && matches!(event.op, TreeOp::Create { .. }) {
                    inodes.push(InodeId(id));
                }
                if seal == 0 {
                    tree.seal();
                }
            }
            let version: VersionVector = held
                .iter()
                .enumerate()
                .filter_map(|(actor, held)| held.map(|held| (ActorId(actor as u128 + 1), Lamport(held * 64 + 63))))
                .collect();
            let whole: VersionVector = (1..=3).map(|actor| (ActorId(actor), Lamport(u64::MAX))).collect();
            for version in [version, whole, VersionVector::default()] {
                proptest::prop_assert_eq!(tree.paths_at(&version), tree.at(|id| version.contains(id)).paths());
            }
        }
    }

    const NAMES: [&str; 3] = ["a", "b", "c"];

    #[test]
    fn redelivery_is_idempotent() {
        let event = create(id(1, 0), InodeKind::File, Parent::Root, "f");
        let mut tree = FileTree::new();
        tree.apply(&event).expect("applies");
        tree.apply(&event).expect("applies again");
        assert_eq!(path_list(&tree), vec!["f"]);
    }

    #[test]
    fn git_directories_are_not_names() {
        for name in [".git", ".GIT", ".Git", ".git.", ".git ", "GIT~1"] {
            assert!(!is_valid_name(name), "{name}");
        }
        for name in [".gitignore", ".github", "git", "x.git"] {
            assert!(is_valid_name(name), "{name}");
        }
    }
}
