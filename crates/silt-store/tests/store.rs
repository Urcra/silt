use std::path::PathBuf;

use silt_crdt::{InodeKind, Parent};
use silt_log::{Author, Content, Family, Op};
use silt_store::{
    AgentMessageKind, AgentRunRecord, BlobStore, DiskFile, FolderFile, ParkedWrite, SearchHit, SearchRow, SessionFileOffset,
    SessionRead, SessionRecord, Snapshot, Store, ThreadRecord, ThreadSeenRecord,
};
use silt_types::{ActorId, BlobHash, DeltaId, FamilyId, Frontier, Lamport, ThreadId};

const THREAD: ThreadId = ThreadId(11);
const FAMILY: FamilyId = FamilyId(22);

async fn store_with_thread() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).await.expect("opens");
    add_thread(&store).await;
    (dir, store)
}

async fn add_thread(store: &Store) {
    store
        .create_thread(&ThreadRecord {
            id: THREAD,
            family: FAMILY,
            repo_root: PathBuf::from("/repo"),
            repo: "github.com/u/repo".into(),
            created_ms: 1,
            owner: String::new(),
        })
        .await
        .expect("thread");
}

#[tokio::test]
async fn deltas_round_trip_in_order_across_reopen() {
    let (dir, store) = store_with_thread().await;
    let mut family = Family::new();
    let mut appended = Vec::new();
    for name in ["a.txt", "b.txt"] {
        let delta = family.delta(
            ActorId(1),
            THREAD,
            Author::User,
            5,
            family.thread_head(THREAD),
            Op::Create {
                kind: InodeKind::File,
                parent: Parent::Root,
                name: name.into(),
                content: Content::Empty,
                executable: false,
            },
        );
        family.apply(delta.clone(), &mut std::collections::HashMap::new()).expect("applies");
        store.append_deltas(FAMILY, std::slice::from_ref(&delta)).await.expect("appends");
        appended.push(delta);
    }
    drop(store);

    let store = Store::open(dir.path()).await.expect("reopens");
    assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended);
    assert_eq!(store.families().await.expect("families"), vec![FAMILY]);
    assert_eq!(store.threads().await.expect("threads")[0].id, THREAD);
}

#[tokio::test]
async fn a_long_family_reads_the_same_once_packed_into_chunks() {
    let (_dir, store) = store_with_thread().await;
    let appended = titles(2_500);
    // Unevenly, so packing happens partway through a batch.
    for batch in appended.chunks(700) {
        store.append_deltas(FAMILY, batch).await.expect("appends");
    }
    assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended);
    for after in [0, 998, 999, 1_000, 1_500, 1_999, 2_000, 2_400, 2_499] {
        let from = usize::try_from(after + 1).expect("a position");
        assert_eq!(store.deltas_after(FAMILY, after).await.expect("loads"), appended[from..], "after {after}");
    }

    for seqs in [0..0, 0..1, 998..1_002, 999..1_000, 1_999..2_001, 2_400..2_500, 0..2_500, 1_999..i64::MAX, 2_499..i64::MAX] {
        let from = usize::try_from(seqs.start).expect("a position");
        let to = usize::try_from(seqs.end).unwrap_or(usize::MAX).min(appended.len());
        assert_eq!(store.deltas_in(FAMILY, seqs.clone()).await.expect("reads"), appended[from..to], "{seqs:?}");
        let pages: Vec<_> = store.delta_reader().pages(FAMILY, seqs.clone()).collect::<Result<_, _>>().expect("reads");
        assert!(pages.iter().all(|page| page.len() <= 1_000), "{seqs:?}: a chunk at most at a time");
        let mut at = seqs.start;
        for page in &pages {
            assert_eq!(page.seqs().start, at, "{seqs:?}: one page after another");
            at = page.seqs().end;
        }
        let decoded: Vec<_> =
            pages.into_iter().flat_map(silt_store::StoredPage::into_deltas).collect::<Result<_, _>>().expect("decodes");
        assert_eq!(decoded, appended[from..to], "{seqs:?}");
    }

    for positions in
        [vec![], vec![0], vec![5, 6, 998, 999, 1_000, 1_001, 2_499], vec![1_500, 2_000, 2_001, 2_498], vec![2_499, 2_500, 9_000]]
    {
        let read: Vec<(i64, _)> = store.delta_reader().deltas_at(FAMILY, &positions).collect::<Result<_, _>>().expect("reads");
        let stored: Vec<i64> = positions.iter().copied().filter(|position| *position < 2_500).collect();
        let expected: Vec<(i64, _)> = stored.iter().map(|position| (*position, appended[*position as usize].clone())).collect();
        assert_eq!(read, expected, "{positions:?}: those stored, each with its position");
    }

    let (sender, visited) = std::sync::mpsc::channel();
    let visit = move |delta| sender.send(delta).expect("received");
    drop(store.visit_deltas(FAMILY, 0..i64::MAX, visit).await.expect("visits"));
    assert_eq!(visited.into_iter().collect::<Vec<_>>(), appended, "visited in order");

    let stored = store.stored_size(FAMILY).await.expect("sizes");
    assert!(stored > 0 && stored < store.family_size(FAMILY).await.expect("sizes") + 1, "what its chunks and last rows hold");

    store.replace_deltas(FAMILY, &appended[..10]).await.expect("replaces");
    assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended[..10], "chunks of the replaced deltas are gone");
    assert_eq!(store.delta_reader().read(FAMILY, 0..i64::MAX).expect("reads"), appended[..10], "and read so off the pool too");
}

/// A tool's output as a test run repeats it, 200 KiB a line.
fn long_lines(count: usize) -> Vec<silt_log::Delta> {
    let mut family = Family::new();
    (0..count)
        .map(|index| {
            let op = Op::Conv(silt_log::ConvOp::Title(format!("{index}: {}", "test a ... ok\n".repeat(15_000))));
            let delta = family.delta(ActorId(1), THREAD, Author::User, 5, family.thread_head(THREAD), op);
            family.apply(delta.clone(), &mut std::collections::HashMap::new()).expect("applies");
            delta
        })
        .collect()
}

/// The bytes the store keeps in rows, then in chunks.
async fn stored_bytes(dir: &std::path::Path) -> (i64, i64) {
    let raw = sqlx::SqlitePool::connect(&format!("sqlite://{}", dir.join("silt.sqlite").display())).await.expect("connects");
    let sizes = sqlx::query_as(
        "SELECT (SELECT COALESCE(SUM(LENGTH(data)), 0) FROM deltas),
                (SELECT COALESCE(SUM(LENGTH(data)), 0) FROM delta_chunks)",
    )
    .fetch_one(&raw)
    .await
    .expect("sizes");
    raw.close().await;
    sizes
}

