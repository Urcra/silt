//! `silt-bench profile`: a store's shape, read from it read-only (ADR 0175).
//! What it reads of names, paths, ids and contents only ever becomes a
//! count or a size here.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use exn::{Exn, ResultExt};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use silt_log::{ConvOp, Delta, GitOp, MrOp, Op};

use crate::BenchError;
use crate::shape::{
    Counts, Decoded, Dist, Edits, FORMAT, Families, FamilyShape, Heaviest, LineBytes, LineDists, Ops, Profile, Projects,
    StoreSize,
};

/// The heaviest families kept exactly, by each measure.
const HEAVIEST: usize = 5;

pub fn profile(data: &Path) -> Result<Profile, Exn<BenchError>> {
    let database = data.join("silt.sqlite");
    let connection = open(&database)?;
    let threads = threads(&connection)?;
    let families: Vec<Vec<u8>> = column(&connection, "SELECT id FROM families ORDER BY id")?;
    let snapshots: HashMap<Vec<u8>, (u64, u64)> =
        rows(&connection, "SELECT family_id, length(data), covers FROM family_snapshots", |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, (unsigned(row.get(1)?), unsigned(row.get(2)?))))
        })?
        .into_iter()
        .collect();

    let tallies = decode_all(&database, &families)?;
    let mut counts = counts(&connection, &threads)?;
    let mut forked = 0;
    let mut agents = AgentKinds::default();
    let shapes: Vec<FamilyShape> = families
        .iter()
        .zip(&tallies)
        .map(|(id, tally)| {
            let (snapshot_bytes, snapshot_covers) = snapshots.get(id).copied().unwrap_or((0, 0));
            forked += u64::from(tally.ops.forks > 0);
            agents.add(&tally.agents);
            FamilyShape {
                deltas: tally.deltas,
                stored_bytes: tally.stored_bytes,
                snapshot_bytes,
                snapshot_covers,
                threads: threads.per_family.get(id).copied().unwrap_or(0),
                files_edited: tally.files.len() as u64,
                ops: tally.ops,
                line_bytes: tally.line_bytes,
            }
        })
        .collect();
    counts.forked_families = forked;
    counts.forks = shapes.iter().map(|shape| shape.ops.forks).sum();
    counts.merges = shapes.iter().map(|shape| shape.ops.merges).sum();
    counts.merge_requests = shapes.iter().map(|shape| shape.ops.merge_requests).sum();
    counts.artifacts = agents.artifacts;
    counts.claude_families = agents.claude;
    counts.acp_families = agents.acp;
    counts.other_agent_families = agents.other;

    // What the rest of the families hold, apart from the heaviest, which
    // are kept whole: the mix and sizes a generated family is drawn from.
    let heaviest = heaviest(&shapes);
    let distinct = heaviest.distinct();
    let mut mix = Ops::default();
    let mut mix_line_bytes = LineBytes::default();
    let mut lines = LineSizes::default();
    let mut edits = (Vec::new(), Vec::new(), Vec::new());
    for (shape, tally) in shapes.iter().zip(tallies).filter(|(shape, _)| !distinct.contains(shape)) {
        mix.add(&shape.ops);
        mix_line_bytes.add(&shape.line_bytes);
        lines.extend(tally.lines);
        for (edited, inserted) in tally.files.values() {
            edits.0.push(*edited);
            edits.1.push(*inserted);
        }
        edits.2.extend(tally.inserted_per_edit);
    }
    let with_snapshot: Vec<&FamilyShape> = shapes.iter().filter(|shape| shape.snapshot_bytes > 0).collect();
    let families_shape = Families {
        deltas: Dist::of(shapes.iter().map(|shape| shape.deltas).collect()),
        stored_bytes: Dist::of(shapes.iter().map(|shape| shape.stored_bytes).collect()),
        snapshot_bytes: Dist::of(with_snapshot.iter().map(|shape| shape.snapshot_bytes).collect()),
        snapshot_covers_percent: Dist::of(
            with_snapshot.iter().map(|shape| shape.snapshot_covers * 100 / shape.deltas.max(1)).collect(),
        ),
        threads: Dist::of(shapes.iter().map(|shape| shape.threads).collect()),
        files_edited: Dist::of(shapes.iter().map(|shape| shape.files_edited).collect()),
        mix,
        mix_line_bytes,
    };
    let decoded = Decoded {
        families: families.len() as u64,
        of_families: families.len() as u64,
        deltas: shapes.iter().map(|shape| shape.deltas).sum(),
    };
    Ok(Profile {
        format: FORMAT,
        decoded,
        store: store_size(&connection, data)?,
        counts,
        families: families_shape,
        lines: lines.dists(),
        edits: Edits { per_file: Dist::of(edits.0), inserted_per_file: Dist::of(edits.1), inserted_per_edit: Dist::of(edits.2) },
        projects: projects(&connection, &threads)?,
        heaviest,
    })
}

