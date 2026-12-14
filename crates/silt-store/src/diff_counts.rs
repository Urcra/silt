//! What a diff counted for each pair of texts it compared, kept by the
//! pair (ADR 0206): the same file changed the same way counts the same in
//! every diff holding it, so a diff counted again reads only the texts it
//! hasn't counted before.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use crate::rows::{Lazy, millis};

/// Pairs looked up in one query, well within SQLite's limit on parameters.
const KEYS_PER_QUERY: usize = 1000;

/// How many pairs are kept at most, those written longest ago let go of:
/// about 60 MB.
const KEPT_AT_MOST: usize = 1_000_000;

/// How many are written between looking at how many are kept.
const WRITTEN_BETWEEN_PRUNES: usize = 50_000;

/// A pair of texts' counts: lines added and removed, and the length of
/// their diff past its file lines, `None` when the texts are the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptCount {
    pub added: u32,
    pub removed: u32,
    pub hunks: Option<u64>,
}

/// Reads and writes `diff_counts` through connections of its own, as the
/// threads counting a diff off the daemon's turns do.
#[derive(Debug, Clone)]
pub struct DiffCounts {
    reader: Lazy,
    writer: Lazy,
    written: Arc<AtomicUsize>,
}

impl DiffCounts {
    pub(crate) fn new(database: PathBuf) -> Self {
        Self { reader: Lazy::reading(database.clone()), writer: Lazy::writing(database), written: Arc::default() }
    }

    /// The same counts read through a connection of its own, for another
    /// thread.
    pub fn reading_apart(&self) -> Self {
        Self { reader: Lazy::reading(self.reader.database().to_owned()), ..self.clone() }
    }

    /// The counts kept for each of `keys`, `None` for one not kept, looked
    /// up [`KEYS_PER_QUERY`] at a time in the table's order.
    pub fn read_many(&self, keys: &[[u8; 32]]) -> Vec<Option<KeptCount>> {
        let mut order: Vec<usize> = (0..keys.len()).collect();
        order.sort_unstable_by_key(|&index| keys[index]);
        let mut read = vec![None; keys.len()];
        for batch in order.chunks(KEYS_PER_QUERY) {
            let found = self.reader.with(|connection| {
                let places = vec!["?"; batch.len()].join(",");
                let mut statement = connection
                    .prepare_cached(&format!("SELECT sides, added, removed, hunks FROM diff_counts WHERE sides IN ({places})"))?;
                let rows = statement
                    .query_map(rusqlite::params_from_iter(batch.iter().map(|&index| keys[index].as_slice())), |row| {
                        Ok((row.get::<_, Vec<u8>>(0)?, counted(row.get(1)?, row.get(2)?, row.get(3)?)))
                    })?;
                rows.collect::<rusqlite::Result<std::collections::HashMap<Vec<u8>, Option<KeptCount>>>>()
            });
            let found = found.unwrap_or_default();
            for &index in batch {
                read[index] = found.get(keys[index].as_slice()).copied().flatten();
            }
        }
        read
    }

    /// Keeps `counts` in one transaction, then lets go of the oldest past
    /// [`KEPT_AT_MOST`] now and then.
    pub fn keep(&self, counts: &[([u8; 32], KeptCount)]) -> io::Result<()> {
        if counts.is_empty() {
            return Ok(());
        }
        let now = millis(SystemTime::now());
        self.writer.with(|connection| {
            let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            {
                let mut statement = tx.prepare_cached(
                    "INSERT INTO diff_counts (sides, added, removed, hunks, written_ms) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (sides) DO UPDATE SET written_ms = excluded.written_ms",
                )?;
                for (key, count) in counts {
                    let hunks = count.hunks.map(|hunks| i64::try_from(hunks).unwrap_or(i64::MAX));
                    statement.execute(rusqlite::params![key.as_slice(), count.added, count.removed, hunks, now])?;
                }
            }
            tx.commit()
        })?;
        if self.written.fetch_add(counts.len(), Ordering::Relaxed) + counts.len() >= WRITTEN_BETWEEN_PRUNES {
            self.written.store(0, Ordering::Relaxed);
            self.prune(KEPT_AT_MOST)?;
        }
        Ok(())
    }

    /// Lets go of those written longest ago past `at_most`, and says how
    /// many.
    pub fn prune(&self, at_most: usize) -> io::Result<usize> {
        let at_most = i64::try_from(at_most).unwrap_or(i64::MAX);
        self.writer.with(|connection| {
            connection
                .prepare_cached(
                    "DELETE FROM diff_counts WHERE sides IN (
                         SELECT sides FROM diff_counts ORDER BY written_ms
                         LIMIT max(0, (SELECT count(*) FROM diff_counts) - ?1))",
                )?
                .execute([at_most])
        })
    }
}

fn counted(added: u32, removed: u32, hunks: Option<i64>) -> Option<KeptCount> {
    Some(KeptCount { added, removed, hunks: hunks.map(|hunks| u64::try_from(hunks).unwrap_or_default()) })
}

impl crate::Store {
    pub fn diff_counts(&self) -> &DiffCounts {
        &self.diff_counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u32) -> [u8; 32] {
        *blake3::hash(&n.to_le_bytes()).as_bytes()
    }

    #[tokio::test]
    async fn counts_are_kept_by_their_pair_and_read_where_they_were_asked() {
        let dir = tempfile::tempdir().expect("dir");
        let store = crate::Store::open(dir.path()).await.expect("opens");
        let counts = store.diff_counts();
        let kept: Vec<([u8; 32], KeptCount)> = (0..2500)
            .map(|n| (key(n), KeptCount { added: n, removed: n / 2, hunks: (n % 3 != 0).then_some(u64::from(n) * 10) }))
            .collect();
        counts.keep(&kept).expect("keeps");
        let mut asked: Vec<[u8; 32]> = kept.iter().map(|(key, _)| *key).collect();
        asked.extend([key(9999), key(7)]);
        let mut wanted: Vec<Option<KeptCount>> = kept.iter().map(|(_, count)| Some(*count)).collect();
        wanted.extend([None, Some(kept[7].1)]);
        assert_eq!(counts.read_many(&asked), wanted, "over several batches, one missing and one asked twice");
        assert_eq!(counts.reading_apart().read_many(&[key(3)]), vec![Some(kept[3].1)]);

        // Written again after the others, so it's the newest. The others are
        // aged rather than waited past: a busy machine's clock may not move
        // in a few milliseconds, or may step back.
        counts
            .writer
            .with(|connection| connection.execute("UPDATE diff_counts SET written_ms = written_ms - 60000", []))
            .expect("ages");
        counts.keep(&kept[..1]).expect("keeps again");
        assert_eq!(counts.prune(1).expect("prunes"), 2499, "those written longest ago go first");
        assert_eq!(counts.read_many(&[key(0), key(1)]), vec![Some(kept[0].1), None]);
    }
}
