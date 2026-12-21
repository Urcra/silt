//! Per-message token usage rows kept in the local store, taken in incrementally
//! from each family's stored deltas (ADR 0223). Mirrors `history_rows` (ADR 0214)
//! so usage analytics run off-core without loading full families or blocking
//! capture.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use silt_agents::{Entry, SavedTranscripts, Transcripts};
use silt_log::{ConvOp, Delta, Op, SessionFile};
use silt_store::{Store, UsageBatch, UsageRow};
use silt_types::{FamilyId, ThreadId};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::core::CoreError;

/// Format version of `usage_rows`; rows written in another format are rebuilt.
pub(crate) const USAGE_ROWS_FORMAT: i64 = 3;

/// Deltas taken in per transaction so SQLite write locks stay brief.
const BATCH: i64 = 1000;

/// Coalesce bursts of writes during a streaming turn before indexing.
const GREW_SETTLES: Duration = Duration::from_millis(250);

/// Delay startup catch-up slightly so initial workspace/thread reads run first.
const BEHIND_AFTER: Duration = Duration::from_secs(3);

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedUsageState {
    transcripts: SavedTranscripts,
    acp_agents: HashMap<String, String>,
    #[serde(default)]
    natives: HashMap<String, Vec<String>>,
}

#[derive(Default)]
struct UsageReading {
    transcripts: Transcripts,
    acp_agents: HashMap<String, String>,
    /// Each ACP session's ids in its agent's own log, for importing what
    /// that log says it took (ADR 0235).
    natives: HashMap<String, Vec<String>>,
}

impl UsageReading {
    fn restored(bytes: &[u8]) -> Option<Self> {
        let saved: SavedUsageState = serde_json::from_slice(bytes).ok()?;
        let transcripts = Transcripts::restored(saved.transcripts)?;
        Some(Self { transcripts, acp_agents: saved.acp_agents, natives: saved.natives })
    }

    fn saved(&self) -> Option<Vec<u8>> {
        let saved = SavedUsageState {
            transcripts: self.transcripts.saved()?,
            acp_agents: self.acp_agents.clone(),
            natives: self.natives.clone(),
        };
        serde_json::to_vec(&saved).ok()
    }

    fn take(&mut self, family: FamilyId, delta: &Delta, rows: &mut HashMap<(ThreadId, String), UsageRow>) {
        let Op::Conv(ConvOp::Native { session, file, line }) = &delta.op else {
            return;
        };
        if session.agent == silt_agents::acp::AGENT
            && let Some((agent_id, native)) = silt_agents::acp::session_of(line)
            && !agent_id.is_empty()
        {
            self.acp_agents.insert(session.id.clone(), agent_id);
            let natives = self.natives.entry(session.id.clone()).or_default();
            if !native.is_empty() && !natives.contains(&native) {
                natives.push(native);
            }
        }
        let file_side = match file {
            SessionFile::Main => None,
            SessionFile::Subagent(name) => Some(name.as_str()),
        };
        let file_key = file_side.map_or_else(|| "main".to_owned(), |name| format!("subagent:{name}"));
        let read = self.transcripts.push(&session.agent, &session.id, &file_key, line);
        let side = file_side.map(str::to_owned).or(read.side).unwrap_or_default();
        let time_ms = silt_agents::time::line_time(line).unwrap_or(delta.time_ms);
        let agent = if session.agent == silt_agents::acp::AGENT {
            self.acp_agents.get(&session.id).cloned().unwrap_or_else(|| session.agent.clone())
        } else {
            session.agent.clone()
        };
        for entry in read.entries {
            let Entry::Usage {
                message,
                input,
                output,
                cache_read,
                cache_write,
                cache_write_1h,
                reasoning,
                model,
                cost_micros,
                local,
            } = entry
            else {
                continue;
            };
            let msg_part = if message.is_empty() { delta.span.first().to_string() } else { message };
            let message_key = format!("{}:{}:{}", session.id, side, msg_part);
            let candidate = UsageRow {
                thread: delta.thread,
                message_key: message_key.clone(),
                family,
                side: side.clone(),
                time_ms,
                agent: agent.clone(),
                model,
                input_tokens: input,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                cache_write_1h_tokens: cache_write_1h,
                output_tokens: output,
                reasoning_tokens: reasoning,
                cost_micros,
                is_local: local,
            };
            merge_row(rows, candidate);
        }
    }
}

