//! A family's files, each decoded from the state its snapshot keeps apart
//! only when something reads it. A long family's files were most of its
//! memory, though a session touches few of them (ADR 0116).

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use silt_crdt::InodeId;
use silt_types::{BlobHash, DeltaId};

use super::snapshot::TakenSnapshot;
use super::{FileState, FileView};

/// Reads files' states, kept apart from their family's snapshot, by their
/// hashes: an answer for each, `None` for one not found. Many are read in
/// one call, as a large diff's are, since each read alone was a lookup in
/// the store of its own.
pub type ReadFile = Arc<dyn Fn(&[BlobHash]) -> Vec<Option<Vec<u8>>> + Send + Sync>;

/// How many states [`Files::read_ahead`] asks for at a time, so that what's
/// read but not decoded yet stays small.
const READ_AHEAD_AT_ONCE: usize = 4096;

/// A file's state not stored yet, to store before the snapshot naming it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFile {
    pub inode: InodeId,
    pub hash: BlobHash,
    pub data: Vec<u8>,
}

/// The hash a file's encoded state is stored under.
pub fn file_hash(data: &[u8]) -> BlobHash {
    BlobHash(*blake3::hash(data).as_bytes())
}

/// Files' states kept in memory, for families whose snapshots are too: a
/// browser's replica, tests.
#[derive(Clone, Default)]
pub struct MemoryFiles(Arc<Mutex<HashMap<BlobHash, Vec<u8>>>>);

impl MemoryFiles {
    /// Keeps `snapshot`'s new files.
    pub fn store(&self, snapshot: &TakenSnapshot) {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for file in &snapshot.files {
            held.insert(file.hash, file.data.clone());
        }
    }

    pub fn reader(&self) -> ReadFile {
        let held = Arc::clone(&self.0);
        Arc::new(move |hashes| {
            let held = held.lock().unwrap_or_else(PoisonError::into_inner);
            hashes.iter().map(|hash| held.get(hash).cloned()).collect()
        })
    }