#[tokio::test]
async fn a_recording_session_s_long_lines_go_into_chunks_as_it_records() {
    let (dir, store) = store_with_thread().await;
    let appended = long_lines(40);
    for delta in &appended {
        store.append_deltas(FAMILY, std::slice::from_ref(delta)).await.expect("appends");
    }
    let (rows, chunks) = stored_bytes(dir.path()).await;
    assert!(rows < 1 << 20, "{rows} bytes left in rows");
    assert!(chunks < 1 << 20, "{chunks} bytes of chunks");
    assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended);
    for after in [0, 1, 2, 20, 38] {
        let from = usize::try_from(after + 1).expect("a position");
        assert_eq!(store.deltas_after(FAMILY, after).await.expect("loads"), appended[from..], "after {after}");
    }
    let ids = [appended[0].span.first(), appended[17].span.first(), appended[39].span.first()];
    let wanted = [&appended[0], &appended[17], &appended[39]].map(Clone::clone);
    assert_eq!(store.deltas_by_id(FAMILY, &ids).await.expect("reads"), wanted);
}

#[tokio::test]
async fn compacting_packs_the_long_rows_a_store_kept_before_chunks_closed_by_their_bytes() {
    let (dir, store) = store_with_thread().await;
    let appended = long_lines(40);
    store.append_deltas(FAMILY, &appended).await.expect("appends");
    // Every delta in its row, as a store recording before kept fewer than
    // a thousand.
    let raw =
        sqlx::SqlitePool::connect(&format!("sqlite://{}", dir.path().join("silt.sqlite").display())).await.expect("connects");
    for (seq, delta) in appended.iter().enumerate() {
        sqlx::query("UPDATE deltas SET data = ? WHERE seq = ?")
            .bind(silt_log::encode_stored(delta).expect("encodes"))
            .bind(i64::try_from(seq).expect("a position"))
            .execute(&raw)
            .await
            .expect("unpacks");
    }
    sqlx::query("DELETE FROM delta_chunks").execute(&raw).await.expect("unpacks");
    raw.close().await;
    assert!(stored_bytes(dir.path()).await.0 > 4 << 20);

    store.compact().await.expect("compacts");
    let (rows, chunks) = stored_bytes(dir.path()).await;
    assert!(rows < 1 << 20, "{rows} bytes left in rows");
    assert!(chunks < 1 << 20, "{chunks} bytes of chunks");
    assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended);
}

#[tokio::test]
async fn a_family_large_enough_to_decode_on_several_threads_reads_the_same() {
    let (_dir, store) = store_with_thread().await;
    // Text that barely compresses, so its chunks pass the size decoded on several threads.
    let mut seed = 7_u64;
    let mut noise = |length: usize| -> String {
        (0..length)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[(seed >> 58) as usize])
            })
            .collect()
    };
    let mut family = Family::new();
    let appended: Vec<_> = (0..6_300)
        .map(|_| {
            let op = Op::Conv(silt_log::ConvOp::Title(noise(1_500)));
            let delta = family.delta(ActorId(1), THREAD, Author::User, 5, family.thread_head(THREAD), op);
            family.apply(delta.clone(), &mut std::collections::HashMap::new()).expect("applies");
            delta
        })
        .collect();
    store.append_deltas(FAMILY, &appended).await.expect("appends");
    for range in [0..6_300, 1..6_299, 999..5_001, 2_000..2_001] {
        let seqs = i64::try_from(range.start).expect("a position")..i64::try_from(range.end).expect("a position");
        assert_eq!(store.delta_reader().read(FAMILY, seqs).expect("decodes"), appended[range.clone()], "{range:?}");
    }
}

#[tokio::test]
async fn deltas_are_read_by_id_from_chunks_and_rows_alike() {
    let (_dir, store) = store_with_thread().await;
    let appended = titles(1_200);
    store.append_deltas(FAMILY, &appended).await.expect("appends");
    let wanted = [&appended[5], &appended[999], &appended[1_000], &appended[1_199]];
    let ids: Vec<DeltaId> = wanted.iter().map(|delta| delta.span.first()).collect();
    let found = store.deltas_by_id(FAMILY, &ids).await.expect("reads");
    assert_eq!(found, wanted.map(Clone::clone), "in a chunk and in rows after it");
    let unknown = DeltaId::new(ActorId(9), Lamport(3));
    assert!(store.deltas_by_id(FAMILY, &[unknown]).await.expect("reads").is_empty());
}

#[tokio::test]
async fn which_deltas_are_stored_is_told_by_their_ids_in_chunks_and_rows_alike() {
    let (_dir, store) = store_with_thread().await;
    let appended = titles(1_200);
    store.append_deltas(FAMILY, &appended[..1_100]).await.expect("appends");
    let ids: Vec<DeltaId> = [5, 999, 1_000, 1_099, 1_100, 1_199].map(|at| appended[at].span.first()).to_vec();
    let stored = store.stored_ids(FAMILY, &ids).await.expect("reads");
    assert_eq!(stored, ids[..4].iter().copied().collect(), "in a chunk and in rows after it, and not what isn't stored");
    assert!(store.stored_ids(FamilyId(7), &ids).await.expect("reads").is_empty(), "another family's");
}

#[tokio::test]
async fn search_rows_written_after_their_deltas_are_pending_until_written() {
    let (_dir, store) = store_with_thread().await;
    store.append_deltas(FAMILY, &titles(10)).await.expect("appends");
    let pulled = titles(31);
    store.append_deltas_unindexed(FAMILY, &pulled[10..30]).await.expect("appends");
    assert_eq!(store.deltas(FAMILY).await.expect("loads"), pulled[..30]);
    assert_eq!(store.pending_search().await.expect("pending"), vec![(FAMILY, 10)]);
    store.append_deltas_unindexed(FAMILY, &pulled[30..]).await.expect("appends");
    assert_eq!(store.pending_search().await.expect("pending"), vec![(FAMILY, 10)], "the first unwritten stays");

    let row = |delta: &silt_log::Delta, body: &str| silt_store::SearchRow {
        thread: THREAD,
        delta: delta.span.first(),
        kind: "user".into(),
        body: body.into(),
        time_ms: delta.time_ms,
    };
    store.write_pending_search(FAMILY, &[row(&pulled[12], "halfway there")], 19).await.expect("writes");
    assert_eq!(store.pending_search().await.expect("pending"), vec![(FAMILY, 20)]);
    store.write_pending_search(FAMILY, &[row(&pulled[25], "the rest")], 30).await.expect("writes");
    assert!(store.pending_search().await.expect("pending").is_empty());
    assert_eq!(store.search("halfway", 10).await.expect("searches").len(), 1);
    assert_eq!(store.search("rest", 10).await.expect("searches").len(), 1);
}

