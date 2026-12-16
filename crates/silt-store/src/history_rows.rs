//! Each thread's history as rows, one per entry, so a page reads only the
//! rows it shows (ADR 0214). The daemon decides what an entry and a
//! thread's state hold; the store keeps them and pages through them.

use silt_types::{ActorId, DeltaId, FamilyId, Lamport, ThreadId};

use crate::{Store, StoreError, id_bytes, id_from, lamport_i64};

/// One entry of a thread's history, as the daemon read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    pub idx: usize,
    /// The stored `seq` of the delta it came from.
    pub pos: i64,
    pub delta: DeltaId,
    pub len: u64,
    pub opens: bool,
    pub task: bool,
    /// The family's log length it was added at.
    pub changed: u64,
    pub entry: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTurnRow {
    pub number: usize,
    pub entry: Option<usize>,
    pub prompt: String,
}

/// What a thread's rows say of it as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryThreadRow {
    pub thread: ThreadId,
    /// Its rows are its whole history: no fork nor merge reaches past them.
    pub paged: bool,
    pub entries: usize,
    pub turns: usize,
    pub state: Option<Vec<u8>>,
}

/// The thread's rows from the delta after `after` up to the one before
/// `before`, by their stored `seq`, rewound at the log length `changed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryRewind {
    pub thread: ThreadId,
    pub after: i64,
    pub before: i64,
    pub changed: u64,
}

/// What taking in a family's deltas up to `through` adds, written at once.
#[derive(Debug, Clone, Default)]
pub struct HistoryBatch {
    pub through: i64,
    pub threads: Vec<HistoryThreadRow>,
    pub entries: Vec<(ThreadId, HistoryRow)>,
    pub turns: Vec<(ThreadId, HistoryTurnRow)>,
    pub rewinds: Vec<HistoryRewind>,
}

/// What a page asks for, as `HistoryRead` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryRowsAsked {
    pub offset: usize,
    pub limit: usize,
    pub known: Option<usize>,
    pub tail: Option<usize>,
    pub before: Option<usize>,
}

/// A page read from the rows, its entries as written with whether each
/// was rewound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRowsPage {
    pub total: usize,
    pub from: usize,
    pub entries: Vec<(usize, bool, Vec<u8>)>,
    pub tasks: Vec<(usize, bool, Vec<u8>)>,
}

/// A `history_threads` row as read: thread, paged, entries, turns, state.
type ThreadRowRead = (Vec<u8>, bool, i64, i64, Option<Vec<u8>>);

fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or(0)
}

