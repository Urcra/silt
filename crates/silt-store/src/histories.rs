//! Threads' histories as last read whole, cut as a page carries them, so a
//! first page after a restart reads them rather than every line of the
//! thread again (#650).

use silt_types::{FamilyId, ThreadId};

use crate::{Store, StoreError, id_bytes};

/// Fast, as a history is written as the page that read it is answered.
const ZSTD_LEVEL: i32 = 1;

/// A thread's history as stored: what it was read from, and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredHistory {
    /// The length of the family's log it was read at.
    pub version: u64,
    /// How `data` is written, which the daemon decides.
    pub format: i64,
    pub data: Vec<u8>,
}

impl Store {
    /// Keeps the thread's history, in place of the one kept before.
    pub async fn put_history(&self, family: FamilyId, thread: ThreadId, history: &StoredHistory) -> Result<(), StoreError> {
        let data = zstd::bulk::compress(&history.data, ZSTD_LEVEL).map_err(StoreError::Chunk)?;
        let version = i64::try_from(history.version).unwrap_or(i64::MAX);
        sqlx::query(
            "INSERT INTO thread_histories (thread_id, family_id, version, format, data) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (thread_id) DO UPDATE SET
                 family_id = excluded.family_id, version = excluded.version, format = excluded.format, data = excluded.data",
        )
        .bind(id_bytes(thread.0))
        .bind(id_bytes(family.0))
        .bind(version)
        .bind(history.format)
        .bind(data)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The thread's history as last kept, if one is.
    pub async fn history(&self, thread: ThreadId) -> Result<Option<StoredHistory>, StoreError> {
        let row: Option<(i64, i64, Vec<u8>)> =
            sqlx::query_as("SELECT version, format, data FROM thread_histories WHERE thread_id = ?")
                .bind(id_bytes(thread.0))
                .fetch_optional(&self.pool)
                .await?;
        let Some((version, format, data)) = row else {
            return Ok(None);
        };
        let data = zstd::stream::decode_all(data.as_slice()).map_err(StoreError::Chunk)?;
        Ok(Some(StoredHistory { version: u64::try_from(version).unwrap_or_default(), format, data }))
    }
}

/// Forgets the histories kept of the family's threads, as its log is
/// replaced or cleared: a history is kept by the length of the log it was
/// read at, which a log only grows from otherwise.
pub(crate) async fn forget_in(connection: &mut sqlx::SqliteConnection, family: FamilyId) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM thread_histories WHERE family_id = ?").bind(id_bytes(family.0)).execute(connection).await?;
    Ok(())
}

/// Forgets the thread's history, as the thread is removed.
pub(crate) async fn forget_thread_in(connection: &mut sqlx::SqliteConnection, thread: ThreadId) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM thread_histories WHERE thread_id = ?").bind(id_bytes(thread.0)).execute(connection).await?;
    Ok(())
}