fn open(database: &Path) -> Result<Connection, Exn<BenchError>> {
    if !database.is_file() {
        return Err(crate::fail(format!("no store at {}", database.display())));
    }
    Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .or_raise(|| BenchError(format!("cannot open {} read-only", database.display())))
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn rows<T>(
    connection: &Connection,
    sql: &str,
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, Exn<BenchError>> {
    let failed = || BenchError(format!("cannot read the store: {sql}"));
    let mut statement = connection.prepare(sql).or_raise(failed)?;
    let rows = statement.query_map([], map).or_raise(failed)?;
    rows.collect::<Result<Vec<T>, _>>().or_raise(failed)
}

fn column<T: rusqlite::types::FromSql>(connection: &Connection, sql: &str) -> Result<Vec<T>, Exn<BenchError>> {
    rows(connection, sql, |row| row.get(0))
}

fn scalar(connection: &Connection, sql: &str) -> Result<u64, Exn<BenchError>> {
    Ok(column::<Option<i64>>(connection, sql)?.into_iter().flatten().map(unsigned).sum())
}

/// A count from a table an older store may not have.
fn scalar_if_there(connection: &Connection, sql: &str) -> u64 {
    scalar(connection, sql).unwrap_or(0)
}

/// What the threads say: each one's family and project.
struct Threads {
    per_family: HashMap<Vec<u8>, u64>,
    /// Each thread's id and project.
    projects: Vec<(Vec<u8>, String)>,
    deleted: u64,
}

fn threads(connection: &Connection) -> Result<Threads, Exn<BenchError>> {
    let all = rows(connection, "SELECT id, family_id, repo, deleted_ms IS NOT NULL FROM threads", |row| {
        Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, String>(2)?, row.get::<_, bool>(3)?))
    })?;
    let mut per_family: HashMap<Vec<u8>, u64> = HashMap::new();
    let mut projects = Vec::new();
    let mut deleted = 0;
    for (id, family, repo, gone) in all {
        *per_family.entry(family).or_default() += 1;
        projects.push((id, repo));
        deleted += u64::from(gone);
    }
    Ok(Threads { per_family, projects, deleted })
}

fn is_project(repo: &str) -> bool {
    !repo.is_empty() && !silt_types::is_chat(repo) && !silt_types::is_memory(repo)
}

fn counts(connection: &Connection, threads: &Threads) -> Result<Counts, Exn<BenchError>> {
    let repos = || threads.projects.iter().map(|(_, repo)| repo.as_str());
    Ok(Counts {
        projects: repos().filter(|repo| is_project(repo)).collect::<HashSet<_>>().len() as u64,
        clones: scalar(connection, "SELECT count(*) FROM clones")?,
        threads: threads.projects.len() as u64,
        deleted_threads: threads.deleted,
        threads_without_project: repos().filter(|repo| repo.is_empty()).count() as u64,
        chats: repos().filter(|repo| silt_types::is_chat(repo)).count() as u64,
        memory_threads: repos().filter(|repo| silt_types::is_memory(repo)).count() as u64,
        families: scalar(connection, "SELECT count(*) FROM families")?,
        checkouts: scalar(connection, "SELECT count(*) FROM checkouts")?,
        managed_checkouts: scalar(connection, "SELECT count(*) FROM checkouts WHERE managed != 0")?,
        sessions: scalar(connection, "SELECT count(*) FROM sessions")?,
        imports: scalar_if_there(connection, "SELECT count(*) FROM imports"),
        ..Counts::default()
    })
}