fn at(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Store {
    /// The format a family's rows were written in, and the last stored
    /// `seq` they take in.
    pub async fn history_family(&self, family: FamilyId) -> Result<Option<(i64, i64)>, StoreError> {
        Ok(sqlx::query_as("SELECT format, through FROM history_families WHERE family_id = ?")
            .bind(id_bytes(family.0))
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Every family with rows, and how far they take its deltas in.
    pub async fn history_families(&self) -> Result<Vec<(FamilyId, i64, i64)>, StoreError> {
        let rows: Vec<(Vec<u8>, i64, i64)> =
            sqlx::query_as("SELECT family_id, format, through FROM history_families").fetch_all(&self.pool).await?;
        rows.into_iter().map(|(family, format, through)| Ok((FamilyId(id_from(&family)?), format, through))).collect()
    }

    pub async fn history_threads(&self, family: FamilyId) -> Result<Vec<HistoryThreadRow>, StoreError> {
        let rows: Vec<ThreadRowRead> =
            sqlx::query_as("SELECT thread_id, paged, entries, turns, state FROM history_threads WHERE family_id = ?")
                .bind(id_bytes(family.0))
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|(thread, paged, entries, turns, state)| {
                Ok(HistoryThreadRow {
                    thread: ThreadId(id_from(&thread)?),
                    paged,
                    entries: count(entries),
                    turns: count(turns),
                    state,
                })
            })
            .collect()
    }

    /// Every thread with rows, and whether they're its whole history.
    pub async fn history_paged_threads(&self) -> Result<Vec<(ThreadId, bool)>, StoreError> {
        let rows: Vec<(Vec<u8>, bool)> =
            sqlx::query_as("SELECT thread_id, paged FROM history_threads").fetch_all(&self.pool).await?;
        rows.into_iter().map(|(thread, paged)| Ok((ThreadId(id_from(&thread)?), paged))).collect()
    }

    /// How many families with deltas have rows behind them.
    pub async fn history_rows_behind(&self) -> Result<usize, StoreError> {
        let behind: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM family_positions p
             WHERE p.seq > COALESCE((SELECT through FROM history_families h WHERE h.family_id = p.family_id), -1)",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(count(behind))
    }

    /// Whether the thread's rows are its whole history; none if it has none.
    pub async fn history_paged(&self, thread: ThreadId) -> Result<Option<bool>, StoreError> {
        Ok(sqlx::query_scalar("SELECT paged FROM history_threads WHERE thread_id = ?")
            .bind(id_bytes(thread.0))
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The stored `seq` of the family's delta whose span holds `id`.
    pub async fn delta_seq(&self, family: FamilyId, id: DeltaId) -> Result<Option<i64>, StoreError> {
        let found: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT seq, lamport, len FROM deltas WHERE family_id = ? AND actor = ? AND lamport <= ?
             ORDER BY lamport DESC LIMIT 1",
        )
        .bind(id_bytes(family.0))
        .bind(id_bytes(id.actor.0))
        .bind(lamport_i64(id.lamport))
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.filter(|(_, start, len)| lamport_i64(id.lamport) < start.saturating_add(*len)).map(|(seq, ..)| seq))
    }

    /// Writes what taking in the family's deltas added, and how far it took
    /// them, in one transaction, so the rows always match some `through`.
    pub async fn put_history_batch(&self, family: FamilyId, format: i64, batch: &HistoryBatch) -> Result<(), StoreError> {
        let family_key = id_bytes(family.0);
        let mut tx = self.write_transaction().await?;
        for thread in &batch.threads {
            let key = id_bytes(thread.thread.0);
            if !thread.paged {
                sqlx::query("DELETE FROM history_entries WHERE thread_id = ?").bind(&key).execute(&mut *tx).await?;
                sqlx::query("DELETE FROM history_turns WHERE thread_id = ?").bind(&key).execute(&mut *tx).await?;
            }
            sqlx::query(
                "INSERT INTO history_threads (thread_id, family_id, paged, entries, turns, state) VALUES (?, ?, ?, ?, ?, ?)
                 ON CONFLICT (thread_id) DO UPDATE SET family_id = excluded.family_id, paged = excluded.paged,
                     entries = excluded.entries, turns = excluded.turns, state = excluded.state",
            )
            .bind(&key)
            .bind(&family_key)
            .bind(thread.paged)
            .bind(at(thread.entries))
            .bind(at(thread.turns))
            .bind(thread.state.as_deref())
            .execute(&mut *tx)
            .await?;
        }
        for (thread, row) in &batch.entries {
            sqlx::query(
                "INSERT OR REPLACE INTO history_entries
                     (thread_id, idx, pos, actor, lamport, len, opens, task, rewound, changed, entry)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
            )
            .bind(id_bytes(thread.0))
            .bind(at(row.idx))
            .bind(row.pos)
            .bind(id_bytes(row.delta.actor.0))
            .bind(lamport_i64(row.delta.lamport))
            .bind(i64::try_from(row.len).unwrap_or(i64::MAX))
            .bind(row.opens)
            .bind(row.task)
            .bind(i64::try_from(row.changed).unwrap_or(i64::MAX))
            .bind(&row.entry)
            .execute(&mut *tx)
            .await?;
        }
        for (thread, turn) in &batch.turns {
            sqlx::query("INSERT OR REPLACE INTO history_turns (thread_id, number, entry, prompt) VALUES (?, ?, ?, ?)")
                .bind(id_bytes(thread.0))
                .bind(at(turn.number))
                .bind(turn.entry.map(at))
                .bind(&turn.prompt)
                .execute(&mut *tx)
                .await?;
        }
        for rewind in &batch.rewinds {
            sqlx::query(
                "UPDATE history_entries SET rewound = 1, changed = ?
                 WHERE thread_id = ? AND pos > ? AND pos < ? AND rewound = 0",
            )
            .bind(i64::try_from(rewind.changed).unwrap_or(i64::MAX))
            .bind(id_bytes(rewind.thread.0))
            .bind(rewind.after)
            .bind(rewind.before)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO history_families (family_id, format, through) VALUES (?, ?, ?)
             ON CONFLICT (family_id) DO UPDATE SET format = excluded.format, through = excluded.through",
        )
        .bind(&family_key)
        .bind(format)
        .bind(batch.through)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Forgets the family's rows, to take its deltas in again from the start.
    pub async fn forget_history_rows(&self, family: FamilyId) -> Result<(), StoreError> {
        let mut tx = self.write_transaction().await?;
        forget_family_in(&mut tx, family).await?;
        tx.commit().await?;
        Ok(())
    }

    /// A page of the thread's rows, as the server's index pages through its
    /// own (ADR 0183): back to the start of the turn a tail page begins in,
    /// from where the rows changed since `known`, with the entries before it
    /// that have news of a task. None unless the rows are its whole history.
    pub async fn history_rows_page(
        &self,
        thread: ThreadId,
        asked: HistoryRowsAsked,
    ) -> Result<Option<HistoryRowsPage>, StoreError> {
        let id = id_bytes(thread.0);
        let mut tx = self.pool.begin().await?;
        let kept: Option<(bool, i64)> = sqlx::query_as("SELECT paged, entries FROM history_threads WHERE thread_id = ?")
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some((true, total)) = kept else {
            return Ok(None);
        };
        let total = count(total);
        let (offset, limit) = match asked.tail {
            Some(tail) => {
                let end = asked.before.unwrap_or(total).min(total);
                let start = end.saturating_sub(tail);
                let from = match start {
                    0 => 0,
                    start => {
                        let opens: Option<i64> = sqlx::query_scalar(
                            "SELECT MAX(idx) FROM history_entries INDEXED BY history_entries_opens
                             WHERE thread_id = ? AND idx <= ? AND opens = 1",
                        )
                        .bind(&id)
                        .bind(at(start))
                        .fetch_one(&mut *tx)
                        .await?;
                        opens.map_or(0, count)
                    }
                };
                (from, end - from)
            }
            None => (asked.offset.min(total), asked.limit),
        };
        let same = match asked.known {
            None => total,
            Some(known) => {
                let first: Option<i64> =
                    sqlx::query_scalar("SELECT MIN(idx) FROM history_entries WHERE thread_id = ? AND changed > ?")
                        .bind(&id)
                        .bind(at(known))
                        .fetch_one(&mut *tx)
                        .await?;
                first.map_or(total, count)
            }
        };
        let from = offset.min(same).min(total);
        let until = from + limit.min(total - from);
        let rows: Vec<(i64, bool, Vec<u8>)> = sqlx::query_as(
            "SELECT idx, rewound, entry FROM history_entries WHERE thread_id = ? AND idx >= ? AND idx < ? ORDER BY idx",
        )
        .bind(&id)
        .bind(at(from))
        .bind(at(until))
        .fetch_all(&mut *tx)
        .await?;
        let tasks: Vec<(i64, bool, Vec<u8>)> = sqlx::query_as(
            "SELECT idx, rewound, entry FROM history_entries INDEXED BY history_entries_tasks
             WHERE thread_id = ? AND task = 1 AND idx < ? ORDER BY idx",
        )
        .bind(&id)
        .bind(at(from))
        .fetch_all(&mut *tx)
        .await?;
        let read = |rows: Vec<(i64, bool, Vec<u8>)>| {
            rows.into_iter().map(|(idx, rewound, entry)| (count(idx), rewound, entry)).collect()
        };
        Ok(Some(HistoryRowsPage { total, from, entries: read(rows), tasks: read(tasks) }))
    }

    /// The thread's turns, if its rows are its whole history.
    pub async fn history_rows_turns(&self, thread: ThreadId) -> Result<Option<Vec<HistoryTurnRow>>, StoreError> {
        let id = id_bytes(thread.0);
        let mut tx = self.pool.begin().await?;
        let paged: Option<bool> = sqlx::query_scalar("SELECT paged FROM history_threads WHERE thread_id = ?")
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await?;
        if paged != Some(true) {
            return Ok(None);
        }
        let rows: Vec<(i64, Option<i64>, String)> =
            sqlx::query_as("SELECT number, entry, prompt FROM history_turns WHERE thread_id = ? ORDER BY number")
                .bind(&id)
                .fetch_all(&mut *tx)
                .await?;
        Ok(Some(
            rows.into_iter()
                .map(|(number, entry, prompt)| HistoryTurnRow { number: count(number), entry: entry.map(count), prompt })
                .collect(),
        ))
    }

    /// The span of the delta each of the thread's rows `from..until` came
    /// from, for a page asked for whole, which reads them again.
    pub async fn history_rows_deltas(&self, thread: ThreadId, from: usize, until: usize) -> Result<Vec<DeltaId>, StoreError> {
        let rows: Vec<(Vec<u8>, i64)> = sqlx::query_as(
            "SELECT actor, lamport FROM history_entries WHERE thread_id = ? AND idx >= ? AND idx < ? ORDER BY idx",
        )
        .bind(id_bytes(thread.0))
        .bind(at(from))
        .bind(at(until))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(actor, lamport)| {
                Ok(DeltaId::new(ActorId(id_from(&actor)?), Lamport(u64::try_from(lamport).unwrap_or_default())))
            })
            .collect()
    }
}

/// Forgets the family's rows, as its log is replaced or cleared: they're
/// kept by the stored `seq`s they came from, which a log only grows from
/// otherwise.
pub(crate) async fn forget_family_in(connection: &mut sqlx::SqliteConnection, family: FamilyId) -> Result<(), StoreError> {
    let family = id_bytes(family.0);
    sqlx::query("DELETE FROM history_entries WHERE thread_id IN (SELECT thread_id FROM history_threads WHERE family_id = ?)")
        .bind(&family)
        .execute(&mut *connection)
        .await?;
    sqlx::query("DELETE FROM history_turns WHERE thread_id IN (SELECT thread_id FROM history_threads WHERE family_id = ?)")
        .bind(&family)
        .execute(&mut *connection)
        .await?;
    sqlx::query("DELETE FROM history_threads WHERE family_id = ?").bind(&family).execute(&mut *connection).await?;
    sqlx::query("DELETE FROM history_families WHERE family_id = ?").bind(&family).execute(&mut *connection).await?;
    Ok(())
}

/// Forgets the thread's rows, as the thread is removed.
pub(crate) async fn forget_thread_in(connection: &mut sqlx::SqliteConnection, thread: ThreadId) -> Result<(), StoreError> {
    let thread = id_bytes(thread.0);
    sqlx::query("DELETE FROM history_entries WHERE thread_id = ?").bind(&thread).execute(&mut *connection).await?;
    sqlx::query("DELETE FROM history_turns WHERE thread_id = ?").bind(&thread).execute(&mut *connection).await?;
    sqlx::query("DELETE FROM history_threads WHERE thread_id = ?").bind(&thread).execute(&mut *connection).await?;
    Ok(())
}
