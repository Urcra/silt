//! Reading a family's stored deltas where a reader can't wait on the pool,
//! as a log a snapshot left unread is read when something first needs it:
//! holding every chunk until then held a long family's whole store in
//! memory (#650).

use std::ops::Range;
use std::path::PathBuf;

use silt_types::FamilyId;

use crate::{Store, StoreError, StoredChunk, StoredDeltas, id_bytes};

/// Reads stored deltas through a connection of its own.
#[derive(Debug, Clone)]
pub struct DeltaReader {
    connection: crate::rows::Lazy,
}

impl DeltaReader {
    pub(crate) fn new(database: PathBuf) -> Self {
        Self { connection: crate::rows::Lazy::reading(database) }
    }

    /// The family's deltas at positions `seqs`, read but not decoded, as
    /// [`Store::stored_deltas_in`] reads them.
    pub fn stored_in(&self, family: FamilyId, seqs: Range<i64>) -> Result<StoredDeltas, StoreError> {
        let (after, before) = (seqs.start - 1, seqs.end);
        let family = id_bytes(family.0);
        let read = self.connection.with(|connection| {
            let transaction = connection.transaction()?;
            let chunks = {
                let mut statement = transaction.prepare_cached(
                    "SELECT first_seq, last_seq, codec, data FROM delta_chunks
                     WHERE family_id = ?1 AND last_seq > ?2 AND first_seq < ?3 ORDER BY first_seq",
                )?;
                let rows = statement.query_map(rusqlite::params![family, after, before], |row| {
                    Ok(StoredChunk { first: row.get(0)?, last: row.get(1)?, codec: row.get(2)?, data: row.get(3)? })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let rows_after = chunks.last().map_or(after, |chunk| chunk.last.max(after));
            let rows = {
                let mut statement = transaction.prepare_cached(
                    "SELECT format, data FROM deltas WHERE family_id = ?1 AND seq > ?2 AND seq < ?3 ORDER BY seq",
                )?;
                let rows =
                    statement.query_map(rusqlite::params![family, rows_after, before], |row| Ok((row.get(0)?, row.get(1)?)))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            Ok((chunks, rows))
        })?;
        let (chunks, rows) = read;
        Ok(StoredDeltas { after, chunks, rows })
    }
}

impl Store {
    pub fn delta_reader(&self) -> &DeltaReader {
        &self.delta_reader
    }
}