#[tokio::test]
async fn compacting_compresses_the_chunks_stored_plain_and_reads_back_the_same() {
    let (dir, store) = store_with_thread().await;
    let appended = titles(2_500);
    store.append_deltas(FAMILY, &appended).await.expect("appends");
    // A chunk as stores before ADR 0035 kept it: packed, not compressed.
    let raw =
        sqlx::SqlitePool::connect(&format!("sqlite://{}", dir.path().join("silt.sqlite").display())).await.expect("connects");
    let (first, data): (i64, Vec<u8>) = sqlx::query_as("SELECT first_seq, data FROM delta_chunks ORDER BY first_seq LIMIT 1")
        .fetch_one(&raw)
        .await
        .expect("a chunk");
    let packed = zstd::stream::decode_all(data.as_slice()).expect("decompresses");
    sqlx::query("UPDATE delta_chunks SET codec = 0, data = ? WHERE first_seq = ?")
        .bind(&packed)
        .bind(first)
        .execute(&raw)
        .await
        .expect("stores it plain");
    raw.close().await;
    let before = store.reclaimable().await.expect("measures");
    assert_eq!(before.plain_chunks, 1);
    assert!(before.is_worth_it());

    let compacted = store.compact().await.expect("compacts");
    assert_eq!(compacted.recompressed, 1);
    assert!(compacted.after <= compacted.before);
    assert_eq!(store.reclaimable().await.expect("measures").plain_chunks, 0);
    assert!(!store.reclaimable().await.expect("measures").is_worth_it());
    assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended);
}

#[tokio::test]
async fn deltas_appended_one_by_one_or_all_at_once_read_the_same() {
    let appended = titles(2_100);
    let (_dir, one_by_one) = store_with_thread().await;
    for delta in &appended {
        one_by_one.append_deltas(FAMILY, std::slice::from_ref(delta)).await.expect("appends");
    }
    let (_other, at_once) = store_with_thread().await;
    at_once.append_deltas(FAMILY, &appended).await.expect("appends");
    for store in [&one_by_one, &at_once] {
        assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended);
        assert_eq!(store.deltas_after(FAMILY, 1_500).await.expect("loads"), appended[1_501..]);
        assert_eq!(store.position(FAMILY).await.expect("position"), Some(2_099));
    }
}

#[tokio::test]
async fn a_failed_append_stores_none_of_its_deltas_rows_or_progress() {
    let (_dir, store) = store_with_thread().await;
    let checkout = store.add_checkout(THREAD, &PathBuf::from("/repo"), ActorId(5), false, 1).await.expect("checkout");
    let session =
        SessionRecord { agent: "claude-code".into(), session_id: "abc".into(), thread: THREAD, checkout_id: checkout.id };
    store.add_session(&session, 1).await.expect("session");
    let appended = titles(1_500);
    store.append_deltas(FAMILY, &appended[..10]).await.expect("appends");

    // The last delta is one stored already, which the store refuses.
    let mut batch = appended[10..].to_vec();
    batch.push(appended[0].clone());
    let rows: Vec<SearchRow> = batch
        .iter()
        .map(|delta| SearchRow {
            thread: THREAD,
            delta: delta.span.first(),
            kind: "user".into(),
            body: "unindexed".into(),
            time_ms: delta.time_ms,
        })
        .collect();
    let offset = SessionFileOffset { file: "main".into(), path: PathBuf::from("/t.jsonl"), offset: 99 };
    let read = SessionRead { agent: "claude-code", session_id: "abc", offset: &offset };
    let refused = store.append_deltas_with(FAMILY, &batch, &rows, Some(read)).await;
    assert!(matches!(refused, Err(silt_store::StoreError::IdsTaken)), "{refused:?}");

    assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended[..10]);
    assert!(store.search("unindexed", 10).await.expect("search").is_empty());
    assert!(store.session_offsets("claude-code", "abc").await.expect("offsets").is_empty());
    store.append_deltas(FAMILY, &appended[10..]).await.expect("appends what's left");
    assert_eq!(store.deltas(FAMILY).await.expect("loads"), appended);
}

#[tokio::test]
async fn search_rows_appended_in_bulk_are_found_and_go_with_their_family() {
    let (_dir, store) = store_with_thread().await;
    let appended = titles(1_200);
    let rows: Vec<SearchRow> = appended
        .iter()
        .enumerate()
        .map(|(index, delta)| SearchRow {
            thread: THREAD,
            delta: delta.span.first(),
            kind: "user".into(),
            body: format!("marker{index} text"),
            time_ms: delta.time_ms,
        })
        .collect();
    store.append_deltas_with(FAMILY, &appended, &rows, None).await.expect("appends");
    let hits = store.search("marker1199", 10).await.expect("search");
    assert_eq!(hits.iter().map(|hit| hit.delta).collect::<Vec<_>>(), [appended[1_199].span.first()]);
    store.replace_deltas(FAMILY, &[]).await.expect("replaces");
    assert!(store.search("marker0", 10).await.expect("search").is_empty());
}

#[tokio::test]
async fn only_families_appended_to_since_are_read_and_a_cleared_one_never_hides_later_appends() {
    let (_dir, store) = store_with_thread().await;
    const OTHER: FamilyId = FamilyId(23);
    store
        .create_thread(&ThreadRecord {
            id: ThreadId(12),
            family: OTHER,
            repo_root: PathBuf::from("/repo"),
            repo: "github.com/u/repo".into(),
            created_ms: 1,
            owner: String::new(),
        })
        .await
        .expect("thread");
    let deltas = titles(3);
    store.append_deltas(FAMILY, &deltas[..2]).await.expect("appends");
    store.append_deltas(OTHER, &deltas[..1]).await.expect("appends");
    let (all, reached) = store.appended_after(0).await.expect("reads");
    assert_eq!(all, std::collections::HashMap::from([(FAMILY, 1), (OTHER, 0)]));

    store.append_deltas(FAMILY, &deltas[2..]).await.expect("appends");
    let (since, reached) = store.appended_after(reached).await.expect("reads");
    assert_eq!(since, std::collections::HashMap::from([(FAMILY, 2)]));
    assert_eq!(store.appended_after(reached).await.expect("reads"), (std::collections::HashMap::new(), reached));

    // The family appended to last goes, and with it the highest count.
    store.replace_deltas(FAMILY, &[]).await.expect("clears");
    store.append_deltas(OTHER, &deltas[1..2]).await.expect("appends");
    let (since, _) = store.appended_after(reached).await.expect("reads");
    assert_eq!(since, std::collections::HashMap::from([(OTHER, 1)]));
}