fn store_size(connection: &Connection, data: &Path) -> Result<StoreSize, Exn<BenchError>> {
    let file = |name: &str| fs::metadata(data.join(name)).map_or(0, |meta| meta.len());
    let (blobs, blob_bytes) = files_under(&data.join("blobs"));
    Ok(StoreSize {
        database_bytes: file("silt.sqlite") + file("silt.sqlite-wal"),
        delta_chunk_bytes: scalar(connection, "SELECT sum(length(data)) FROM delta_chunks")?,
        delta_row_bytes: scalar(connection, "SELECT sum(length(data)) FROM deltas")?,
        snapshot_bytes: scalar(connection, "SELECT sum(length(data)) FROM family_snapshots")?,
        digest_bytes: scalar_if_there(connection, "SELECT sum(length(data)) FROM family_digests"),
        file_states: scalar_if_there(connection, "SELECT count(*) FROM file_states"),
        file_state_bytes: scalar_if_there(connection, "SELECT sum(length(data)) FROM file_states"),
        small_blobs: scalar_if_there(connection, "SELECT count(*) FROM small_blobs"),
        small_blob_bytes: scalar_if_there(connection, "SELECT sum(length(data)) FROM small_blobs"),
        blobs,
        blob_bytes,
        search_rows: scalar_if_there(connection, "SELECT count(*) FROM search_docsize"),
    })
}

fn files_under(dir: &Path) -> (u64, u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, 0);
    };
    let (mut count, mut bytes) = (0, 0);
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            let (more, more_bytes) = files_under(&entry.path());
            count += more;
            bytes += more_bytes;
        } else if kind.is_file() {
            count += 1;
            bytes += entry.metadata().map_or(0, |meta| meta.len());
        }
    }
    (count, bytes)
}

fn projects(connection: &Connection, threads: &Threads) -> Result<Projects, Exn<BenchError>> {
    let project_of: HashMap<&[u8], &str> =
        threads.projects.iter().filter(|(_, repo)| is_project(repo)).map(|(id, repo)| (id.as_slice(), repo.as_str())).collect();
    let mut per_project: HashMap<&str, (u64, u64, u64)> = HashMap::new();
    for repo in project_of.values() {
        per_project.entry(repo).or_default().0 += 1;
    }
    let checkouts = rows(
        connection,
        "SELECT thread_id, (SELECT count(*) FROM disk_files WHERE checkout_id = checkouts.id) FROM checkouts",
        |row| Ok((row.get::<_, Vec<u8>>(0)?, unsigned(row.get(1)?))),
    )?;
    for (thread, files) in &checkouts {
        if let Some(entry) = project_of.get(thread.as_slice()).and_then(|repo| per_project.get_mut(repo)) {
            entry.1 += 1;
            entry.2 = entry.2.max(*files);
        }
    }
    let clones: Vec<(String, String)> = rows(connection, "SELECT repo, path FROM clones", |row| Ok((row.get(0)?, row.get(1)?)))?;
    let indexed: HashMap<String, u64> = rows(connection, "SELECT folder, count(*) FROM folder_files GROUP BY folder", |row| {
        Ok((row.get(0)?, unsigned(row.get(1)?)))
    })
    .unwrap_or_default()
    .into_iter()
    .collect();
    for (repo, path) in &clones {
        if let (Some(entry), Some(files)) = (per_project.get_mut(repo.as_str()), indexed.get(path)) {
            entry.2 = entry.2.max(*files);
        }
    }
    let file_bytes: Vec<u64> = column::<i64>(connection, "SELECT size FROM disk_files")?.into_iter().map(unsigned).collect();
    let values = |pick: fn(&(u64, u64, u64)) -> u64| per_project.values().map(pick).collect::<Vec<u64>>();
    Ok(Projects {
        threads: Dist::of(values(|entry| entry.0)),
        checkouts: Dist::of(values(|entry| entry.1)),
        files: Dist::of(values(|entry| entry.2).into_iter().filter(|files| *files > 0).collect()),
        file_bytes: Dist::of(file_bytes),
    })
}