    pub fn len(&self) -> usize {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Files' states taken from their family, to read and view on another
/// thread.
pub struct FilesApart {
    read: Option<ReadFile>,
    files: Vec<Option<Taken>>,
}

enum Taken {
    Stored(BlobHash),
    Copied(Box<FileState>),
}

/// One file's state, read apart from its family.
pub struct FileApart(Box<FileState>);

impl FilesApart {
    /// The states in the order they were taken, those stored read in the
    /// order of their hashes, the store's. `None` for one not read.
    pub fn read(self) -> Vec<Option<FileApart>> {
        let mut read: Vec<Option<FileApart>> = Vec::with_capacity(self.files.len());
        let mut stored: Vec<(BlobHash, usize)> = Vec::new();
        for (index, taken) in self.files.into_iter().enumerate() {
            read.push(match taken {
                Some(Taken::Copied(state)) => Some(FileApart(state)),
                Some(Taken::Stored(hash)) => {
                    stored.push((hash, index));
                    None
                }
                None => None,
            });
        }
        let Some(reader) = self.read else {
            return read;
        };
        stored.sort_unstable();
        for some in stored.chunks(READ_AHEAD_AT_ONCE) {
            let hashes: Vec<BlobHash> = some.iter().map(|(hash, _)| *hash).collect();
            for ((_, index), bytes) in some.iter().zip(reader(&hashes)) {
                read[*index] = bytes
                    .and_then(|bytes| postcard::from_bytes::<FileState>(&bytes).ok())
                    .map(|state| FileApart(Box::new(state)));
            }
        }
        read
    }
}

impl FileApart {
    /// As [`super::Family::file_where`].
    pub fn view_where(&self, contains: impl Fn(DeltaId) -> bool) -> Option<FileView> {
        self.0.view_where(contains)
    }

    /// As [`super::Family::content_source_where`].
    pub fn source_where(&self, contains: impl Fn(DeltaId) -> bool) -> Option<DeltaId> {
        self.0.content_at(contains).map(|(source, _)| source)
    }
}

#[derive(Default)]
pub(super) struct Files {
    slots: HashMap<InodeId, Slot>,
    read: Option<ReadFile>,
    /// Advanced by each release; a slot read since the last one is kept.
    generation: u64,
    unreadable: AtomicBool,
}

struct Slot {
    /// Where the state is stored, while it is as stored.
    stored: Option<BlobHash>,
    /// Boxed, so a file not decoded costs a pointer rather than a state's
    /// size: most of a long family's files aren't (ADR 0188).
    state: OnceLock<Box<FileState>>,
    used: AtomicU64,
}

impl Slot {
    fn decoded(state: FileState, generation: u64) -> Self {
        Self { stored: None, state: OnceLock::from(Box::new(state)), used: AtomicU64::new(generation) }
    }
}

impl Files {
    /// Files whose states are stored, read with `read` when first used.
    pub(super) fn stored(index: Vec<(InodeId, BlobHash)>, read: ReadFile) -> Self {
        let slots = index
            .into_iter()
            .map(|(inode, hash)| (inode, Slot { stored: Some(hash), state: OnceLock::new(), used: AtomicU64::new(0) }))
            .collect();
        Self { slots, read: Some(read), ..Self::default() }
    }

    /// Files decoded already, none stored apart yet.
    pub(super) fn decoded(states: HashMap<InodeId, FileState>, read: Option<ReadFile>) -> Self {
        let slots = states.into_iter().map(|(inode, state)| (inode, Slot::decoded(state, 0))).collect();
        Self { slots, read, ..Self::default() }
    }

    pub(super) fn get(&self, inode: &InodeId) -> Option<&FileState> {
        let slot = self.slots.get(inode)?;
        slot.used.store(self.generation, Ordering::Relaxed);
        if let Some(state) = slot.state.get() {
            return Some(state.as_ref());
        }
        match self.read_state(slot) {
            Some(state) => Some(slot.state.get_or_init(|| Box::new(state)).as_ref()),
            None => {
                self.unreadable.store(true, Ordering::Relaxed);
                None
            }
        }
    }

    pub(super) fn get_mut(&mut self, inode: &InodeId) -> Option<&mut FileState> {
        self.get(inode)?;
        let slot = self.slots.get_mut(inode).expect("read above");
        slot.stored = None;
        slot.state.get_mut().map(Box::as_mut)
    }

    pub(super) fn insert(&mut self, inode: InodeId, state: FileState) {
        self.slots.insert(inode, Slot::decoded(state, self.generation));
    }

    pub(super) fn contains_key(&self, inode: &InodeId) -> bool {
        self.slots.contains_key(inode)
    }

    fn read_state(&self, slot: &Slot) -> Option<FileState> {
        let bytes = (self.read.as_ref()?)(&[slot.stored?]).pop()??;
        postcard::from_bytes(&bytes).ok()
    }

    /// `inodes`' states as stored, or copied when they changed since.
    pub(super) fn apart(&self, inodes: &[InodeId]) -> FilesApart {
        let files = inodes
            .iter()
            .map(|inode| {
                let slot = self.slots.get(inode)?;
                match (slot.stored, slot.state.get()) {
                    (Some(hash), _) => Some(Taken::Stored(hash)),
                    (None, Some(state)) => Some(Taken::Copied(state.clone())),
                    (None, None) => None,
                }
            })
            .collect();
        FilesApart { read: self.read.clone(), files }
    }

    /// Decodes those of `inodes`' states not decoded yet, read in the order
    /// of their hashes, the store's. One not read is left to [`Self::get`].
    pub(super) fn read_ahead(&self, inodes: impl IntoIterator<Item = InodeId>) {
        let Some(read) = self.read.as_ref() else {
            return;
        };
        let mut wanted: Vec<(BlobHash, &Slot)> = inodes
            .into_iter()
            .filter_map(|inode| self.slots.get(&inode))
            .filter(|slot| slot.state.get().is_none())
            .filter_map(|slot| Some((slot.stored?, slot)))
            .collect();
        wanted.sort_unstable_by_key(|(hash, _)| *hash);
        for some in wanted.chunks(READ_AHEAD_AT_ONCE) {
            let hashes: Vec<BlobHash> = some.iter().map(|(hash, _)| *hash).collect();
            for ((_, slot), bytes) in some.iter().zip(read(&hashes)) {
                if let Some(state) = bytes.and_then(|bytes| postcard::from_bytes::<FileState>(&bytes).ok()) {
                    slot.used.store(self.generation, Ordering::Relaxed);
                    let _ = slot.state.set(Box::new(state));
                }
            }
        }
    }

    /// Whether a stored state couldn't be read: the family's snapshot is
    /// no longer to be trusted, and it should be replayed instead.
    pub(super) fn unreadable(&self) -> bool {
        self.unreadable.load(Ordering::Relaxed)
    }

    /// Every file's hash, those of states not stored yet among them.
    pub(super) fn index(&self, new: &[NewFile]) -> Vec<(InodeId, BlobHash)> {
        let new: HashMap<InodeId, BlobHash> = new.iter().map(|file| (file.inode, file.hash)).collect();
        let mut index: Vec<(InodeId, BlobHash)> =
            self.slots.iter().map(|(inode, slot)| (*inode, slot.stored.unwrap_or_else(|| new[inode]))).collect();
        index.sort_unstable_by_key(|(inode, _)| *inode);
        index
    }

    /// The states changed since they were stored, encoded.
    pub(super) fn unstored(&self) -> Result<Vec<NewFile>, postcard::Error> {
        let mut new = Vec::new();
        for (inode, slot) in self.slots.iter().filter(|(_, slot)| slot.stored.is_none()) {
            let state = slot.state.get().expect("a file not stored is decoded");
            let data = postcard::to_allocvec(state)?;
            new.push(NewFile { inode: *inode, hash: file_hash(&data), data });
        }
        Ok(new)
    }

    /// Notes that `stored`, as [`Self::unstored`] gave them with nothing
    /// changed since, were stored, and that the family now reads its files
    /// with `read`.
    pub(super) fn mark_stored(&mut self, stored: &[NewFile], read: ReadFile) {
        for file in stored {
            if let Some(slot) = self.slots.get_mut(&file.inode) {
                slot.stored = Some(file.hash);
            }
        }
        self.read = Some(read);
    }

    /// Lets go of the states unused since the last release that are as
    /// stored, and returns how many.
    pub(super) fn release(&mut self) -> usize {
        let mut released = 0;
        if self.read.is_some() {
            for slot in self.slots.values_mut() {
                if slot.stored.is_some() && *slot.used.get_mut() < self.generation && slot.state.take().is_some() {
                    released += 1;
                }
            }
        }
        self.generation += 1;
        released
    }

    #[cfg(test)]
    pub(super) fn states(&self) -> HashMap<InodeId, FileState> {
        self.slots.keys().map(|inode| (*inode, self.get(inode).expect("readable").clone())).collect()
    }

    /// The hashes of the states stored for these files.
    pub(super) fn stored_hashes(&self) -> impl Iterator<Item = BlobHash> + '_ {
        self.slots.values().filter_map(|slot| slot.stored)
    }

    /// How many files' states are decoded.
    pub(super) fn decoded_len(&self) -> usize {
        self.slots.values().filter(|slot| slot.state.get().is_some()).count()
    }
}

impl Clone for Files {
    fn clone(&self) -> Self {
        let slots = self
            .slots
            .iter()
            .map(|(inode, slot)| {
                let state = slot.state.get().cloned().map_or_else(OnceLock::new, OnceLock::from);
                (*inode, Slot { stored: slot.stored, state, used: AtomicU64::new(slot.used.load(Ordering::Relaxed)) })
            })
            .collect();
        Self { slots, read: self.read.clone(), generation: self.generation, unreadable: AtomicBool::new(self.unreadable()) }
    }
}

impl fmt::Debug for Files {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Files").field("files", &self.slots.len()).field("decoded", &self.decoded_len()).finish()
    }
}