/// Folds streaming updates to the same `(thread, message_key)` inside one batch
/// using the same semantics as `usage_rows`'s `ON CONFLICT DO UPDATE`.
fn merge_row(rows: &mut HashMap<(ThreadId, String), UsageRow>, incoming: UsageRow) {
    let key = (incoming.thread, incoming.message_key.clone());
    match rows.get_mut(&key) {
        Some(existing) => {
            if !incoming.side.is_empty() {
                existing.side = incoming.side;
            }
            existing.time_ms = existing.time_ms.max(incoming.time_ms);
            if !incoming.agent.is_empty() {
                existing.agent = incoming.agent;
            }
            if incoming.model.is_some() {
                existing.model = incoming.model;
            }
            existing.input_tokens = existing.input_tokens.max(incoming.input_tokens);
            existing.cache_read_tokens = existing.cache_read_tokens.max(incoming.cache_read_tokens);
            existing.cache_write_tokens = existing.cache_write_tokens.max(incoming.cache_write_tokens);
            existing.cache_write_1h_tokens = existing.cache_write_1h_tokens.max(incoming.cache_write_1h_tokens);
            existing.output_tokens = existing.output_tokens.max(incoming.output_tokens);
            existing.reasoning_tokens = existing.reasoning_tokens.max(incoming.reasoning_tokens);
            if incoming.cost_micros.is_some() {
                existing.cost_micros = incoming.cost_micros;
            }
            existing.is_local |= incoming.is_local;
        }
        None => {
            rows.insert(key, incoming);
        }
    }
}

enum Wake {
    Grew(FamilyId),
    Behind(Vec<FamilyId>),
}

/// Background usage indexer and on-demand catch-up handle for the daemon.
#[derive(Clone)]
pub(crate) struct UsageRows {
    store: Store,
    writing: Arc<Mutex<HashMap<FamilyId, Arc<tokio::sync::Mutex<()>>>>>,
    wake: mpsc::UnboundedSender<Wake>,
}

impl UsageRows {
    pub(crate) fn start(store: Store) -> Self {
        let (wake, woken) = mpsc::unbounded_channel();
        let rows = Self { store, writing: Arc::default(), wake };
        tokio::spawn(rows.clone().write(woken));
        rows
    }

    pub(crate) fn grew_sender(&self) -> mpsc::UnboundedSender<FamilyId> {
        let (grew, mut heard) = mpsc::unbounded_channel();
        let wake = self.wake.clone();
        tokio::spawn(async move {
            while let Some(family) = heard.recv().await {
                if wake.send(Wake::Grew(family)).is_err() {
                    return;
                }
            }
        });
        grew
    }

    pub(crate) fn take_in_behind(&self, families: Vec<FamilyId>) {
        let wake = self.wake.clone();
        tokio::spawn(async move {
            tokio::time::sleep(BEHIND_AFTER).await;
            let _ = wake.send(Wake::Behind(families));
        });
    }