fn titles(count: usize) -> Vec<silt_log::Delta> {
    let mut family = Family::new();
    (0..count)
        .map(|index| {
            let op = Op::Conv(silt_log::ConvOp::Title(format!("title {index}")));
            let delta = family.delta(ActorId(1), THREAD, Author::User, 5, family.thread_head(THREAD), op);
            family.apply(delta.clone(), &mut std::collections::HashMap::new()).expect("applies");
            delta
        })
        .collect()
}

#[tokio::test]
async fn a_queue_keeps_its_order_through_edits_moves_and_takes() {
    let (_dir, store) = store_with_thread().await;
    let texts = |queue: Vec<silt_store::QueuedPrompt>| queue.into_iter().map(|queued| queued.text).collect::<Vec<_>>();
    let first = store.enqueue(THREAD, "ada", "first", &[], 1, false).await.expect("adds");
    let second = store.enqueue(THREAD, "ada", "second", &[], 2, false).await.expect("adds");
    store.enqueue(THREAD, "bob", "urgent", &[], 3, true).await.expect("adds at the front");
    assert_eq!(texts(store.queue(THREAD).await.expect("reads")), ["urgent", "first", "second"]);

    assert!(store.edit_queued(THREAD, first, "first, edited").await.expect("edits"));
    assert!(store.move_queued(THREAD, second, 0).await.expect("moves"));
    assert_eq!(texts(store.queue(THREAD).await.expect("reads")), ["second", "urgent", "first, edited"]);

    assert_eq!(store.take_next(THREAD).await.expect("takes").map(|queued| queued.text), Some("second".into()));
    assert!(store.take_queued(THREAD, second).await.expect("takes").is_none(), "taken once");
    assert!(!store.edit_queued(THREAD, second, "too late").await.expect("edits"), "a sent prompt can't change");
    assert_eq!(texts(store.queue(THREAD).await.expect("reads")), ["urgent", "first, edited"]);
}

#[tokio::test]
async fn a_queued_prompt_keeps_its_files_in_order() {
    let (_dir, store) = store_with_thread().await;
    let files = [
        silt_store::QueuedFile { name: "shot.png".into(), mime: "image/png".into() },
        silt_store::QueuedFile { name: "notes.txt".into(), mime: "text/plain".into() },
    ];
    let id = store.enqueue(THREAD, "ada", "look at these", &files, 1, false).await.expect("adds");
    store.enqueue(THREAD, "ada", "and then this", &[], 2, false).await.expect("adds");
    let queue = store.queue(THREAD).await.expect("reads");
    assert_eq!(queue[0].files, files);
    assert!(queue[1].files.is_empty());
    assert!(store.edit_queued(THREAD, id, "look at these, edited").await.expect("edits"));
    assert_eq!(store.queued_ids().await.expect("reads").len(), 2);
    let taken = store.take_next(THREAD).await.expect("takes").expect("one");
    assert_eq!((taken.text.as_str(), taken.files.as_slice()), ("look at these, edited", files.as_slice()), "an edit keeps them");
}

#[tokio::test]
async fn a_thread_s_agent_run_is_kept_and_replaced() {
    let (dir, store) = store_with_thread().await;
    assert!(store.agent_runs().await.expect("reads").is_empty());
    let mut run = AgentRunRecord {
        agent: "Codex".into(),
        state: "working".into(),
        error: None,
        preset: "ask_before_commands".into(),
        mode: Some("auto".into()),
        settings: [("model".to_owned(), "gpt-6.2-sol".to_owned())].into(),
        sandbox: None,
        computer: false,
        updated_ms: 5,
    };
    store.put_agent_run(THREAD, &run).await.expect("saves");
    run.state = "error".into();
    run.settings.insert("effort".into(), "high".into());
    run.error = Some("it crashed".into());
    run.sandbox = Some(r#"{"on":true,"network":"gateway"}"#.into());
    run.computer = true;
    store.put_agent_run(THREAD, &run).await.expect("replaces");
    drop(store);
    let store = Store::open(dir.path()).await.expect("reopens");
    assert_eq!(store.agent_runs().await.expect("reads").remove(&THREAD), Some(run));
}

#[tokio::test]
async fn a_snapshot_in_parts_is_kept_as_files_and_reads_whole_and_a_part_at_a_time() {
    let (dir, store) = store_with_thread().await;
    let files = || -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir.path().join("snapshots").join(format!("{:032x}", FAMILY.0)))
            .map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        names
    };
    let parted = Snapshot { format: 1, covers: 2, data: b"treeindexrest".to_vec(), parts: vec![4, 9] };
    store.put_snapshot(FAMILY, &parted).await.expect("saves");
    assert_eq!(files().len(), 3, "a file each");
    assert_eq!(store.snapshot(FAMILY).await.expect("reads"), Some(parted.clone()), "joined again");
    let store = &store;
    let part = async |at| store.snapshot_part(FAMILY, at).await.expect("reads").map(|part| part.data);
    assert_eq!(part(0).await.as_deref(), Some(&b"tree"[..]));
    assert_eq!(part(2).await.as_deref(), Some(&b"rest"[..]));
    assert_eq!(store.snapshot_part(FAMILY, 2).await.expect("reads").map(|part| (part.format, part.covers)), Some((1, 2)));
    assert_eq!(store.family_size(FAMILY).await.expect("sizes"), 13, "its parts counted");
    assert_eq!(store.snapshot_files_kept().await.expect("counts"), (3, 13));

    let newer = Snapshot { format: 1, covers: 3, data: b"treeindexmore".to_vec(), parts: vec![4, 9] };
    store.put_snapshot(FAMILY, &newer).await.expect("replaces");
    assert_eq!(files().len(), 3, "the parts it shares kept, the one it doesn't removed");
    let whole = Snapshot { format: 1, covers: 3, data: b"whole".to_vec(), parts: Vec::new() };
    store.put_snapshot(FAMILY, &whole).await.expect("replaces");
    assert_eq!(store.snapshot(FAMILY).await.expect("reads"), Some(whole));
    assert!(files().is_empty(), "stored whole, its parts' files are gone");
    assert_eq!(store.snapshot_part(FAMILY, 2).await.expect("reads"), None, "a snapshot stored whole has none");

    store.put_snapshot(FAMILY, &parted).await.expect("replaces");
    std::fs::remove_file(dir.path().join("snapshots").join(format!("{:032x}", FAMILY.0)).join(&files()[0])).expect("removes");
    let read = store.snapshot(FAMILY).await.expect("reads").expect("saved");
    assert!(read.data.is_empty(), "a part missing leaves nothing to read, so the family is replayed");
    store.replace_deltas(FAMILY, &[]).await.expect("replaces");
    assert_eq!(store.snapshot(FAMILY).await.expect("reads"), None);
    assert!(files().is_empty(), "purged with the family's deltas");

    let wrong = Snapshot { format: 1, covers: 2, data: b"abc".to_vec(), parts: vec![2, 1] };
    assert!(store.put_snapshot(FAMILY, &wrong).await.is_err(), "parts out of order aren't stored");
}