fn heaviest(shapes: &[FamilyShape]) -> Heaviest {
    let top = |key: fn(&FamilyShape) -> u64| {
        let mut sorted: Vec<&FamilyShape> = shapes.iter().collect();
        sorted.sort_by_key(|shape| std::cmp::Reverse(key(shape)));
        sorted.into_iter().take(HEAVIEST).cloned().collect::<Vec<_>>()
    };
    Heaviest {
        by_deltas: top(|shape| shape.deltas),
        by_stored_bytes: top(|shape| shape.stored_bytes),
        by_snapshot: top(|shape| shape.snapshot_bytes),
    }
}

/// One family's deltas, counted.
#[derive(Default)]
struct Tally {
    deltas: u64,
    stored_bytes: u64,
    ops: Ops,
    line_bytes: LineBytes,
    lines: LineSizes,
    /// Each edited file's text edits and the bytes they inserted.
    files: HashMap<silt_crdt::InodeId, (u64, u64)>,
    inserted_per_edit: Vec<u64>,
    agents: AgentKinds,
    /// The agents whose sessions it records, to count each once.
    sessions: HashSet<String>,
    artifacts: HashSet<silt_types::ArtifactId>,
}

#[derive(Default)]
struct AgentKinds {
    claude: u64,
    acp: u64,
    other: u64,
    artifacts: u64,
}

impl AgentKinds {
    fn add(&mut self, other: &Self) {
        self.claude += other.claude;
        self.acp += other.acp;
        self.other += other.other;
        self.artifacts += other.artifacts;
    }
}

#[derive(Default)]
struct LineSizes {
    user: Vec<u64>,
    assistant: Vec<u64>,
    tool_call: Vec<u64>,
    tool_result: Vec<u64>,
    other: Vec<u64>,
}

impl LineSizes {
    fn extend(&mut self, other: Self) {
        self.user.extend(other.user);
        self.assistant.extend(other.assistant);
        self.tool_call.extend(other.tool_call);
        self.tool_result.extend(other.tool_result);
        self.other.extend(other.other);
    }

    fn dists(self) -> LineDists {
        LineDists {
            user: Dist::of(self.user),
            assistant: Dist::of(self.assistant),
            tool_call: Dist::of(self.tool_call),
            tool_result: Dist::of(self.tool_result),
            other: Dist::of(self.other),
        }
    }
}

/// Decodes every family on threads of their own, each with a read-only
/// connection of its own.
fn decode_all(database: &Path, families: &[Vec<u8>]) -> Result<Vec<Tally>, Exn<BenchError>> {
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<Option<Tally>>> = Mutex::new((0..families.len()).map(|_| None).collect());
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).min(16);
    let started = std::time::Instant::now();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| -> Result<(), Exn<BenchError>> {
                    let connection = open(database)?;
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(family) = families.get(index) else { return Ok(()) };
                        let tally = decode_family(&connection, family)?;
                        done.lock().expect("not poisoned")[index] = Some(tally);
                    }
                })
            })
            .collect();
        handles.into_iter().try_for_each(|handle| handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })?;
    eprintln!("silt-bench: decoded {} families in {:.1?}", families.len(), started.elapsed());
    Ok(done.into_inner().expect("not poisoned").into_iter().map(Option::unwrap_or_default).collect())
}

fn decode_family(connection: &Connection, family: &[u8]) -> Result<Tally, Exn<BenchError>> {
    let failed = || BenchError("cannot read a family's deltas".into());
    let mut tally = Tally::default();
    let mut last = -1;
    let mut chunks = connection
        .prepare_cached("SELECT last_seq, codec, data FROM delta_chunks WHERE family_id = ? ORDER BY first_seq")
        .or_raise(failed)?;
    let mut found = chunks.query([family]).or_raise(failed)?;
    while let Some(row) = found.next().or_raise(failed)? {
        let (last_seq, codec, data): (i64, i64, Vec<u8>) =
            (row.get(0).or_raise(failed)?, row.get(1).or_raise(failed)?, row.get(2).or_raise(failed)?);
        tally.stored_bytes += data.len() as u64;
        for delta in silt_store::decode_chunk(codec, &data).or_raise(failed)? {
            tally.count(&delta);
        }
        last = last.max(last_seq);
    }
    let mut stored = connection
        .prepare_cached("SELECT format, data FROM deltas WHERE family_id = ? AND seq > ? ORDER BY seq")
        .or_raise(failed)?;
    let mut found = stored.query(rusqlite::params![family, last]).or_raise(failed)?;
    while let Some(row) = found.next().or_raise(failed)? {
        let (format, data): (i64, Vec<u8>) = (row.get(0).or_raise(failed)?, row.get(1).or_raise(failed)?);
        tally.stored_bytes += data.len() as u64;
        tally.count(&silt_log::decode_stored(format, &data).or_raise(failed)?);
    }
    tally.agents.artifacts = tally.artifacts.len() as u64;
    Ok(tally)
}

