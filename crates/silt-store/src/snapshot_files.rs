//! A snapshot's parts as files under `snapshots/`, each written in one go,
//! so it's read back in order whatever the page cache holds: as rows,
//! rewritten parts were spread over the store's free pages, and read
//! cold a page at a time (#825). The store's rows name them by hash; a
//! part missing or cut short means the family is replayed, as a snapshot
//! is only what its deltas say.

use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use silt_types::{BlobHash, FamilyId};

use crate::BlobStore;

/// Where the parts are kept, a directory for each family.
#[derive(Debug, Clone)]
pub(crate) struct SnapshotFiles {
    root: PathBuf,
}

/// A part written, as its row names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PartFile {
    pub(crate) hash: BlobHash,
    pub(crate) len: u64,
}

/// Tells apart the temporary files of writers in one process.
static WRITES: AtomicU64 = AtomicU64::new(0);

impl SnapshotFiles {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn dir(&self, family: FamilyId) -> PathBuf {
        self.root.join(format!("{:032x}", family.0))
    }

    fn path(&self, family: FamilyId, hash: BlobHash) -> PathBuf {
        self.dir(family).join(hash.to_string())
    }

    /// Writes the `parts` not there already, each synced and then renamed
    /// into place, and the directory synced: before the rows naming them
    /// are committed.
    pub(crate) fn write(&self, family: FamilyId, parts: &[&[u8]]) -> io::Result<Vec<PartFile>> {
        let dir = self.dir(family);
        std::fs::create_dir_all(&dir)?;
        let mut written = Vec::with_capacity(parts.len());
        for part in parts {
            let file = PartFile { hash: BlobStore::hash(part), len: part.len() as u64 };
            let path = self.path(family, file.hash);
            if !has_len(&path, file.len) {
                write_in_place(&dir, &path, part, file.len)?;
            }
            written.push(file);
        }
        silt_os::sync_dir(&dir)?;
        Ok(written)
    }

    /// The part, if it's there as long as its row says.
    pub(crate) fn read(&self, family: FamilyId, file: PartFile) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.read_onto(family, file, &mut bytes)?;
        Ok(bytes)
    }

    /// Appends the part to `bytes`, if it's there as long as its row says:
    /// the parts of a snapshot read whole go straight where they're joined,
    /// not copied there, 100 MB for a long family.
    pub(crate) fn read_onto(&self, family: FamilyId, file: PartFile, bytes: &mut Vec<u8>) -> io::Result<()> {
        use std::io::Read;
        let from = bytes.len();
        let mut opened = std::fs::File::open(self.path(family, file.hash))?;
        bytes.reserve(usize::try_from(file.len).unwrap_or(usize::MAX));
        opened.read_to_end(bytes)?;
        if (bytes.len() - from) as u64 != file.len {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "a snapshot part isn't as long as its row says"));
        }
        Ok(())
    }

    /// Removes the family's parts `hashes`; one still open, as Windows
    /// keeps it, is left to the sweep.
    pub(crate) fn remove(&self, family: FamilyId, hashes: impl IntoIterator<Item = BlobHash>) {
        for hash in hashes {
            let _ = std::fs::remove_file(self.path(family, hash));
        }
        let _ = std::fs::remove_dir(self.dir(family));
    }

    /// Removes every part of the family's, as its deltas were.
    pub(crate) fn remove_family(&self, family: FamilyId) {
        let _ = std::fs::remove_dir_all(self.dir(family));
    }

    /// Removes the parts no row names, written before `before`: those a
    /// process left as it stopped between writing them and committing, or
    /// couldn't remove. A part written since may be about to be named.
    pub(crate) fn sweep(&self, named: &HashSet<(FamilyId, BlobHash)>, before: SystemTime) -> usize {
        let mut removed = 0;
        for (family, dir) in self.families() {
            for file in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = file.file_name().to_string_lossy().into_owned();
                let kept = name.parse::<BlobHash>().is_ok_and(|hash| named.contains(&(family, hash)));
                let old = file.metadata().and_then(|meta| meta.modified()).is_ok_and(|written| written < before);
                if !kept && old && std::fs::remove_file(file.path()).is_ok() {
                    removed += 1;
                }
            }
            let _ = std::fs::remove_dir(&dir);
        }
        removed
    }

    /// How many parts there are, and their bytes.
    pub(crate) fn kept(&self) -> (usize, u64) {
        let mut kept = (0, 0);
        for (_, dir) in self.families() {
            for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if let Ok(meta) = file.metadata()
                    && meta.is_file()
                {
                    kept.0 += 1;
                    kept.1 += meta.len();
                }
            }
        }
        kept
    }

    fn families(&self) -> Vec<(FamilyId, PathBuf)> {
        let Ok(dirs) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        dirs.flatten()
            .filter_map(|dir| {
                let family = u128::from_str_radix(&dir.file_name().to_string_lossy(), 16).ok()?;
                Some((FamilyId(family), dir.path()))
            })
            .collect()
    }
}

fn has_len(path: &Path, len: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.len() == len)
}

/// Writes `bytes` to a file of this write's own, synced, then renamed to
/// `path`. Another writer may have put the same part there meanwhile, and
/// may hold it open, which Windows won't rename over: it's the same part.
fn write_in_place(dir: &Path, path: &Path, bytes: &[u8], len: u64) -> io::Result<()> {
    let temporary = dir.join(format!(".{}-{}.tmp", std::process::id(), WRITES.fetch_add(1, Ordering::Relaxed)));
    let written = (|| {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    let renamed = written.and_then(|()| std::fs::rename(&temporary, path));
    match renamed {
        Ok(()) => Ok(()),
        Err(_) if has_len(path, len) => {
            let _ = std::fs::remove_file(&temporary);
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(error)
        }
    }
}