#[tokio::test]
async fn the_sweep_removes_snapshot_files_no_row_names_once_theyre_old_enough() {
    let (dir, store) = store_with_thread().await;
    let parted = Snapshot { format: 1, covers: 2, data: b"treeindexrest".to_vec(), parts: vec![4, 9] };
    store.put_snapshot(FAMILY, &parted).await.expect("saves");
    let family = dir.path().join("snapshots").join(format!("{:032x}", FAMILY.0));
    std::fs::write(family.join(BlobHash([7; 32]).to_string()), b"left by a process that stopped").expect("writes");
    assert_eq!(
        store.sweep_snapshot_files(std::time::Duration::from_secs(3600)).await.expect("sweeps"),
        0,
        "it may be about to be named"
    );
    assert_eq!(store.sweep_snapshot_files(std::time::Duration::ZERO).await.expect("sweeps"), 1);
    assert_eq!(store.snapshot(FAMILY).await.expect("reads"), Some(parted), "what's named is kept");
}

#[tokio::test]
async fn a_snapshot_lasts_until_the_family_s_deltas_are_replaced() {
    let (dir, store) = store_with_thread().await;
    assert_eq!(store.snapshot(FAMILY).await.expect("reads"), None);
    let snapshot = Snapshot { format: 1, covers: 2, data: b"projection".to_vec(), parts: Vec::new() };
    store.put_snapshot(FAMILY, &snapshot).await.expect("saves");
    let newer = Snapshot { format: 1, covers: 5, data: b"later".to_vec(), parts: Vec::new() };
    store.put_snapshot(FAMILY, &newer).await.expect("replaces");
    drop(store);

    let store = Store::open(dir.path()).await.expect("reopens");
    assert_eq!(store.snapshot(FAMILY).await.expect("reads"), Some(newer));
    store.replace_deltas(FAMILY, &[]).await.expect("replaces");
    assert_eq!(store.snapshot(FAMILY).await.expect("reads"), None, "it was a snapshot of other deltas");
    store.put_snapshot(FAMILY, &snapshot).await.expect("saves");
    store.clear_deltas(FAMILY).await.expect("clears");
    assert_eq!(store.snapshot(FAMILY).await.expect("reads"), None);
}

#[tokio::test]
async fn notices_are_handed_over_once_in_order_and_go_with_their_thread() {
    let (dir, store) = store_with_thread().await;
    store.add_notice(THREAD, "first", 1).await.expect("adds");
    store.add_notice(THREAD, "second", 2).await.expect("adds");
    drop(store);

    let store = Store::open(dir.path()).await.expect("reopens");
    assert_eq!(store.take_notices(THREAD).await.expect("takes"), ["first", "second"]);
    assert!(store.take_notices(THREAD).await.expect("takes").is_empty(), "taken once");
    store.add_notice(THREAD, "unread", 3).await.expect("adds");
    store.remove_thread(THREAD).await.expect("removes");
    assert!(store.take_notices(THREAD).await.expect("takes").is_empty());
}

#[tokio::test]
async fn a_removed_thread_leaves_no_seen_marks_or_git_states() {
    let (_dir, store) = store_with_thread().await;
    let checkout = store.add_checkout(THREAD, &PathBuf::from("/repo"), ActorId(5), false, 1).await.expect("checkout");
    store.put_checkout_git_state(checkout.id, THREAD, "state", "head").await.expect("keeps the git state");
    let mark = ThreadSeenRecord {
        thread: THREAD,
        path: "patients.csv".into(),
        hash: "h".into(),
        version: None,
        seen: true,
        at_ms: 1,
        pending: true,
    };
    store.put_thread_seen_mark(&mark).await.expect("keeps the mark");
    store.remove_thread(THREAD).await.expect("removes");
    assert!(store.thread_seen_marks().await.expect("reads").is_empty(), "file names are personal data too");
    assert_eq!(store.checkout_git_state(checkout.id, THREAD).await.expect("reads"), None);
}

#[tokio::test]
async fn writes_waiting_for_a_blob_are_kept_across_reopen_until_it_arrives() {
    let (dir, store) = store_with_thread().await;
    let checkout = store.add_checkout(THREAD, &PathBuf::from("/repo"), ActorId(5), false, 1).await.expect("checkout");
    let inode = DeltaId::new(ActorId(1), Lamport(1));
    let (large, base) = (BlobHash([1; 32]), BlobHash([2; 32]));
    store.park_write(checkout.id, inode, large, true).await.expect("parks");
    store.park_write(checkout.id, inode, large, false).await.expect("parks again");
    store.park_write(checkout.id, inode, base, false).await.expect("parks another");
    drop(store);

    let store = Store::open(dir.path()).await.expect("reopens");
    let mut parked = store.parked_writes().await.expect("reads");
    parked.sort_by_key(|write| write.blob.0);
    let write = |blob, force| ParkedWrite { checkout: checkout.id, inode, blob, force };
    assert_eq!(parked, [write(large, true), write(base, false)], "a forced write stays forced");
    store.unpark_writes(large).await.expect("forgets");
    assert_eq!(store.parked_writes().await.expect("reads"), [write(base, false)]);
    let other = DeltaId::new(ActorId(1), Lamport(2));
    store.park_write(checkout.id, other, base, false).await.expect("parks another file's");
    store.unpark_write(checkout.id, inode, base).await.expect("forgets one file's");
    assert_eq!(
        store.parked_writes().await.expect("reads"),
        [ParkedWrite { checkout: checkout.id, inode: other, blob: base, force: false }]
    );
    store.remove_thread(THREAD).await.expect("removes");
    assert!(store.parked_writes().await.expect("reads").is_empty(), "nor once its thread is gone");
}

#[tokio::test]
async fn checkouts_and_disk_state() {
    let (_dir, store) = store_with_thread().await;
    let checkout = store.add_checkout(THREAD, &PathBuf::from("/repo"), ActorId(5), false, 1).await.expect("checkout");
    let file = DiskFile {
        inode: DeltaId::new(ActorId(1), Lamport(1)),
        hash: Some(BlobHash([1; 32])),
        size: 3,
        mtime_ns: 99,
        executable: false,
        version: Frontier::single(DeltaId::new(ActorId(5), Lamport(2))),
    };
    store.put_disk_file(checkout.id, "src/main.rs", &file).await.expect("put");
    assert_eq!(store.disk_files(checkout.id).await.expect("files")["src/main.rs"], file);
    let updated = DiskFile { size: 4, executable: true, ..file.clone() };
    store.put_disk_file(checkout.id, "src/main.rs", &updated).await.expect("update");
    assert_eq!(store.disk_files(checkout.id).await.expect("files")["src/main.rs"], updated);
    let unread = DiskFile { hash: None, ..file };
    store.put_disk_files(checkout.id, &[("src/main.rs", unread.clone())]).await.expect("unread");
    assert_eq!(store.disk_files(checkout.id).await.expect("files")["src/main.rs"], unread);
    store.remove_disk_file(checkout.id, "src/main.rs").await.expect("remove");
    assert!(store.disk_files(checkout.id).await.expect("files").is_empty());
    assert_eq!(store.checkouts().await.expect("checkouts"), vec![checkout]);
}

