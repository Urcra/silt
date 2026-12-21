//! Per-message token usage rows cached in the local store, taken in from each
//! family's stored deltas (ADR 0223). Keeps usage analytics queries fast
//! without loading full families into memory.

use silt_types::{FamilyId, ThreadId};

use crate::{Store, StoreError, id_bytes, id_from};

/// One message's deduplicated token usage as recorded in `usage_rows`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub thread: ThreadId,
    pub message_key: String,
    pub family: FamilyId,
    /// Empty for the thread's main transcript; subagent identifier otherwise.
    pub side: String,
    pub time_ms: i64,
    pub agent: String,
    pub model: Option<String>,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_write_1h_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_micros: Option<u64>,
    pub is_local: bool,
}

/// How far a family's usage rows have caught up and the serialized reader state
/// needed to continue incrementally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageFamilyState {
    pub format: i64,
    pub through: i64,
    pub state: Option<Vec<u8>>,
}

/// What taking in a run of a family's deltas produced for `usage_rows`.
#[derive(Debug, Clone, Default)]
pub struct UsageBatch {
    pub through: i64,
    pub state: Option<Vec<u8>>,
    pub rows: Vec<UsageRow>,
}

type UsageRowRead =
    (Vec<u8>, String, Vec<u8>, String, i64, String, Option<String>, i64, i64, i64, i64, i64, i64, Option<i64>, bool);

fn u64_to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn i64_to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn decode_row(row: UsageRowRead) -> Result<UsageRow, StoreError> {
    let (
        thread,
        message_key,
        family,
        side,
        time_ms,
        agent,
        model,
        input_tokens,
        cache_read_tokens,
        cache_write_tokens,
        cache_write_1h_tokens,
        output_tokens,
        reasoning_tokens,
        cost_micros,
        is_local,
    ) = row;
    Ok(UsageRow {
        thread: ThreadId(id_from(&thread)?),
        message_key,
        family: FamilyId(id_from(&family)?),
        side,
        time_ms,
        agent,
        model,
        input_tokens: i64_to_u64(input_tokens),
        cache_read_tokens: i64_to_u64(cache_read_tokens),
        cache_write_tokens: i64_to_u64(cache_write_tokens),
        cache_write_1h_tokens: i64_to_u64(cache_write_1h_tokens),
        output_tokens: i64_to_u64(output_tokens),
        reasoning_tokens: i64_to_u64(reasoning_tokens),
        cost_micros: cost_micros.map(i64_to_u64),
        is_local,
    })
}

macro_rules! select_usage {
    () => {
        "SELECT thread_id, message_key, family_id, side, time_ms, agent, model,
            input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
            output_tokens, reasoning_tokens, cost_micros, is_local
         FROM usage_rows"
    };
    ($clause:literal) => {
        concat!(
            "SELECT thread_id, message_key, family_id, side, time_ms, agent, model,
                input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
                output_tokens, reasoning_tokens, cost_micros, is_local
             FROM usage_rows ",
            $clause
        )
    };
}