    async fn write(self, mut woken: mpsc::UnboundedReceiver<Wake>) {
        let mut grew: Vec<FamilyId> = Vec::new();
        let mut behind: VecDeque<FamilyId> = VecDeque::new();
        let mut taken_behind = 0_usize;
        let mut retried: HashSet<FamilyId> = HashSet::new();
        loop {
            while let Ok(wake) = woken.try_recv() {
                match wake {
                    Wake::Grew(family) if !grew.contains(&family) => grew.push(family),
                    Wake::Grew(_) => {}
                    Wake::Behind(families) => behind.extend(families),
                }
            }
            if !grew.is_empty() {
                tokio::time::sleep(GREW_SETTLES).await;
                while let Ok(wake) = woken.try_recv() {
                    match wake {
                        Wake::Grew(family) if !grew.contains(&family) => grew.push(family),
                        Wake::Grew(_) => {}
                        Wake::Behind(families) => behind.extend(families),
                    }
                }
                for family in std::mem::take(&mut grew) {
                    if let Err(error) = self.catch_up(family).await {
                        warn!(%error, %family, "could not index family usage rows");
                    }
                }
                continue;
            }
            if let Some(family) = behind.pop_front() {
                match self.catch_up(family).await {
                    Ok(took) if took > 0 => taken_behind += 1,
                    Ok(_) => {}
                    Err(error) => {
                        warn!(%error, %family, "could not index family usage rows");
                        // Once more after the others, as a store busy for
                        // longer than its timeout refuses a write.
                        if retried.insert(family) {
                            behind.push_back(family);
                        }
                    }
                }
                if behind.is_empty() && taken_behind > 0 {
                    info!(families = taken_behind, "family usage rows indexed");
                    taken_behind = 0;
                }
                continue;
            }
            match woken.recv().await {
                Some(Wake::Grew(family)) => grew.push(family),
                Some(Wake::Behind(families)) => behind.extend(families),
                None => return,
            }
        }
    }

    fn writer(&self, family: FamilyId) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(self.writing.lock().unwrap_or_else(PoisonError::into_inner).entry(family).or_default())
    }

    /// Indexes deltas stored past `usage_families.through` for `family`.
    pub(crate) async fn catch_up(&self, family: FamilyId) -> Result<i64, CoreError> {
        let writer = self.writer(family);
        let _writing = writer.lock().await;
        catch_up_family_unlocked(&self.store, family).await
    }

    /// Catches up every family whose usage rows are behind its stored deltas.
    pub(crate) async fn catch_up_all(&self) -> Result<usize, CoreError> {
        let behind = self.store.usage_families_behind(USAGE_ROWS_FORMAT).await?;
        let mut updated = 0;
        for family in behind {
            if self.catch_up(family).await? > 0 {
                updated += 1;
            }
        }
        Ok(updated)
    }
}

/// Catches up one family directly against `store` (used in one-shot/non-resident contexts).
pub(crate) async fn catch_up_family_in(store: &Store, family: FamilyId) -> Result<i64, CoreError> {
    catch_up_family_unlocked(store, family).await
}

/// Catches up every behind family directly against `store`.
pub(crate) async fn catch_up_all_in(store: &Store) -> Result<usize, CoreError> {
    let behind = store.usage_families_behind(USAGE_ROWS_FORMAT).await?;
    let mut updated = 0;
    for family in behind {
        if catch_up_family_unlocked(store, family).await? > 0 {
            updated += 1;
        }
    }
    Ok(updated)
}

/// Each ACP session of `family` with its ids in its agent's own log, as
/// far as its usage rows have been taken in.
pub(crate) async fn natives_in(store: &Store, family: FamilyId) -> Result<HashMap<String, Vec<String>>, CoreError> {
    let saved = store.usage_family(family).await?.filter(|saved| saved.format == USAGE_ROWS_FORMAT);
    Ok(saved.and_then(|saved| UsageReading::restored(saved.state.as_deref()?)).map(|reading| reading.natives).unwrap_or_default())
}