#[tokio::test]
async fn session_offsets_persist() {
    let (_dir, store) = store_with_thread().await;
    let checkout = store.add_checkout(THREAD, &PathBuf::from("/repo"), ActorId(5), false, 1).await.expect("checkout");
    let session =
        SessionRecord { agent: "claude-code".into(), session_id: "abc".into(), thread: THREAD, checkout_id: checkout.id };
    store.add_session(&session, 1).await.expect("session");
    store.add_session(&session, 2).await.expect("adding again is a no-op");
    let offset =
        SessionFileOffset { file: "main".into(), path: PathBuf::from("/home/u/.claude/projects/x/abc.jsonl"), offset: 1234 };
    store.set_session_offset("claude-code", "abc", &offset).await.expect("offset");
    store.set_session_offset("claude-code", "abc", &SessionFileOffset { offset: 2000, ..offset.clone() }).await.expect("advance");
    assert_eq!(store.sessions().await.expect("sessions"), vec![session]);
    assert_eq!(
        store.session_offsets("claude-code", "abc").await.expect("offsets"),
        vec![SessionFileOffset { offset: 2000, ..offset }]
    );
}

#[tokio::test]
async fn a_thread_goes_with_the_sessions_of_a_checkout_rebound_to_it() {
    let (_dir, store) = store_with_thread().await;
    let checkout = store.add_checkout(THREAD, &PathBuf::from("/repo"), ActorId(5), false, 1).await.expect("checkout");
    let session =
        SessionRecord { agent: "claude-code".into(), session_id: "abc".into(), thread: THREAD, checkout_id: checkout.id };
    store.add_session(&session, 1).await.expect("session");
    const RECOVERY: ThreadId = ThreadId(12);
    store
        .create_thread(&ThreadRecord {
            id: RECOVERY,
            family: FAMILY,
            repo_root: PathBuf::from("/repo"),
            repo: "github.com/u/repo".into(),
            created_ms: 2,
            owner: String::new(),
        })
        .await
        .expect("thread");
    store.rebind_checkout(checkout.id, RECOVERY, ActorId(6)).await.expect("rebinds");

    store.remove_thread(RECOVERY).await.expect("removes the thread and the checkout's sessions");
    assert!(store.checkouts().await.expect("checkouts").is_empty());
    assert!(store.sessions().await.expect("sessions").is_empty());
}

#[tokio::test]
async fn a_clone_has_a_checkout_for_each_thread_working_there() {
    let (_dir, store) = store_with_thread().await;
    const OTHER: ThreadId = ThreadId(13);
    store
        .create_thread(&ThreadRecord {
            id: OTHER,
            family: FAMILY,
            repo_root: PathBuf::from("/repo"),
            repo: "github.com/u/repo".into(),
            created_ms: 2,
            owner: String::new(),
        })
        .await
        .expect("thread");
    let repo = PathBuf::from("/repo");
    let first = store.add_checkout(THREAD, &repo, ActorId(5), false, 1).await.expect("checkout");
    let second = store.add_checkout(OTHER, &repo, ActorId(6), false, 2).await.expect("a second thread's checkout");
    store.add_checkout(OTHER, &PathBuf::from("/elsewhere"), ActorId(7), false, 3).await.expect("checkout");
    assert!(store.add_checkout(OTHER, &repo, ActorId(8), false, 4).await.is_err(), "one per thread");
    assert_eq!(store.checkouts_at(&repo).await.expect("checkouts"), [first.clone(), second.clone()]);

    let session =
        |id: &str, thread, checkout_id| SessionRecord { agent: "claude-code".into(), session_id: id.into(), thread, checkout_id };
    store.add_session(&session("a", THREAD, first.id), 1).await.expect("session");
    store.add_session(&session("b", OTHER, second.id), 1).await.expect("session");
    store.remove_thread(OTHER).await.expect("removes");
    assert_eq!(store.checkouts_at(&repo).await.expect("checkouts"), std::slice::from_ref(&first));
    assert_eq!(store.sessions().await.expect("sessions"), [session("a", THREAD, first.id)]);
}

#[tokio::test]
async fn full_text_search_finds_prefixes_and_ignores_query_syntax() {
    let (_dir, store) = store_with_thread().await;
    let delta = DeltaId::new(ActorId(1), Lamport(4));
    let row =
        |delta, kind: &str, body: &str| SearchRow { thread: THREAD, delta, kind: kind.into(), body: body.into(), time_ms: 7 };
    let rows = [
        row(delta, "assistant", "Refactored the tokenizer to handle unicode escapes"),
        row(DeltaId::new(ActorId(1), Lamport(9)), "user", "fix the parser"),
    ];
    store.append_deltas_with(FAMILY, &[], &rows, None).await.expect("index");

    let hits = store.search("tokeni unicode", 10).await.expect("search");
    assert_eq!(hits.len(), 1);
    let SearchHit { thread, delta: found, kind, snippet, time_ms } = &hits[0];
    assert_eq!((*thread, *found, kind.as_str()), (THREAD, delta, "assistant"));
    assert_eq!(*time_ms, Some(7), "a hit is timed by its row, its delta unread");
    assert!(snippet.contains("[tokenizer]"), "{snippet}");

    assert!(store.search("\"unbalanced AND (", 10).await.expect("search").is_empty());
    assert!(store.search("   ", 10).await.expect("search").is_empty());

    store.replace_deltas(FAMILY, &[]).await.expect("replaces");
    assert!(store.search("parser", 10).await.expect("search").is_empty(), "a family read again is indexed again, not twice");
}

#[tokio::test]
async fn blobs_are_content_addressed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let blobs = BlobStore::new(dir.path());
    let hash = blobs.put(b"binary \0 data").await.expect("put");
    assert_eq!(hash, BlobStore::hash(b"binary \0 data"));
    assert_eq!(blobs.put(b"binary \0 data").await.expect("put again"), hash);
    assert_eq!(blobs.get(hash).await.expect("get"), b"binary \0 data");
}