impl Store {
    /// Format, stored `seq` watermark, and saved reader state for a family's usage rows.
    pub async fn usage_family(&self, family: FamilyId) -> Result<Option<UsageFamilyState>, StoreError> {
        let row: Option<(i64, i64, Option<Vec<u8>>)> =
            sqlx::query_as("SELECT format, through, state FROM usage_families WHERE family_id = ?")
                .bind(id_bytes(family.0))
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(format, through, state)| UsageFamilyState { format, through, state }))
    }

    /// How many families with stored deltas have usage rows behind them (or in an older format).
    pub async fn usage_rows_behind(&self, format: i64) -> Result<usize, StoreError> {
        let behind: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM family_positions p
             LEFT JOIN usage_families u ON u.family_id = p.family_id
             WHERE u.family_id IS NULL OR u.format != ? OR p.seq > u.through",
        )
        .bind(format)
        .fetch_one(&self.pool)
        .await?;
        Ok(usize::try_from(behind).unwrap_or(0))
    }

    /// Families whose usage rows are missing, stale, or in an older format.
    pub async fn usage_families_behind(&self, format: i64) -> Result<Vec<FamilyId>, StoreError> {
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT p.family_id FROM family_positions p
             LEFT JOIN usage_families u ON u.family_id = p.family_id
             WHERE u.family_id IS NULL OR u.format != ? OR p.seq > u.through
             ORDER BY p.written DESC",
        )
        .bind(format)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(|bytes| Ok(FamilyId(id_from(&bytes)?))).collect()
    }

    /// Upserts a batch of usage rows and updates the family watermark atomically.
    pub async fn put_usage_batch(&self, family: FamilyId, format: i64, batch: &UsageBatch) -> Result<(), StoreError> {
        let family_key = id_bytes(family.0);
        let mut tx = self.write_transaction().await?;
        for row in &batch.rows {
            sqlx::query(
                "INSERT INTO usage_rows (
                     thread_id, message_key, family_id, side, time_ms, agent, model,
                     input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
                     output_tokens, reasoning_tokens, cost_micros, is_local
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT (thread_id, message_key) DO UPDATE SET
                     side = CASE WHEN excluded.side != '' THEN excluded.side ELSE usage_rows.side END,
                     time_ms = MAX(usage_rows.time_ms, excluded.time_ms),
                     agent = CASE WHEN excluded.agent != '' THEN excluded.agent ELSE usage_rows.agent END,
                     model = COALESCE(excluded.model, usage_rows.model),
                     input_tokens = MAX(usage_rows.input_tokens, excluded.input_tokens),
                     cache_read_tokens = MAX(usage_rows.cache_read_tokens, excluded.cache_read_tokens),
                     cache_write_tokens = MAX(usage_rows.cache_write_tokens, excluded.cache_write_tokens),
                     cache_write_1h_tokens = MAX(usage_rows.cache_write_1h_tokens, excluded.cache_write_1h_tokens),
                     output_tokens = MAX(usage_rows.output_tokens, excluded.output_tokens),
                     reasoning_tokens = MAX(usage_rows.reasoning_tokens, excluded.reasoning_tokens),
                     cost_micros = COALESCE(excluded.cost_micros, usage_rows.cost_micros),
                     is_local = MAX(usage_rows.is_local, excluded.is_local)
                 WHERE NOT EXISTS (SELECT 1 FROM usage_imported i
                     WHERE i.thread_id = excluded.thread_id AND i.message_key = excluded.message_key)",
            )
            .bind(id_bytes(row.thread.0))
            .bind(&row.message_key)
            .bind(&family_key)
            .bind(&row.side)
            .bind(row.time_ms)
            .bind(&row.agent)
            .bind(row.model.as_deref())
            .bind(u64_to_i64(row.input_tokens))
            .bind(u64_to_i64(row.cache_read_tokens))
            .bind(u64_to_i64(row.cache_write_tokens))
            .bind(u64_to_i64(row.cache_write_1h_tokens))
            .bind(u64_to_i64(row.output_tokens))
            .bind(u64_to_i64(row.reasoning_tokens))
            .bind(row.cost_micros.map(u64_to_i64))
            .bind(row.is_local)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO usage_families (family_id, format, through, state) VALUES (?, ?, ?, ?)
             ON CONFLICT (family_id) DO UPDATE SET
                 format = excluded.format, through = excluded.through, state = excluded.state",
        )
        .bind(&family_key)
        .bind(format)
        .bind(batch.through)
        .bind(batch.state.as_deref())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Forgets a family's usage rows so its deltas can be taken in from the start.
    pub async fn forget_usage_rows(&self, family: FamilyId) -> Result<(), StoreError> {
        let mut tx = self.write_transaction().await?;
        forget_family_in(&mut tx, family).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Keeps `rows`, read from an agent's own log, in place of the usage
    /// rows of the same keys, now and after any rebuild (ADR 0235).
    pub async fn put_usage_imported(&self, rows: &[UsageRow]) -> Result<(), StoreError> {
        let mut tx = self.write_transaction().await?;
        for row in rows {
            sqlx::query(
                "INSERT OR REPLACE INTO usage_imported (
                     thread_id, message_key, family_id, side, time_ms, agent, model,
                     input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
                     output_tokens, reasoning_tokens
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(id_bytes(row.thread.0))
            .bind(&row.message_key)
            .bind(id_bytes(row.family.0))
            .bind(&row.side)
            .bind(row.time_ms)
            .bind(&row.agent)
            .bind(row.model.as_deref())
            .bind(u64_to_i64(row.input_tokens))
            .bind(u64_to_i64(row.cache_read_tokens))
            .bind(u64_to_i64(row.cache_write_tokens))
            .bind(u64_to_i64(row.cache_write_1h_tokens))
            .bind(u64_to_i64(row.output_tokens))
            .bind(u64_to_i64(row.reasoning_tokens))
            .execute(&mut *tx)
            .await?;
            apply_imported_in(&mut tx, Imported::Row(row.thread, &row.message_key)).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The keys of the rows [`Self::put_usage_imported`] kept for agent `agent`.
    pub async fn usage_imported_keys(&self, agent: &str) -> Result<Vec<(ThreadId, String)>, StoreError> {
        let rows: Vec<(Vec<u8>, String)> = sqlx::query_as("SELECT thread_id, message_key FROM usage_imported WHERE agent = ?")
            .bind(agent)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(|(thread, key)| Ok((ThreadId(id_from(&thread)?), key))).collect()
    }

    /// When each session of agent `agent` started here.
    pub async fn sessions_started(&self, agent: &str) -> Result<Vec<(String, i64)>, StoreError> {
        Ok(sqlx::query_as("SELECT session_id, created_ms FROM sessions WHERE agent = ?")
            .bind(agent)
            .fetch_all(&self.pool)
            .await?)
    }

    /// The usage rows of agent `agent`'s own side, without subagents'.
    pub async fn usage_rows_of_agent(&self, agent: &str) -> Result<Vec<UsageRow>, StoreError> {
        let rows: Vec<UsageRowRead> =
            sqlx::query_as(select_usage!("WHERE agent = ? AND side = ''")).bind(agent).fetch_all(&self.pool).await?;
        rows.into_iter().map(decode_row).collect()
    }

    /// Reads usage rows optionally bounded by `[since_ms, until_ms]`.
    pub async fn usage_rows(&self, since_ms: Option<i64>, until_ms: Option<i64>) -> Result<Vec<UsageRow>, StoreError> {
        let rows: Vec<UsageRowRead> = match (since_ms, until_ms) {
            (Some(since), Some(until)) => {
                sqlx::query_as(select_usage!("WHERE time_ms >= ? AND time_ms <= ?"))
                    .bind(since)
                    .bind(until)
                    .fetch_all(&self.pool)
                    .await?
            }
            (Some(since), None) => sqlx::query_as(select_usage!("WHERE time_ms >= ?")).bind(since).fetch_all(&self.pool).await?,
            (None, Some(until)) => sqlx::query_as(select_usage!("WHERE time_ms <= ?")).bind(until).fetch_all(&self.pool).await?,
            (None, None) => sqlx::query_as(select_usage!()).fetch_all(&self.pool).await?,
        };
        rows.into_iter().map(decode_row).collect()
    }

    /// Reads all usage rows belonging to a single thread.
    pub async fn usage_rows_for_thread(&self, thread: ThreadId) -> Result<Vec<UsageRow>, StoreError> {
        let rows: Vec<UsageRowRead> =
            sqlx::query_as(select_usage!("WHERE thread_id = ?")).bind(id_bytes(thread.0)).fetch_all(&self.pool).await?;
        rows.into_iter().map(decode_row).collect()
    }

    /// Reads all usage rows belonging to a family (used for thread + family summaries).
    pub async fn usage_rows_for_family(&self, family: FamilyId) -> Result<Vec<UsageRow>, StoreError> {
        let rows: Vec<UsageRowRead> =
            sqlx::query_as(select_usage!("WHERE family_id = ?")).bind(id_bytes(family.0)).fetch_all(&self.pool).await?;
        rows.into_iter().map(decode_row).collect()
    }
}

/// Forgets a family's usage rows when its delta log is replaced or cleared,
/// keeping those imported, which no delta gives again.
pub(crate) async fn forget_family_in(connection: &mut sqlx::SqliteConnection, family: FamilyId) -> Result<(), StoreError> {
    let key = id_bytes(family.0);
    sqlx::query("DELETE FROM usage_rows WHERE family_id = ?").bind(&key).execute(&mut *connection).await?;
    sqlx::query("DELETE FROM usage_families WHERE family_id = ?").bind(&key).execute(&mut *connection).await?;
    apply_imported_in(connection, Imported::Family(family)).await
}

/// Forgets a single thread's usage rows when the thread is removed.
pub(crate) async fn forget_thread_in(connection: &mut sqlx::SqliteConnection, thread: ThreadId) -> Result<(), StoreError> {
    let thread = id_bytes(thread.0);
    sqlx::query("DELETE FROM usage_rows WHERE thread_id = ?").bind(&thread).execute(&mut *connection).await?;
    sqlx::query("DELETE FROM usage_imported WHERE thread_id = ?").bind(&thread).execute(&mut *connection).await?;
    Ok(())
}

enum Imported<'a> {
    Row(ThreadId, &'a str),
    Family(FamilyId),
}

macro_rules! apply_imported {
    ($filter:literal) => {
        concat!(
            "INSERT INTO usage_rows (
                 thread_id, message_key, family_id, side, time_ms, agent, model,
                 input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
                 output_tokens, reasoning_tokens, cost_micros, is_local
             )
             SELECT thread_id, message_key, family_id, side, time_ms, agent, model,
                 input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
                 output_tokens, reasoning_tokens, NULL, 0
             FROM usage_imported WHERE ",
            $filter,
            " ON CONFLICT (thread_id, message_key) DO UPDATE SET
                 side = excluded.side, time_ms = excluded.time_ms, agent = excluded.agent, model = excluded.model,
                 input_tokens = excluded.input_tokens, cache_read_tokens = excluded.cache_read_tokens,
                 cache_write_tokens = excluded.cache_write_tokens, cache_write_1h_tokens = excluded.cache_write_1h_tokens,
                 output_tokens = excluded.output_tokens, reasoning_tokens = excluded.reasoning_tokens,
                 cost_micros = NULL, is_local = 0"
        )
    };
}

async fn apply_imported_in(connection: &mut sqlx::SqliteConnection, which: Imported<'_>) -> Result<(), StoreError> {
    let query = match which {
        Imported::Row(thread, key) => {
            sqlx::query(apply_imported!("thread_id = ? AND message_key = ?")).bind(id_bytes(thread.0)).bind(key.to_owned())
        }
        Imported::Family(family) => sqlx::query(apply_imported!("family_id = ?")).bind(id_bytes(family.0)),
    };
    query.execute(&mut *connection).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, input: u64, cache_read: u64, model: Option<&str>) -> UsageRow {
        UsageRow {
            thread: ThreadId(1),
            message_key: key.into(),
            family: FamilyId(2),
            side: String::new(),
            time_ms: 10,
            agent: "claude-acp".into(),
            model: model.map(str::to_owned),
            input_tokens: input,
            cache_read_tokens: cache_read,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: 5,
            reasoning_tokens: 0,
            cost_micros: None,
            is_local: false,
        }
    }

    fn batch(rows: Vec<UsageRow>) -> UsageBatch {
        UsageBatch { through: 0, state: None, rows }
    }

    #[tokio::test]
    async fn an_imported_row_takes_a_turn_s_place_and_outlives_a_rebuild() {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open(dir.path()).await.expect("opens");
        let turn = row("s::t1", 900, 0, None);
        store.put_usage_batch(FamilyId(2), 1, &batch(vec![turn.clone(), row("s::t2", 7, 0, None)])).await.expect("batch");

        let imported = row("s::t1", 60, 2_000_000, Some("claude-opus-5-5"));
        store.put_usage_imported(std::slice::from_ref(&imported)).await.expect("imports");
        let read = |rows: Vec<UsageRow>, key: &str| rows.into_iter().find(|row| row.message_key == key).expect("row");
        assert_eq!(read(store.usage_rows_for_family(FamilyId(2)).await.unwrap(), "s::t1"), imported, "replaced, not merged");

        store.put_usage_batch(FamilyId(2), 1, &batch(vec![turn.clone()])).await.expect("again");
        assert_eq!(read(store.usage_rows_for_family(FamilyId(2)).await.unwrap(), "s::t1"), imported, "the turn's own stays out");

        store.forget_usage_rows(FamilyId(2)).await.expect("forgets");
        let kept = store.usage_rows_for_family(FamilyId(2)).await.unwrap();
        assert_eq!(kept, std::slice::from_ref(&imported), "a rebuild starts from the imported rows");
        store.put_usage_batch(FamilyId(2), 1, &batch(vec![turn])).await.expect("rebuilt");
        assert_eq!(read(store.usage_rows_for_family(FamilyId(2)).await.unwrap(), "s::t1"), imported);
        assert_eq!(store.usage_imported_keys("claude-acp").await.unwrap(), [(ThreadId(1), "s::t1".to_owned())]);
    }
}