async fn catch_up_family_unlocked(store: &Store, family: FamilyId) -> Result<i64, CoreError> {
    let (mut through, mut reading) = match store.usage_family(family).await? {
        Some(saved) if saved.format == USAGE_ROWS_FORMAT => match saved.state.as_deref().and_then(UsageReading::restored) {
            Some(reading) => (saved.through, reading),
            None if saved.through < 0 => (saved.through, UsageReading::default()),
            None => {
                store.forget_usage_rows(family).await?;
                (-1, UsageReading::default())
            }
        },
        Some(_) => {
            store.forget_usage_rows(family).await?;
            (-1, UsageReading::default())
        }
        None => (-1, UsageReading::default()),
    };
    let Some(last) = store.position(family).await? else {
        return Ok(0);
    };
    if last <= through {
        return Ok(0);
    }
    let from = through;
    while through < last {
        let start = through + 1;
        let end = ((start / BATCH + 1) * BATCH).min(last + 1);
        let reader = store.delta_reader().clone();
        let read = tokio::task::spawn_blocking(move || {
            let mut rows = HashMap::new();
            let mut seq = start;
            for delta in reader.deltas(family, start..end) {
                reading.take(family, &delta?, &mut rows);
                seq += 1;
            }
            let state = reading.saved();
            Ok::<_, silt_store::StoreError>((reading, rows, state, seq))
        })
        .await
        .map_err(|error| CoreError::Invalid(format!("indexing usage rows stopped: {error}")))?;
        let (back, rows, state, read_to) = read?;
        reading = back;
        if read_to != end {
            return Err(CoreError::Invalid(format!(
                "the store holds {} of family {family}'s deltas {start}..{end}",
                read_to - start
            )));
        }
        let batch = UsageBatch { through: end - 1, state, rows: rows.into_values().collect() };
        store.put_usage_batch(family, USAGE_ROWS_FORMAT, &batch).await?;
        through = end - 1;
    }
    Ok(through - from)
}

#[cfg(test)]
mod tests {
    use silt_log::{Author, Family, SessionRef};
    use silt_types::ActorId;

    use super::*;

    const FAMILY: FamilyId = FamilyId(42);
    const THREAD: ThreadId = ThreadId(10);

