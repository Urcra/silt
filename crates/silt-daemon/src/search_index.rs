//! Search rows of deltas pulled from a server, written off the agent's
//! side (#799): reading the deltas, parsing their agents' lines and
//! writing the rows took the side 100–250 ms a turn right after a catch-up,
//! and live lines and pages waited behind it.

use silt_agents::Transcripts;
use silt_log::{ConvOp, Delta, Op};
use silt_store::{SearchRow, Store, StoreError};
use tokio::sync::mpsc;
use tracing::warn;

/// Deltas read and indexed at once: a write transaction holds the store's
/// writer for its rows, so it's kept short.
const INDEX_BATCH: i64 = 1000;

/// The task writing pending search rows, started when first asked.
#[derive(Default)]
pub(crate) struct SearchIndexer(Option<mpsc::UnboundedSender<()>>);

impl SearchIndexer {
    /// Has the task write the rows still pending, starting it if it isn't
    /// running.
    pub(crate) fn kick(&mut self, store: &Store) {
        if self.0.as_ref().is_some_and(|kicks| kicks.send(()).is_ok()) {
            return;
        }
        let (kicks, asked) = mpsc::unbounded_channel();
        let _ = kicks.send(());
        tokio::spawn(write_pending(store.clone(), asked));
        self.0 = Some(kicks);
    }
}

/// Writes every pending row each time it's asked, a batch at a time,
/// until none is left.
async fn write_pending(store: Store, mut asked: mpsc::UnboundedReceiver<()>) {
    let mut transcripts = Transcripts::default();
    while asked.recv().await.is_some() {
        while asked.try_recv().is_ok() {}
        loop {
            match write_batch(&store, transcripts).await {
                Ok((kept, more)) => {
                    transcripts = kept;
                    if !more {
                        break;
                    }
                }
                Err(error) => {
                    warn!(%error, "could not write the search rows of pulled deltas; they're written when asked again");
                    transcripts = Transcripts::default();
                    break;
                }
            }
        }
    }
}

/// Writes one batch of the first family's pending rows; whether any was
/// pending.
async fn write_batch(store: &Store, transcripts: Transcripts) -> Result<(Transcripts, bool), StoreError> {
    let Some((family, from)) = store.pending_search().await?.into_iter().next() else {
        return Ok((transcripts, false));
    };
    let to = from + INDEX_BATCH;
    let deltas = store.deltas_in(family, from..to).await?;
    let (transcripts, rows) = tokio::task::spawn_blocking(move || {
        let mut transcripts = transcripts;
        let rows = search_rows(&mut transcripts, &deltas);
        (transcripts, rows)
    })
    .await
    .map_err(std::io::Error::other)?;
    store.write_pending_search(family, &rows, to - 1).await?;
    Ok((transcripts, true))
}

/// What search finds of `deltas`: the entries of their agents' lines.
pub(crate) fn search_rows(transcripts: &mut Transcripts, deltas: &[Delta]) -> Vec<SearchRow> {
    let mut rows = Vec::new();
    for delta in deltas {
        if let Op::Conv(ConvOp::Native { .. }) = &delta.op {
            for entry in crate::transcripts::all_entries(transcripts, delta) {
                if let Some(body) = entry.indexed_text().filter(|text| !text.trim().is_empty()) {
                    rows.push(SearchRow {
                        thread: delta.thread,
                        delta: delta.span.first(),
                        kind: entry.kind().to_owned(),
                        body,
                        time_ms: delta.time_ms,
                    });
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use silt_log::{Author, Family, SessionFile, SessionRef};
    use silt_store::ThreadRecord;
    use silt_types::{ActorId, FamilyId, ThreadId};

    use super::*;

    const THREAD: ThreadId = ThreadId(7);
    const FAMILY: FamilyId = FamilyId(9);

    fn line(text: &str) -> Op {
        let session = SessionRef { agent: silt_agents::acp::AGENT.into(), id: "s".into() };
        let line = serde_json::json!({"t": "prompt", "text": text}).to_string();
        Op::Conv(ConvOp::Native { session, file: SessionFile::Main, line })
    }

    #[tokio::test]
    async fn pulled_deltas_are_found_by_search_once_their_rows_are_written_off_the_core() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = Store::open(data.path()).await.expect("opens");
        let record = ThreadRecord {
            id: THREAD,
            family: FAMILY,
            repo_root: data.path().to_owned(),
            repo: "example.com/repo".into(),
            created_ms: 1,
            owner: String::new(),
        };
        store.create_thread(&record).await.expect("thread");
        let mut family = Family::new();
        // More than a batch, so the task goes on past its first.
        let pulled: Vec<Delta> = (0..INDEX_BATCH + 5)
            .map(|at| {
                let text =
                    if at == INDEX_BATCH + 2 { "a farewell past the first batch".to_owned() } else { format!("line {at}") };
                let delta = family.delta(ActorId(2), THREAD, Author::User, at, family.thread_head(THREAD), line(&text));
                family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
                delta
            })
            .collect();
        store.append_deltas_unindexed(FAMILY, &pulled).await.expect("appends");

        let mut indexer = SearchIndexer::default();
        indexer.kick(&store);
        for _ in 0..500 {
            if store.pending_search().await.expect("pending").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(store.pending_search().await.expect("pending").is_empty(), "every row written");
        assert_eq!(store.search("farewell", 10).await.expect("searches").len(), 1);

        // Asked again with nothing pending, it waits for the next.
        let more = family.delta(ActorId(2), THREAD, Author::User, 5_000, family.thread_head(THREAD), line("another goodbye"));
        store.append_deltas_unindexed(FAMILY, std::slice::from_ref(&more)).await.expect("appends");
        indexer.kick(&store);
        for _ in 0..500 {
            if !store.search("goodbye", 10).await.expect("searches").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(store.search("goodbye", 10).await.expect("searches").len(), 1);
    }
}