/// What a session file's line is, read as Claude Code's or Silt's own ACP
/// records are written; another agent's lines count as the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    User,
    Assistant,
    ToolCall(u64),
    ToolResult,
    Other,
}

pub fn line_kind(line: &str) -> LineKind {
    let Ok(record) = serde_json::from_str::<Value>(line) else {
        return LineKind::Other;
    };
    if let Some(kind) = record.get("t").and_then(Value::as_str) {
        return match kind {
            "prompt" | "wake" => LineKind::User,
            "message" | "thought" => LineKind::Assistant,
            "tool_call" if record.get("update").is_none() => LineKind::ToolCall(1),
            "tool_result" => LineKind::ToolResult,
            _ => LineKind::Other,
        };
    }
    let content = &record["message"]["content"];
    let blocks = || content.as_array().into_iter().flatten().filter_map(|block| block.get("type").and_then(Value::as_str));
    match record.get("type").and_then(Value::as_str) {
        Some("user") if blocks().any(|kind| kind == "tool_result") => LineKind::ToolResult,
        Some("user") => LineKind::User,
        Some("assistant") => match blocks().filter(|kind| *kind == "tool_use").count() as u64 {
            0 => LineKind::Assistant,
            calls => LineKind::ToolCall(calls),
        },
        _ => LineKind::Other,
    }
}