    async fn open_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path()).await.expect("opens");
        store
            .create_thread(&silt_store::ThreadRecord {
                id: THREAD,
                family: FAMILY,
                repo_root: std::path::PathBuf::new(),
                repo: "example.com/silt".into(),
                created_ms: 1_700_000_000_000,
                owner: String::new(),
            })
            .await
            .expect("thread");
        (dir, store)
    }

    #[tokio::test]
    async fn indexes_streaming_dedup_subagents_and_acp_incrementally() {
        let (_dir, store) = open_store().await;
        let mut family = Family::new();
        let mut make_delta = |session: SessionRef, file: SessionFile, time_ms: i64, line: String| {
            let parents = family.thread_head(THREAD);
            let op = Op::Conv(ConvOp::Native { session, file, line });
            let delta = family.delta(ActorId(1), THREAD, Author::User, time_ms, parents, op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            delta
        };

        // Claude streaming updates for the same message id should deduplicate to the final output.
        let claude = SessionRef { agent: "claude-code".into(), id: "c1".into() };
        let acp = SessionRef { agent: "acp".into(), id: "acp-1".into() };
        let batch1 = vec![
            make_delta(
                claude.clone(),
                SessionFile::Main,
                1_775_000_000_000,
                serde_json::json!({
                    "type": "assistant",
                    "timestamp": "2026-04-01T10:00:00Z",
                    "message": {
                        "id": "msg_1",
                        "model": "claude-opus-4-6",
                        "role": "assistant",
                        "content": [{"type": "text", "text": "part 1"}],
                        "usage": {"input_tokens": 100, "cache_read_input_tokens": 500, "cache_creation_input_tokens": 200, "output_tokens": 12}
                    }
                })
                .to_string(),
            ),
            make_delta(
                claude.clone(),
                SessionFile::Main,
                1_775_000_001_000,
                serde_json::json!({
                    "type": "assistant",
                    "timestamp": "2026-04-01T10:00:02Z",
                    "message": {
                        "id": "msg_1",
                        "model": "claude-opus-4-6",
                        "role": "assistant",
                        "content": [{"type": "text", "text": "part 1 + 2"}],
                        "usage": {"input_tokens": 100, "cache_read_input_tokens": 500, "cache_creation_input_tokens": 200, "output_tokens": 85}
                    }
                })
                .to_string(),
            ),
            // Subagent line.
            make_delta(
                claude,
                SessionFile::Subagent("agent-sub1".into()),
                1_775_000_005_000,
                serde_json::json!({
                    "type": "assistant",
                    "message": {
                        "id": "msg_sub",
                        "model": "claude-sonnet-4-6",
                        "role": "assistant",
                        "content": [{"type": "text", "text": "sub"}],
                        "usage": {"input_tokens": 40, "output_tokens": 20}
                    }
                })
                .to_string(),
            ),
            // ACP session header in first batch, usage line in second batch to test saved state across catch-up.
            make_delta(acp.clone(), SessionFile::Main, 1_775_000_010_000, silt_agents::acp::session("local", "Local", "nat-1")),
        ];

        store.append_deltas(FAMILY, &batch1).await.expect("append batch 1");
        let rows = UsageRows::start(store.clone());
        assert_eq!(rows.catch_up(FAMILY).await.expect("catch up 1"), 4);

        // Append second batch: ACP usage line for the session whose header was in batch 1.
        let batch2 = vec![make_delta(
            acp,
            SessionFile::Main,
            1_775_000_020_000,
            silt_agents::acp::usage_detailed("u1", 300, 60, 120, 0, 15, Some("qwen2.5-coder:32b"), true),
        )];
        store.append_deltas(FAMILY, &batch2).await.expect("append batch 2");
        assert_eq!(rows.catch_up(FAMILY).await.expect("catch up 2"), 1);
        assert_eq!(store.usage_rows_behind(USAGE_ROWS_FORMAT).await.expect("behind"), 0);

        let indexed = store.usage_rows_for_thread(THREAD).await.expect("query");
        assert_eq!(indexed.len(), 3, "deduped main claude + subagent claude + local acp");

        let main_claude = indexed.iter().find(|r| r.message_key == "c1::msg_1").expect("main claude");
        assert_eq!(main_claude.input_tokens, 100);
        assert_eq!(main_claude.cache_read_tokens, 500);
        assert_eq!(main_claude.cache_write_tokens, 200);
        assert_eq!(main_claude.output_tokens, 85, "streaming update kept final output tokens");
        assert_eq!(main_claude.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(main_claude.side, "");

        let sub = indexed.iter().find(|r| r.side == "agent-sub1").expect("subagent");
        assert_eq!(sub.model.as_deref(), Some("claude-sonnet-4-6"));

        let local = indexed.iter().find(|r| r.message_key == "acp-1::u1").expect("acp local");
        assert_eq!(local.agent, "local", "ACP session agent restored across incremental batches");
        assert_eq!(local.model.as_deref(), Some("qwen2.5-coder:32b"));
        assert!(local.is_local);
        assert_eq!(local.reasoning_tokens, 15);
    }

    #[tokio::test]
    async fn replacing_family_log_rebuilds_usage_rows() {
        let (_dir, store) = open_store().await;
        let mut family = Family::new();
        let session = SessionRef { agent: "acp".into(), id: "a1".into() };
        let line = silt_agents::acp::usage_detailed("u1", 50, 10, 0, 0, 0, Some("gpt-5.2"), false);
        let delta = family.delta(
            ActorId(1),
            THREAD,
            Author::User,
            1_775_000_000_000,
            family.thread_head(THREAD),
            Op::Conv(ConvOp::Native { session, file: SessionFile::Main, line }),
        );
        family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
        store.append_deltas(FAMILY, std::slice::from_ref(&delta)).await.expect("append");

        let rows = UsageRows::start(store.clone());
        rows.catch_up(FAMILY).await.expect("catch up");
        assert_eq!(store.usage_rows_for_thread(THREAD).await.expect("read").len(), 1);

        store.replace_deltas(FAMILY, std::slice::from_ref(&delta)).await.expect("replace");
        assert!(store.usage_family(FAMILY).await.expect("state").is_none());
        assert!(store.usage_rows_for_thread(THREAD).await.expect("cleared").is_empty());

        rows.catch_up(FAMILY).await.expect("rebuild");
        assert_eq!(store.usage_rows_for_thread(THREAD).await.expect("rebuilt").len(), 1);
    }
}