#[tokio::test]
async fn sync_state_round_trips() {
    let (_dir, store) = store_with_thread().await;
    assert_eq!(store.sync_state(FAMILY).await.expect("default"), silt_store::SyncState::default());
    let state = silt_store::SyncState {
        generation: Some(u64::MAX - 3),
        pushed: 10,
        pulled: 7,
        last_pulled: Some(DeltaId::new(ActorId(2), Lamport(5))),
        view: u64::MAX - 9,
    };
    store.set_sync_state(FAMILY, &state).await.expect("set");
    assert_eq!(store.sync_state(FAMILY).await.expect("get"), state);
}

#[tokio::test]
async fn an_agents_open_sessions_end_together() {
    let (_dir, store) = store_with_thread().await;
    let checkout = store.add_checkout(THREAD, &PathBuf::from("/repo"), ActorId(5), false, 1).await.expect("checkout");
    for (agent, id, created) in [("acp", "a1", 1), ("acp", "a2", 2), ("acp", "a3", 3), ("claude-code", "c1", 4)] {
        let session = SessionRecord { agent: agent.into(), session_id: id.into(), thread: THREAD, checkout_id: checkout.id };
        store.add_session(&session, created).await.expect("session");
    }
    store.session_ended("acp", "a3", 5).await.expect("ended");

    assert_eq!(store.end_open_sessions("acp", 10).await.expect("ended"), 2);
    let ended = store.ended_sessions().await.expect("ended");
    let expected = [("acp", "a1"), ("acp", "a2"), ("acp", "a3")].map(|(agent, id)| (agent.to_owned(), id.to_owned()));
    assert_eq!(ended, expected.into_iter().collect());
    let ended_at: Vec<_> =
        store.session_activity().await.expect("activity").into_iter().map(|session| session.ended_ms).collect();
    assert_eq!(ended_at, [Some(10), Some(10), Some(5), None], "one already ended keeps when it did");
}

#[tokio::test]
async fn an_agents_presence_and_messages_are_kept_once() {
    let (_dir, store) = store_with_thread().await;
    const OTHER: ThreadId = ThreadId(14);
    store
        .create_thread(&ThreadRecord {
            id: OTHER,
            family: FAMILY,
            repo_root: PathBuf::from("/repo"),
            repo: "github.com/u/repo".into(),
            created_ms: 2,
            owner: String::new(),
        })
        .await
        .expect("thread");
    let checkout = store.add_checkout(THREAD, &PathBuf::from("/repo"), ActorId(5), false, 1).await.expect("checkout");
    let session =
        SessionRecord { agent: "claude-code".into(), session_id: "s1".into(), thread: THREAD, checkout_id: checkout.id };
    store.add_session(&session, 3).await.expect("session");

    store.session_seen("claude-code", "s1", 10).await.expect("seen");
    store.session_doing("claude-code", "s1", "add a farewell").await.expect("doing");
    store.session_idle("claude-code", "s1", true).await.expect("idle");
    let activity = store.session_activity().await.expect("activity");
    assert_eq!(activity.len(), 1);
    let found = &activity[0];
    assert_eq!(
        (found.thread, found.checkout.as_path(), found.repo.as_str()),
        (THREAD, PathBuf::from("/repo").as_path(), "github.com/u/repo")
    );
    assert_eq!(
        (found.seen_ms, found.ended_ms, found.idle, found.doing.as_deref()),
        (Some(10), None, true, Some("add a farewell"))
    );

    store.session_ended("claude-code", "s1", 20).await.expect("ended");
    store.session_seen("claude-code", "s1", 30).await.expect("seen");
    let ended = &store.session_activity().await.expect("activity")[0];
    assert_eq!((ended.seen_ms, ended.ended_ms), (Some(10), Some(20)), "a hook heard late doesn't revive it");
    store.session_revived("claude-code", "s1", 40).await.expect("revived");
    let revived = &store.session_activity().await.expect("activity")[0];
    assert_eq!((revived.seen_ms, revived.ended_ms, revived.idle), (Some(40), None, false));
    assert!(store.ended_sessions().await.expect("ended").is_empty());

    for (path, at) in [("a.rs", 1), ("b.rs", 2), ("a.rs", 3)] {
        store.touch_file("claude-code", "s1", path, at).await.expect("touched");
    }
    store.touch_file("claude-code", "nobody", "c.rs", 4).await.expect("a session not here is left out");
    assert_eq!(store.recent_touches("claude-code", "s1", 8).await.expect("touches"), ["a.rs", "b.rs"]);
    assert_eq!(store.recent_touches("claude-code", "s1", 1).await.expect("touches"), ["a.rs"]);

    store.add_agent_message(THREAD, OTHER, AgentMessageKind::Arrival, "started", 5).await.expect("message");
    store.add_agent_message(THREAD, OTHER, AgentMessageKind::Message, "hello", 6).await.expect("message");
    store.add_agent_message(OTHER, THREAD, AgentMessageKind::Message, "hi back", 7).await.expect("message");
    let taken = store.take_agent_messages(THREAD).await.expect("taken");
    let kinds: Vec<_> = taken.iter().map(|message| (message.from, message.kind, message.body.as_str())).collect();
    assert_eq!(kinds, [(OTHER, AgentMessageKind::Arrival, "started"), (OTHER, AgentMessageKind::Message, "hello")]);
    assert!(store.take_agent_messages(THREAD).await.expect("taken").is_empty(), "handed over once");

    store.remove_thread(THREAD).await.expect("removes");
    assert!(store.take_agent_messages(OTHER).await.expect("taken").is_empty(), "messages from a removed thread go with it");
}

#[tokio::test]
async fn a_folders_directory_records_are_replaced_and_forgotten() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).await.expect("opens");
    let (folder, other) = (PathBuf::from("/repo"), PathBuf::from("/other"));
    store.put_folder_dirs(&folder, &[(String::new(), Some(vec![1])), ("a".into(), Some(vec![2]))]).await.expect("put");
    store.put_folder_dirs(&other, &[("a".into(), Some(vec![9]))]).await.expect("put");
    store.put_folder_dirs(&folder, &[("a".into(), None), ("b".into(), Some(vec![3]))]).await.expect("put");
    store.put_folder_dirs(&folder, &[(String::new(), Some(vec![4]))]).await.expect("put");
    let mut found = store.folder_dirs(&folder).await.expect("reads");
    found.sort();
    assert_eq!(found, [(String::new(), vec![4]), ("b".to_owned(), vec![3])]);
    assert_eq!(store.folder_dirs(&other).await.expect("reads"), [("a".to_owned(), vec![9])]);
}