impl Tally {
    fn count(&mut self, delta: &Delta) {
        self.deltas += 1;
        let ops = &mut self.ops;
        match &delta.op {
            Op::Create { kind: silt_crdt::InodeKind::Dir, .. } => ops.dirs += 1,
            Op::Create { .. } => ops.files += 1,
            Op::Move { .. } => ops.moves += 1,
            Op::Delete { .. } => ops.removes += 1,
            Op::Text { inode, op } => {
                ops.text_edits += 1;
                let inserted = match op {
                    silt_crdt::TextOp::Insert { content, .. } => content.len() as u64,
                    silt_crdt::TextOp::Delete { len, .. } => {
                        ops.deleted_chars += *len as u64;
                        0
                    }
                };
                ops.inserted_bytes += inserted;
                let file = self.files.entry(*inode).or_default();
                file.0 += 1;
                file.1 += inserted;
                self.inserted_per_edit.push(inserted);
            }
            Op::SetContent { inode, .. } => {
                ops.contents_set += 1;
                self.files.entry(*inode).or_default().0 += 1;
            }
            Op::SetExecutable { .. } => ops.contents_set += 1,
            Op::Conv(ConvOp::Native { line, .. }) => {
                let bytes = line.len() as u64;
                match line_kind(line) {
                    LineKind::User => {
                        ops.user_lines += 1;
                        self.line_bytes.user += bytes;
                        self.lines.user.push(bytes);
                    }
                    LineKind::Assistant => {
                        ops.assistant_lines += 1;
                        self.line_bytes.assistant += bytes;
                        self.lines.assistant.push(bytes);
                    }
                    LineKind::ToolCall(calls) => {
                        ops.tool_call_lines += 1;
                        ops.tool_calls += calls;
                        self.line_bytes.tool_call += bytes;
                        self.lines.tool_call.push(bytes);
                    }
                    LineKind::ToolResult => {
                        ops.tool_result_lines += 1;
                        self.line_bytes.tool_result += bytes;
                        self.lines.tool_result.push(bytes);
                    }
                    LineKind::Other => {
                        ops.other_lines += 1;
                        self.line_bytes.other += bytes;
                        self.lines.other.push(bytes);
                    }
                }
            }
            Op::Conv(ConvOp::SessionStarted { session, .. }) => {
                ops.session_starts += 1;
                let kind = match session.agent.as_str() {
                    silt_agents::claude::AGENT => &mut self.agents.claude,
                    silt_agents::acp::AGENT => &mut self.agents.acp,
                    _ => &mut self.agents.other,
                };
                if self.sessions.insert(session.agent.clone()) {
                    *kind += 1;
                }
            }
            Op::Conv(ConvOp::Turn { .. }) => ops.turn_marks += 1,
            Op::Conv(_) => ops.other_conversation += 1,
            Op::Git(GitOp::Genesis { .. }) => ops.geneses += 1,
            Op::Git(GitOp::Committed { .. }) => ops.commits += 1,
            Op::Git(_) => ops.other_git += 1,
            Op::Lease { .. } => ops.leases += 1,
            Op::Fork { .. } => ops.forks += 1,
            Op::Merge { .. } => ops.merges += 1,
            Op::Mr(MrOp::Opened { .. }) => ops.merge_requests += 1,
            Op::Mr(_) | Op::Comment(_) => ops.comments += 1,
            Op::Page(page) => {
                ops.page_writes += 1;
                self.artifacts.insert(page.artifact());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate::tests::{heavy_desktop, tiny};

    /// Panics naming the first leaf of `value` that isn't a number.
    fn numbers_only(value: &Value, at: &str) {
        match value {
            Value::Number(_) => {}
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    numbers_only(item, &format!("{at}[{index}]"));
                }
            }
            Value::Object(fields) => {
                for (name, field) in fields {
                    assert!(
                        name.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_' || byte.is_ascii_digit()),
                        "{at}.{name}"
                    );
                    numbers_only(field, &format!("{at}.{name}"));
                }
            }
            other => panic!("{at} holds {other}, not a number"),
        }
    }

    #[test]
    fn the_committed_profile_holds_nothing_but_numbers() {
        let text = include_str!("../profiles/heavy-desktop.json");
        numbers_only(&serde_json::from_str(text).expect("json"), "profile");
        assert_eq!(heavy_desktop().format, FORMAT);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_profile_holds_nothing_but_numbers_and_nothing_the_store_says() {
        let dir = tempfile::tempdir().expect("tempdir");
        let generated = crate::generate::build(&tiny(&heavy_desktop()), dir.path()).await.expect("builds");
        let profile = profile(&dir.path().join("silt")).expect("profiles");
        let value = serde_json::to_value(&profile).expect("json");
        numbers_only(&value, "profile");
        let text = value.to_string();
        let thread = &generated.threads[0].id;
        let said = [thread.as_str(), "example.com", "bench", "toolu_", "frontier", &dir.path().to_string_lossy()];
        for what in said {
            assert!(!text.contains(what), "the profile holds {what:?}");
        }
        assert_eq!(profile.counts.families, generated.threads.len() as u64);
        assert_eq!(profile.decoded.deltas, generated.deltas);
    }

    #[test]
    fn lines_are_told_apart_as_claude_code_and_silt_write_them() {
        let claude =
            |kind: &str, content: Value| serde_json::json!({ "type": kind, "message": { "content": content } }).to_string();
        assert_eq!(line_kind(&claude("user", Value::from("fix it"))), LineKind::User);
        assert_eq!(line_kind(&claude("user", serde_json::json!([{ "type": "tool_result" }]))), LineKind::ToolResult);
        assert_eq!(line_kind(&claude("assistant", serde_json::json!([{ "type": "text" }]))), LineKind::Assistant);
        let calls = serde_json::json!([{ "type": "tool_use" }, { "type": "tool_use" }]);
        assert_eq!(line_kind(&claude("assistant", calls)), LineKind::ToolCall(2));
        assert_eq!(line_kind(&claude("attachment", Value::Null)), LineKind::Other);
        assert_eq!(line_kind(&silt_agents::acp::prompt("fix it", "me", &[], &[])), LineKind::User);
        assert_eq!(line_kind(r#"{"t":"tool_call","id":"c1"}"#), LineKind::ToolCall(1));
        assert_eq!(line_kind(r#"{"t":"tool_call","id":"c1","update":true}"#), LineKind::Other);
        assert_eq!(line_kind("not json"), LineKind::Other);
    }
}