#[tokio::test]
async fn a_folders_files_keep_what_still_holds() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).await.expect("opens");
    let folder = PathBuf::from("/repo");
    let stat = silt_os::FileStat { size: 3, mtime_ns: 100, ctime_ns: 100, ino: u64::MAX, mode: 0o100_644 };
    let seconds = |count: i64| 100 + count * 1_000_000_000;
    let hashed = FolderFile { stat, hash: Some(BlobHash([1; 32])), oid: None, observed_ns: seconds(3) };
    store.put_folder_files(&folder, &[("a", hashed)]).await.expect("put");
    let oid = silt_types::GitOid([2; 20]);
    store
        .put_folder_files(&folder, &[("a", FolderFile { hash: None, oid: Some(oid), observed_ns: seconds(4), ..hashed })])
        .await
        .expect("put");
    let found = store.folder_files(&folder).await.expect("reads")["a"];
    assert_eq!(
        found,
        FolderFile { oid: Some(oid), observed_ns: seconds(4), ..hashed },
        "the same bytes, as git and as capture saw them"
    );
    assert!(found.holds_for(&stat));
    assert!(!found.holds_for(&silt_os::FileStat { ino: 1, ..stat }), "another file put in its place");

    let racy = FolderFile { stat: silt_os::FileStat { mtime_ns: seconds(5), ..stat }, observed_ns: seconds(6), ..hashed };
    store.put_folder_files(&folder, &[("a", racy)]).await.expect("put");
    assert!(
        !store.folder_files(&folder).await.expect("reads")["a"].holds_for(&racy.stat),
        "written within 2 s of being looked at"
    );
    let later = FolderFile { hash: None, oid: Some(oid), observed_ns: seconds(9), ..racy };
    store.put_folder_files(&folder, &[("a", later)]).await.expect("put");
    assert_eq!(store.folder_files(&folder).await.expect("reads")["a"].hash, None, "a racy row's hash isn't trusted");

    store.forget_folder_files(&folder, &["a"]).await.expect("forgets");
    assert!(store.folder_files(&folder).await.expect("reads").is_empty());
}

fn wal_bytes(dir: &std::path::Path) -> u64 {
    std::fs::metadata(dir.join("silt.sqlite-wal")).map_or(0, |metadata| metadata.len())
}

/// Whether the WAL goes below `limit` within `tenths` of a second; the store
/// looks at it every half second.
async fn wal_below(dir: &std::path::Path, limit: u64, tenths: u32) -> bool {
    for _ in 0..tenths {
        if wal_bytes(dir) < limit {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn a_long_lived_store_empties_its_wal_once_writes_pause_and_readers_let_go() {
    const LIMIT: u64 = 1 << 20;
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open_long_lived(dir.path()).await.expect("opens");
    add_thread(&store).await;
    let states: Vec<Vec<u8>> = (0..2_000u32).map(|n| n.to_le_bytes().repeat(2_048)).collect();
    let states: Vec<&[u8]> = states.iter().map(Vec::as_slice).collect();
    let snapshot = Snapshot { format: 1, covers: 1, data: b"snapshot".to_vec(), parts: Vec::new() };
    store.put_snapshot_with_states(FAMILY, &snapshot, &states).await.expect("stores");
    assert!(wal_bytes(dir.path()) > 8 * LIMIT, "the burst went through the WAL");

    // A reader in the middle of a read holds the WAL, as the file states'
    // reader does, and writers mustn't wait for it.
    let reader =
        rusqlite::Connection::open_with_flags(dir.path().join("silt.sqlite"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("reader opens");
    reader.execute_batch("BEGIN; SELECT COUNT(*) FROM file_states;").expect("reads");
    assert!(!wal_below(dir.path(), LIMIT, 25).await, "emptied under a reader");
    let started = std::time::Instant::now();
    store.put_snapshot_with_states(FAMILY, &snapshot, &states[..1]).await.expect("stores under a reader");
    assert!(started.elapsed() < std::time::Duration::from_secs(1), "a write waited {:?}", started.elapsed());

    reader.execute_batch("COMMIT").expect("ends the read");
    assert!(wal_below(dir.path(), LIMIT, 100).await, "the WAL stayed at {} bytes", wal_bytes(dir.path()));
    assert_eq!(store.stored_file_states().await.expect("reads").len(), states.len());
}

#[tokio::test]
async fn search_rows_written_before_they_kept_times_are_timed_later() {
    let (dir, store) = store_with_thread().await;
    let delta = DeltaId::new(ActorId(1), Lamport(4));
    let other = DeltaId::new(ActorId(1), Lamport(5));
    let row = |delta, body: &str| SearchRow { thread: THREAD, delta, kind: "user".into(), body: body.into(), time_ms: 9 };
    store.append_deltas_with(FAMILY, &[], &[row(delta, "farewell one"), row(other, "farewell two")], None).await.expect("index");
    // As rows written before the migration that added them are.
    let raw =
        sqlx::SqlitePool::connect(&format!("sqlite://{}", dir.path().join("silt.sqlite").display())).await.expect("connects");
    sqlx::query("UPDATE search_threads SET time_ms = NULL, kind = NULL").execute(&raw).await.expect("forgets");
    raw.close().await;
    let untimed = store.search("farewell", 10).await.expect("search");
    assert!(untimed.iter().all(|hit| hit.time_ms.is_none() && hit.kind == "user"), "ranked by the index's own kind: {untimed:?}");

    let kept = store.keep_search_times(THREAD, &std::collections::HashMap::from([(delta, 42)])).await.expect("keeps");
    assert_eq!(kept, 1, "only the rows whose deltas' times are known");
    let hits = store.search("farewell", 10).await.expect("search");
    let time = |id| hits.iter().find(|hit| hit.delta == id).and_then(|hit| hit.time_ms);
    assert_eq!((time(delta), time(other)), (Some(42), None));
    assert_eq!(
        store.keep_search_times(THREAD, &std::collections::HashMap::from([(delta, 42)])).await.expect("keeps"),
        0,
        "kept once"
    );
}

#[tokio::test]
async fn a_threads_history_is_kept_until_its_familys_log_is_replaced_or_the_thread_removed() {
    let (_dir, store) = store_with_thread().await;
    assert_eq!(store.history(THREAD).await.expect("reads"), None);
    let kept = silt_store::StoredHistory { version: 3, format: 1, data: b"entries".repeat(100) };
    store.put_history(FAMILY, THREAD, &kept).await.expect("keeps");
    assert_eq!(store.history(THREAD).await.expect("reads"), Some(kept.clone()));
    let newer = silt_store::StoredHistory { version: 7, format: 1, data: b"more".to_vec() };
    store.put_history(FAMILY, THREAD, &newer).await.expect("keeps");
    assert_eq!(store.history(THREAD).await.expect("reads"), Some(newer), "in place of the one before");

    store.replace_deltas(FAMILY, &titles(2)).await.expect("replaces");
    assert_eq!(store.history(THREAD).await.expect("reads"), None, "forgotten with the log it was read from");
    store.put_history(FAMILY, THREAD, &kept).await.expect("keeps");
    store.remove_thread(THREAD).await.expect("removes");
    assert_eq!(store.history(THREAD).await.expect("reads"), None, "and with its thread");
}
