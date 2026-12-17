//! What the hosted web app reads (ADR 0026), from the server's own copy of
//! each family and only what the person may read, shaped as a daemon
//! answers it (`silt_proto::view`). Code comments and diffs need a checkout
//! and stay with the daemons.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use axum::extract::{Extension, Path, Query, State};
use axum::response::IntoResponse as _;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use silt_agents::history::HistoryReader;
use silt_log::{CommentTarget, ConvOp, Delta, MergeRequest, MrStatus, Op, SessionFile, comments_in, merge_requests_in};
use silt_proto::view::{
    ArtifactContent, ArtifactView, CommentLocation, CommentView, GraphQuery, GraphRow, HistoryEntry, HistoryPage, InboxEntry,
    Mine, MrDetails, MrGuide, MrSummary, Project, ReplyView, SearchResult, ShowLine, StateChange, ThreadSummary, TurnInfo,
    opens_turn,
};
use silt_proto::{AgentReport, InboxRead, SearchQuery, ThreadState, Visibility};
use silt_types::{DeltaId, DeviceId, FamilyId, ThreadId};

use crate::app::Browser;
use crate::index::ThreadDigest;
use crate::{ApiError, Caller, Server, ServerError, UserId, Viewer, bad_request, id_from, not_found, now_ms};

/// The most a page's save or added file may send: the largest asset, as base64.
const PAGE_FILE_BODY: usize = 28 << 20;

pub(crate) fn routes() -> Router<Server> {
    Router::new()
        .route("/app/api/threads", get(threads))
        .route("/app/api/threads/{id}/history", get(history))
        .route("/app/api/threads/{id}/history/{index}/image", get(history_image))
        .route("/app/api/threads/{id}/artifacts/{blob}", get(artifact_content))
        .route("/app/api/threads/{id}/blobs/{blob}", get(thread_blob))
        .route("/app/api/threads/{id}/blobs/{blob}/state", get(thread_blob_state))
        .route("/app/api/threads/{id}/artifacts/{artifact}/frame", post(make_frame))
        .route("/app/api/threads/{id}/artifacts/{artifact}/grants", get(artifact_grants).put(set_artifact_grant))
        .route("/app/api/threads/{id}/artifacts/{artifact}/data", post(page_data))
        .route(
            "/app/api/threads/{id}/artifacts/{artifact}/publish",
            post(publish_artifact).layer(axum::extract::DefaultBodyLimit::max(PAGE_FILE_BODY)),
        )
        .route(
            "/app/api/threads/{id}/artifacts/{artifact}/assets",
            post(page_assets).layer(axum::extract::DefaultBodyLimit::max(PAGE_FILE_BODY)),
        )
        .route("/app/api/threads/{id}/artifacts/{artifact}/versions", post(save_edited_version))
        .route("/app/api/threads/{id}/artifacts/{artifact}/assets/{asset}", get(page_asset_content))
        .route("/app/api/threads/{id}/viewer", get(page_viewer))
        .route("/app/api/artifacts", get(artifact_listing))
        .route("/app/api/threads/{id}/artifacts/{artifact}/thumbnail", get(artifact_thumbnail))
        .route("/app/api/threads/{id}/artifacts/{artifact}/doc", post(doc_data))
        .route("/app/api/threads/{id}/artifacts/{artifact}/sheet", post(sheet_data))
        .route("/app/api/threads/{id}/artifacts/{artifact}/sheet.xlsx", get(sheet_xlsx))
        .route("/app/api/threads/{id}/artifacts/{artifact}/pin", axum::routing::put(pin_artifact))
        .route("/app/api/threads/{id}/artifacts/{artifact}/archive", axum::routing::put(archive_artifact))
        .route("/app/api/threads/{id}/turns", get(turns))
        .route("/app/api/threads/{id}/opened", get(opened))
        .route("/app/api/threads/{id}/opened/files", get(opened_files))
        .route("/app/api/threads/{id}/commits", get(commits))
        .route("/app/api/threads/{id}/waiting", get(waiting))
        .route("/app/api/threads/{id}/behind", get(files_behind))
        .route("/app/api/threads/{id}/handoff", get(handoff))
        .route("/app/api/graph", get(graph))
        .route("/app/api/threads/{id}/comments", get(comments))
        .route("/app/api/threads/{id}/state", patch(change_state))
        .route("/app/api/mrs", get(merge_requests))
        .route("/app/api/search", get(search))
        .route("/app/api/inbox", get(inbox))
        .route("/app/api/inbox/read", post(inbox_read))
        .route("/app/api/me/notifications", get(notification_settings).put(change_notification_setting))
        .route("/app/api/org", get(org))
        .route("/app/api/projects", get(projects))
        .route("/app/api/usage", get(usage_overview))
        .route("/app/api/threads/{id}/usage", get(thread_usage))
        .route("/app/api/usage/prices", get(usage_prices))
}

impl Browser {
    /// The person, as the server's own handlers take them; a browser has no
    /// device of theirs.
    fn caller(self) -> Caller {
        Caller { device: DeviceId(0), user: self.user }
    }
}

/// A thread the person sees, with what the listing knows of it.
struct Row {
    id: ThreadId,
    family: FamilyId,
    repo: String,
    created_ms: i64,
    owner: String,
    visibility: Option<Visibility>,
    /// The device that holds its lease, else the one that made it.
    holder: Option<DeviceId>,
}

/// What the person may read: their threads, and each family's readable
/// deltas, read only once something needs them (ADR 0183).
struct Readable {
    rows: Vec<Row>,
    viewer: Arc<Viewer>,
    deltas: std::sync::Mutex<HashMap<FamilyId, Arc<Browsed>>>,
    collaborators: HashMap<ThreadId, Vec<String>>,
    me: String,
}

/// A family's merge request, with when its fork last moved as the reader
/// may read it.
type Request = (FamilyId, MergeRequest, Option<i64>);

/// The deltas of a family that a reader may read, and what is worked out
/// from them. Its room keeps it until the room changes, for every reader
/// who may read the same deltas: each page of the app would otherwise copy
/// and read the whole family again.
pub(crate) struct Browsed {
    log: Vec<Delta>,
    requests: OnceLock<Vec<MergeRequest>>,
    entries: std::sync::Mutex<HashMap<ThreadId, ThreadEntries>>,
    graph: OnceLock<silt_crdt::CausalGraph>,
    /// Docs' and sheets' text for search, worked out once per change.
    texts: std::sync::Mutex<HashMap<(ThreadId, silt_types::ArtifactId), Arc<str>>>,
    /// Each artifact's page documents, folded once per change, for the
    /// listing and a page's reads rather than at every request.
    documents: std::sync::Mutex<HashMap<(ThreadId, silt_types::ArtifactId), Arc<silt_log::page::Documents>>>,
}

pub(crate) type ThreadEntries = Arc<Vec<(DeltaId, HistoryEntry)>>;

impl Browsed {
    pub(crate) fn new(log: Vec<Delta>) -> Self {
        Self {
            log,
            requests: OnceLock::new(),
            entries: std::sync::Mutex::default(),
            graph: OnceLock::new(),
            texts: std::sync::Mutex::default(),
            documents: std::sync::Mutex::default(),
        }
    }

    /// `artifact`'s page documents in `thread`, as they stand.
    fn documents(&self, thread: ThreadId, artifact: silt_types::ArtifactId) -> Arc<silt_log::page::Documents> {
        if let Some(docs) = self.documents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&(thread, artifact)) {
            return Arc::clone(docs);
        }
        let docs = Arc::new(silt_log::page_documents_in(&self.log, self.graph(), thread, artifact));
        self.documents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert((thread, artifact), Arc::clone(&docs));
        docs
    }

    fn requests(&self) -> &[MergeRequest] {
        self.requests.get_or_init(|| merge_requests_in(&self.log))
    }

    fn graph(&self) -> &silt_crdt::CausalGraph {
        self.graph.get_or_init(|| {
            let mut graph = silt_crdt::CausalGraph::new();
            for delta in &self.log {
                let _ = graph.add(delta.span, &delta.parents);
            }
            graph
        })
    }

    /// What a doc or a sheet says now, for search.
    fn edited_text(&self, thread: ThreadId, artifact: silt_types::ArtifactId, kind: &str) -> Arc<str> {
        if let Some(text) = self.texts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&(thread, artifact)) {
            return Arc::clone(text);
        }
        let text: Arc<str> = match kind {
            "doc" => silt_log::doc_text_in(&self.log, self.graph(), thread, artifact).into(),
            _ => (0..silt_log::sheet_count_in(&self.log, self.graph(), thread, artifact))
                .map(|sheet| {
                    silt_proto::edited::sheet_text(&silt_log::sheet_cells_in(&self.log, self.graph(), thread, artifact, sheet))
                })
                .collect::<Vec<_>>()
                .join("\n")
                .into(),
        };
        self.texts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert((thread, artifact), Arc::clone(&text));
        text
    }

    /// `thread`'s own history entries, each with the delta it came from.
    fn entries(&self, thread: ThreadId) -> ThreadEntries {
        let mut kept = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(kept.entry(thread).or_insert_with(|| Arc::new(entries(&self.log, thread))))
    }
}

impl Readable {
    async fn load(server: &Server, user: UserId) -> Result<Self, ApiError> {
        let viewer = server.viewer(user).await?;
        Self::rows(server, user, &viewer).await
    }

    /// What the person may read of `family`, read once per `Readable`.
    async fn family(&self, server: &Server, family: FamilyId) -> Arc<Browsed> {
        if let Some(browsed) = self.deltas.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&family) {
            return Arc::clone(browsed);
        }
        let browsed = match server.room(family).await {
            Some(mut slot) => slot.browsed(family, &self.viewer),
            None => Arc::new(Browsed::new(Vec::new())),
        };
        self.deltas.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(family, Arc::clone(&browsed));
        browsed
    }

    /// What the person may read of the family of `row`.
    async fn of(&self, server: &Server, row: &Row) -> Arc<Browsed> {
        self.family(server, row.family).await
    }

    /// The families of the person's threads.
    fn families(&self) -> BTreeSet<FamilyId> {
        self.rows.iter().map(|row| row.family).collect()
    }

    /// The merge requests the person may read: from a family's digest when
    /// they may read all of it, else from what they may read of it.
    async fn requests(&self, server: &Server) -> Vec<Request> {
        let mut requests = Vec::new();
        let mut partly = Vec::new();
        {
            let index = server.shared.index.lock().await;
            for family in self.families() {
                match index.digest(family) {
                    Some(digest) if digest.whole_for(family, &self.viewer) => {
                        requests.extend(digest.merge_requests().into_iter().map(|request| {
                            let moved = digest.threads.get(&request.fork).and_then(|fork| fork.moved_ms);
                            (family, request, moved)
                        }));
                    }
                    Some(digest) if !digest.requests.is_empty() => partly.push(family),
                    _ => {}
                }
            }
        }
        for family in partly {
            let browsed = self.family(server, family).await;
            requests.extend(browsed.requests().iter().map(|request| {
                let moved = browsed.log.iter().filter(|delta| delta.thread == request.fork).map(|delta| delta.time_ms).max();
                (family, request.clone(), moved)
            }));
        }
        requests
    }

    /// What the thread list shows of each of the person's threads, from its
    /// own deltas, which whoever sees the thread may read.
    async fn digests(&self, server: &Server) -> HashMap<ThreadId, ThreadDigest> {
        let index = server.shared.index.lock().await;
        self.rows
            .iter()
            .map(|row| {
                let own = index.digest(row.family).and_then(|digest| digest.threads.get(&row.id)).cloned().unwrap_or_default();
                (row.id, own)
            })
            .collect()
    }

    /// The threads the person sees, without their families' deltas, for
    /// what the index answers.
    async fn rows(server: &Server, user: UserId, viewer: &Arc<Viewer>) -> Result<Self, ApiError> {
        let rows = sqlx::query!(
            r#"SELECT t.id, t.family_id, t.repo, t.created_ms, t.visibility, u.name AS owner,
               COALESCE(l.device_id, t.made_on) AS "holder?: Vec<u8>"
             FROM threads t JOIN users u ON u.id = t.owner_id
             LEFT JOIN leases l ON l.thread_id = t.id
             WHERE t.deleted_ms IS NULL ORDER BY t.created_ms"#
        )
        .fetch_all(server.db())
        .await?;
        let rows: Vec<Row> = rows
            .into_iter()
            // A person's memory is a thread only to sync it (ADR 0137).
            .filter(|row| !silt_types::is_memory(&row.repo))
            .map(|row| Row {
                id: ThreadId(id_from(&row.id)),
                family: FamilyId(id_from(&row.family_id)),
                repo: row.repo,
                created_ms: row.created_ms,
                owner: row.owner,
                visibility: row.visibility.and_then(|visibility| visibility.parse().ok()),
                holder: row.holder.map(|device| DeviceId(id_from(&device))),
            })
            .filter(|row| viewer.sees_thread(row.id))
            .collect();
        let collaborators = crate::collab::collaborators(server.db()).await?;
        let me = sqlx::query_scalar!("SELECT name FROM users WHERE id = ?", user).fetch_one(server.db()).await?;
        Ok(Self { rows, viewer: Arc::clone(viewer), deltas: std::sync::Mutex::default(), collaborators, me })
    }

    fn row(&self, selector: &str) -> Result<&Row, ApiError> {
        let found: Vec<&Row> = self.rows.iter().filter(|row| row.id.to_string().ends_with(selector)).collect();
        match found.as_slice() {
            [row] => Ok(row),
            [] => Err(not_found()),
            _ => Err(bad_request("that names several threads")),
        }
    }
}

/// A thread's history entries, each with the delta it came from: its own,
/// and for a fork or a thread that pulled, what it inherited and what
/// pulls brought in, as the daemon tells them.
pub(crate) fn entries(log: &[Delta], thread: ThreadId) -> Vec<(DeltaId, HistoryEntry)> {
    let items: Vec<(&Delta, &'static str, bool)> = if silt_log::has_lineage_in(log, thread) {
        let mut graph = silt_crdt::CausalGraph::new();
        for delta in log {
            // A delta whose parents this log lacks can't be in a lineage it tells.
            let _ = graph.add(delta.span, &delta.parents);
        }
        silt_log::history_in(log, &graph, thread)
            .into_iter()
            .map(|item| {
                let origin = match item.source {
                    silt_log::HistorySource::Own => "own",
                    silt_log::HistorySource::Inherited => "inherited",
                    silt_log::HistorySource::Upstream => "upstream",
                };
                (item.delta, origin, item.rewound)
            })
            .collect()
    } else {
        let rewound = silt_log::rewound_in(log, thread);
        log.iter()
            .filter(|delta| delta.thread == thread)
            .map(|delta| (delta, "own", rewound.contains(&delta.span.first())))
            .collect()
    };
    let mut reader = HistoryReader::default();
    let mut out = Vec::new();
    for (delta, origin, rewound) in items {
        let shown: Vec<silt_agents::tool::Shown> = match &delta.op {
            Op::Conv(ConvOp::Native { session, file, line }) => {
                let side = match file {
                    SessionFile::Main => None,
                    SessionFile::Subagent(name) => Some(name.as_str()),
                };
                reader.line(&session.agent, &session.id, side, line)
            }
            Op::Conv(ConvOp::Merged { from, title, summary, .. }) => vec![merged_text(*from, title, summary)],
            _ => Vec::new(),
        };
        let time_ms = entry_time(delta);
        for shown in shown {
            let index = out.len();
            out.push((delta.span.first(), shown.into_entry(index, delta.thread.to_string(), origin, time_ms, rewound)));
        }
    }
    out
}

/// The kind and text a history shows for one entry of a transcript, if any.
/// A history entry of `thread` from what its history shows; its index
/// and whether a revert rewound it are the caller's to set.
/// When a delta's entries happened: as its agent stamped the line, else
/// when it was recorded.
fn entry_time(delta: &silt_log::Delta) -> i64 {
    match &delta.op {
        Op::Conv(ConvOp::Native { line, .. }) => silt_agents::time::line_time(line).unwrap_or(delta.time_ms),
        _ => delta.time_ms,
    }
}

pub(crate) fn history_entry(shown: silt_agents::tool::Shown, thread: ThreadId, time_ms: i64) -> HistoryEntry {
    shown.into_entry(0, thread.to_string(), "own", time_ms, false)
}

/// The entry a history shows for a merge into the thread.
pub(crate) fn merged_text(from: ThreadId, title: &str, summary: &str) -> silt_agents::tool::Shown {
    silt_agents::tool::Shown::plain("merge", format!("merged \"{title}\" from fork {from}: {summary}"))
}

/// The title it was given, or else the first line of its first prompt; a
/// fork with neither says what it's a fork of.
pub(crate) fn title(own: &[&Delta], first_prompt: Option<&str>) -> Option<String> {
    let given = own.iter().rev().find_map(|delta| match &delta.op {
        Op::Conv(ConvOp::Title(title)) => Some(title.clone()),
        _ => None,
    });
    let forked_from = || {
        own.iter().find_map(|delta| match delta.op {
            Op::Fork { from } => Some(format!("Fork of {}", from.short())),
            _ => None,
        })
    };
    given
        .or_else(|| first_prompt.map(|prompt| prompt.lines().next().unwrap_or_default().chars().take(80).collect()))
        .or_else(forked_from)
}

/// The text of the first prompt among `history`'s entries.
pub(crate) fn first_prompt(history: &[(DeltaId, HistoryEntry)]) -> Option<&str> {
    // A fork's inherited prompts are its source's, not its own.
    history
        .iter()
        .find(|(_, entry)| entry.kind == "user" && entry.side.is_none() && entry.origin == "own")
        .map(|(_, entry)| entry.text.as_str())
}

/// The titles of the threads the person sees, as their thread list shows them.
pub(crate) async fn titles(server: &Server, user: UserId) -> Result<HashMap<ThreadId, Option<String>>, ApiError> {
    let readable = Readable::load(server, user).await?;
    Ok(readable.digests(server).await.into_iter().map(|(thread, own)| (thread, own.title())).collect())
}

fn summary(
    readable: &Readable,
    row: &Row,
    own: &ThreadDigest,
    requests: &[Request],
    states: &HashMap<ThreadId, ThreadState>,
    running: &HashMap<ThreadId, (DeviceId, AgentReport)>,
    machines: &HashMap<DeviceId, String>,
) -> ThreadSummary {
    let collaborators = readable.collaborators.get(&row.id).cloned().unwrap_or_default();
    ThreadSummary {
        id: row.id.to_string(),
        repo: row.repo.clone(),
        title: own.title(),
        agent: own.agent.as_deref().map(agent_command),
        account: own
            .session
            .as_ref()
            .and_then(|session| own.accounts.get(session))
            .filter(|account| account.as_str() != silt_workspace::DEFAULT_ACCOUNT)
            .cloned(),
        created_ms: row.created_ms,
        messages: own.messages,
        edits: own.edits,
        shared: own.shared,
        location: "remote".into(),
        forked_from: own.forked_from.map(|from| from.to_string()),
        writable: row.owner == readable.me || collaborators.contains(&readable.me),
        owner: row.owner.clone(),
        collaborators,
        agent_state: running.get(&row.id).map(|(_, agent)| agent.state),
        background: running.get(&row.id).map_or(0, |(_, agent)| agent.background),
        last_ms: own.active_ms.unwrap_or(row.created_ms),
        merged: requests.iter().any(|(_, request, _)| request.fork == row.id && request.status == MrStatus::Approved),
        review: row.owner == readable.me
            && requests.iter().any(|(_, request, _)| request.target == row.id && request.status == MrStatus::Open),
        mine: Mine::of(states.get(&row.id)),
        visibility: row.visibility.clone(),
        server: None,
        local_only: false,
        workspace: None,
        cloud: own.cloud.as_ref().map(|(_, id)| id.clone()),
        cloud_agent: own.cloud.as_ref().map(|(agent, _)| agent.clone()),
        machine: row.holder.and_then(|holder| machines.get(&holder).cloned()),
        terminal: running.get(&row.id).is_some_and(|(_, agent)| agent.terminal),
        agent_settings: None,
        computer: false,
        labels: own.labels.clone(),
    }
}

async fn states(server: &Server, browser: Browser) -> Result<HashMap<ThreadId, ThreadState>, ApiError> {
    let Json(states) = crate::me::threads(State(server.clone()), Extension(browser.caller())).await?;
    Ok(states.into_iter().map(|state| (state.thread, state)).collect())
}

/// The listing, answered `304 Not Modified` when the asker holds it, as
/// the daemon's is (ADR 0189).
async fn threads(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response, ApiError> {
    let listing = listing(&server, browser).await?;
    let body = serde_json::to_vec(&listing).map_err(crate::ServerError::from)?;
    let etag = silt_proto::view::etag_of(&body);
    let held = headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| silt_proto::view::etag_matches(value, &etag));
    let validators = [(axum::http::header::ETAG, etag), (axum::http::header::CACHE_CONTROL, "no-cache".to_owned())];
    if held {
        return Ok((axum::http::StatusCode::NOT_MODIFIED, validators).into_response());
    }
    Ok((validators, [(axum::http::header::CONTENT_TYPE, "application/json".to_owned())], body).into_response())
}

/// The thread list, from the index's digests rather than the families'
/// deltas (ADR 0034, ADR 0183).
async fn listing(server: &Server, browser: Browser) -> Result<Vec<ThreadSummary>, ApiError> {
    let readable = Readable::load(server, browser.user).await?;
    let requests = readable.requests(server).await;
    let states = states(server, browser).await?;
    let running = server.shared.control.running().await;
    let digests = readable.digests(server).await;
    let machines: HashMap<DeviceId, String> = crate::accounts::devices_of(server.db(), browser.user)
        .await?
        .into_iter()
        .map(|device| (device.id, device.name))
        .collect();
    Ok(readable
        .rows
        .iter()
        .map(|row| summary(&readable, row, &digests[&row.id], &requests, &states, &running, &machines))
        .collect())
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
    /// The history's version the reader holds: the page starts where it
    /// changed since, when that's earlier.
    #[serde(default)]
    known: Option<usize>,
    /// Entries as they were recorded, with images and long outputs whole.
    #[serde(default)]
    whole: bool,
    /// The last entries, from the start of the turn they begin in, in place
    /// of `offset` and `limit` (ADR 0117).
    #[serde(default)]
    tail: Option<usize>,
    /// With `tail`, the last entries before this one.
    #[serde(default)]
    before: Option<usize>,
}

async fn history(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Query(page): Query<Page>,
) -> Result<Json<HistoryPage>, ApiError> {
    Ok(Json(history_page(&server, &browser, &id, &page).await?))
}

/// Which recording of an entry its picture is asked of.
#[derive(Deserialize)]
struct ImageQuery {
    time: i64,
}

/// The picture a history entry carried, as the image it is, which a page
/// shows by its URL rather than read into its own memory (#682).
async fn history_image(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, index)): Path<(String, usize)>,
    Query(at): Query<ImageQuery>,
) -> Result<axum::response::Response, ApiError> {
    let one = Page { offset: Some(index), limit: Some(1), known: None, whole: true, tail: None, before: None };
    let page = history_page(&server, &browser, &id, &one).await?;
    let bytes = page
        .entries
        .first()
        .filter(|entry| entry.index == index)
        .and_then(|entry| silt_proto::view::image_bytes(entry, at.time))
        .ok_or_else(not_found)?;
    let size = bytes.len() as u64;
    Ok(silt_media::serve::source(std::io::Cursor::new(bytes), size, &format!("{id}-{index}-{}", at.time), None, None).await)
}

async fn history_page(server: &Server, browser: &Browser, id: &str, page: &Page) -> Result<HistoryPage, ApiError> {
    let viewer = server.viewer(browser.user).await?;
    let readable = Readable::rows(server, browser.user, &viewer).await?;
    let row = readable.row(id)?;
    let thread = row.id.to_string();
    let paged = |all: &[(DeltaId, HistoryEntry)], rewound: Option<&HashSet<DeltaId>>| {
        let total = all.len();
        let (offset, limit) = match page.tail {
            Some(tail) => {
                let end = page.before.unwrap_or(total).min(total);
                let from = silt_proto::view::tail_from(|at| &all[at].1, end, tail);
                (from, end - from)
            }
            None => (page.offset.unwrap_or(0).min(total), page.limit.unwrap_or(total)),
        };
        let entries = (offset..)
            .zip(all.iter().skip(offset).take(limit))
            .map(|(index, (delta, entry))| {
                let entry = if page.whole { entry.clone() } else { silt_proto::view::cut_for_page(entry) };
                HistoryEntry { index, rewound: rewound.map_or(entry.rewound, |rewound| rewound.contains(delta)), ..entry }
            })
            .collect();
        let tasks = silt_proto::view::task_news(all[..offset].iter().map(|(_, entry)| entry));
        HistoryPage { thread: thread.clone(), total, entries, from: Some(offset), version: None, tasks }
    };
    if let Some(entries) = lineage_entries(server, &viewer, row).await {
        return Ok(paged(&entries, None));
    }
    // A family the index has nothing of yet, as after an update, is
    // indexed as its room loads.
    if server.shared.index.lock().await.is_pending(row.family) {
        drop(server.room(row.family).await);
    }
    server.indexed().await;
    let kept = kept_page(server, row.id, page).await?;
    if !page.whole {
        return Ok(kept);
    }
    // The index keeps entries as a page shows them; whole ones, as a
    // picture's own URL asks for, are read from the room over the same range.
    let Some(slot) = server.room(row.family).await else {
        return Ok(kept);
    };
    let Some(history) = slot.index.history(row.id) else {
        return Ok(kept);
    };
    let from = kept.from.unwrap_or(0);
    let entries = kept
        .entries
        .iter()
        .zip(history.entries.iter().skip(from))
        .map(|(shown, (_, whole))| HistoryEntry { index: shown.index, rewound: shown.rewound, ..whole.clone() })
        .collect();
    Ok(HistoryPage { entries, ..kept })
}

/// A page of a thread's own history from the rows the index keeps of it,
/// as `history` pages through its entries, without its family's room
/// (ADR 0183).
async fn kept_page(server: &Server, thread: ThreadId, page: &Page) -> Result<HistoryPage, ApiError> {
    let id = crate::id_bytes(thread.0);
    let count = |value: i64| usize::try_from(value).unwrap_or(0);
    let at = |value: usize| i64::try_from(value).unwrap_or(i64::MAX);
    let kept = sqlx::query!(
        r#"SELECT (SELECT COALESCE(MAX(idx) + 1, 0) FROM history_entries WHERE thread_id = ?1) AS "total!: i64",
            (SELECT COALESCE(MAX(changed), 0) FROM history_entries WHERE thread_id = ?1) AS "version!: i64""#,
        id
    )
    .fetch_one(server.db())
    .await?;
    let (total, version) = (count(kept.total), count(kept.version));
    let (offset, limit) = match page.tail {
        Some(tail) => {
            let end = page.before.unwrap_or(total).min(total);
            let start = at(end.saturating_sub(tail));
            // As `silt_proto::view::tail_from`: back to the turn it begins in.
            let from = match start {
                0 => 0,
                start => sqlx::query_scalar!(
                    r#"SELECT MAX(idx) AS "from?: i64" FROM history_entries WHERE thread_id = ? AND idx <= ? AND opens = 1"#,
                    id,
                    start
                )
                .fetch_one(server.db())
                .await?
                .map_or(0, count),
            };
            (from, end - from)
        }
        None => (page.offset.unwrap_or(0).min(total), page.limit.unwrap_or(total)),
    };
    // As the daemon's `page_range`: from where it changed since `known`, when
    // that's earlier; a version this server didn't write names nothing kept.
    let same = match page.known {
        None => total,
        Some(known) if known > version => 0,
        Some(known) => sqlx::query_scalar!(
            r#"SELECT MIN(idx) AS "first?: i64" FROM history_entries WHERE thread_id = ? AND changed > ?"#,
            id,
            at(known)
        )
        .fetch_one(server.db())
        .await?
        .map_or(total, count),
    };
    let offset = offset.min(same).min(total);
    let limit = limit.min(total - offset);
    let (from, until) = (at(offset), at(offset.saturating_add(limit)));
    let rows = sqlx::query!(
        "SELECT idx, rewound, entry FROM history_entries WHERE thread_id = ? AND idx >= ? AND idx < ? ORDER BY idx",
        id,
        from,
        until
    )
    .fetch_all(server.db())
    .await?;
    let read = |entry: &[u8]| serde_json::from_slice::<HistoryEntry>(entry).map_err(ServerError::from);
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let entry = read(&row.entry)?;
        entries.push(HistoryEntry { index: count(row.idx), rewound: row.rewound != 0, ..entry });
    }
    let tasks = sqlx::query_scalar!(
        "SELECT entry FROM history_entries INDEXED BY history_entries_tasks
         WHERE thread_id = ? AND task = 1 AND idx < ? ORDER BY idx",
        id,
        from
    )
    .fetch_all(server.db())
    .await?
    .iter()
    .map(|entry| read(entry))
    .collect::<Result<Vec<_>, _>>()?;
    Ok(HistoryPage { thread: thread.to_string(), total, entries, from: Some(offset), version: Some(version), tasks })
}

/// A fork's or a thread that pulled's whole history, worked out from what
/// the person may read of its family; `None` for a thread whose own deltas
/// are its history, which the index pages through faster.
async fn lineage_entries(server: &Server, viewer: &Viewer, row: &Row) -> Option<ThreadEntries> {
    if !server.shared.index.lock().await.has_lineage(row.family, row.id) {
        return None;
    }
    let mut slot = server.room(row.family).await?;
    Some(slot.browsed(row.family, viewer).entries(row.id))
}

/// An artifact's content, or the CSS its design system compiled to, if an
/// artifact of the thread names the blob (ADR 0068, ADR 0071).
async fn artifact_content(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, blob)): Path<(String, String)>,
) -> Result<Json<ArtifactContent>, ApiError> {
    use base64::Engine as _;
    let viewer = server.viewer(browser.user).await?;
    let readable = Readable::rows(&server, browser.user, &viewer).await?;
    let row = readable.row(&id)?;
    let named = |entries: &[(DeltaId, HistoryEntry)]| {
        entries.iter().filter_map(|(_, entry)| entry.artifact.as_ref()).find_map(|artifact| artifact.media_type_of(&blob))
    };
    let media_type = match lineage_entries(&server, &viewer, row).await {
        Some(entries) => named(&entries),
        None => {
            server.room(row.family).await.and_then(|slot| slot.index.history(row.id).and_then(|history| named(&history.entries)))
        }
    }
    .ok_or_else(not_found)?;
    let hash: silt_types::BlobHash = blob.parse().map_err(|_| bad_request("invalid blob hash"))?;
    // A video, a sound or a large image is read by range from its blob (ADR 0121).
    let large = server.blobs().size(hash).is_some_and(|size| size > silt_proto::artifact::ARTIFACT_BYTES);
    if large || silt_media::plays(&media_type) {
        return Err(bad_request("this file is read by range from its blob, not whole"));
    }
    let bytes = server.shared.blobs.get(hash).await.map_err(|_| not_found())?;
    Ok(Json(ArtifactContent { media_type, data: base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

#[derive(serde::Deserialize)]
struct BlobQuery {
    /// One of `silt_media::PREVIEW_EDGES`: the image's preview of that size.
    preview: Option<u32>,
    /// Saved as a file of this name rather than shown.
    download: Option<String>,
}

/// A blob of the thread's, whole or by range, raw, for an image or a video
/// the page shows (ADR 0121).
async fn thread_blob(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, blob)): Path<(String, String)>,
    axum::extract::Query(query): axum::extract::Query<BlobQuery>,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response, ApiError> {
    let hash = readable_blob(&server, &browser, &id, &blob).await?;
    let range = headers.get(axum::http::header::RANGE).and_then(|value| value.to_str().ok());
    let open = || server.blobs().open(hash).map_err(|_| not_found());
    match query.preview {
        Some(edge) if silt_media::PREVIEW_EDGES.contains(&edge) => {
            if let Some(preview) = silt_media::serve::preview(open()?, &server.previews_dir(), &blob, edge).await {
                return Ok(silt_media::serve::file(&preview, &format!("{blob}-{edge}"), range, query.download.as_deref()).await);
            }
        }
        Some(_) => return Err(bad_request("a preview is 960 or 2048 px")),
        None => {}
    }
    let original = open()?;
    let size = original.len();
    Ok(silt_media::serve::source(original, size, &blob, range, query.download.as_deref()).await)
}

/// How much of a blob of the thread's has arrived, while another machine
/// uploads it (ADR 0121).
async fn thread_blob_state(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, blob)): Path<(String, String)>,
) -> Result<Json<silt_proto::BlobState>, ApiError> {
    let hash = readable_blob(&server, &browser, &id, &blob).await?;
    let note = server.blob_note(hash).await;
    if let Some(size) = server.blobs().size(hash) {
        return Ok(Json(note.state(true, size, Some(size))));
    }
    let received = server.blobs().received_any(hash).await.map_err(|_| not_found())?;
    Ok(Json(note.state(false, received, None)))
}

/// Blob `blob`, if the person may read thread `id` and a delta naming it.
async fn readable_blob(server: &Server, browser: &Browser, id: &str, blob: &str) -> Result<silt_types::BlobHash, ApiError> {
    let viewer = server.viewer(browser.user).await?;
    Readable::rows(server, browser.user, &viewer).await?.row(id)?;
    let hash: silt_types::BlobHash = blob.parse().map_err(|_| bad_request("invalid blob hash"))?;
    if !server.readable_blob(browser.user, hash).await? {
        return Err(not_found());
    }
    Ok(hash)
}

/// A read or write of an artifact's page data, as its page asks through the
/// bridge (ADR 0072): read along the thread's lineage, written as the
/// person, under the rules the latest version declares.
async fn page_data(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(request): Json<silt_proto::page::PageRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    use silt_proto::page::Rules;
    let artifact_id: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    let page = page_of(&server, browser.user, &id, artifact_id).await?;
    let config = page.declared.get("db").ok_or_else(|| bad_request("this artifact doesn't declare db"))?;
    let rules = Rules::of(Some(config)).map_err(bad_request)?;
    if let Some(read) = silt_proto::page::read(&page.docs, &request, &rules, &page.me, page.level) {
        return Ok(Json(read));
    }
    // The writes are checked against the page as it stands under the write
    // lock, so another write can't land between checking and writing.
    let one = server.shared.writes.lock().await;
    let page = page_of(&server, browser.user, &id, artifact_id).await?;
    let writes = request.writes(&page.docs).map_err(bad_request)?;
    let ops =
        silt_proto::page::page_ops(artifact_id, &page.docs, writes, &rules, &page.me, page.level).map_err(crate::forbidden)?;
    let written = ops.len();
    let ops = ops.into_iter().map(Op::Page).collect();
    crate::writes::push_all(&server, &one, browser, page.family, page.thread, None, ops).await?;
    Ok(Json(serde_json::json!({ "written": written })))
}

/// An artifact's page as a person sees it: what its latest version
/// declares, its documents along the thread's lineage, and the person's id
/// and level there (ADR 0072).
pub(crate) struct PageOf {
    pub(crate) family: silt_types::FamilyId,
    pub(crate) thread: silt_types::ThreadId,
    pub(crate) declared: silt_proto::artifact::Capabilities,
    pub(crate) docs: silt_log::page::Documents,
    pub(crate) me: String,
    pub(crate) level: silt_proto::page::Level,
}

pub(crate) async fn page_of(
    server: &Server,
    user: UserId,
    id: &str,
    artifact: silt_types::ArtifactId,
) -> Result<PageOf, ApiError> {
    use silt_proto::page::Level;
    let viewer = server.viewer(user).await?;
    let readable = Readable::rows(server, user, &viewer).await?;
    let row = readable.row(id)?;
    let declared = readable_artifact(server, user, id, &artifact.to_string(), None).await?.capabilities.unwrap_or_default();
    let level = if row.owner == readable.me {
        Level::Owner
    } else if readable.collaborators.get(&row.id).is_some_and(|names| names.contains(&readable.me)) {
        Level::Collaborator
    } else {
        Level::Comment
    };
    let docs = {
        let mut slot = server.room(row.family).await.ok_or_else(not_found)?;
        let browsed = slot.browsed(row.family, &viewer);
        browsed.documents(row.id, artifact).as_ref().clone()
    };
    Ok(PageOf { family: row.family, thread: row.id, declared, docs, me: silt_proto::page::person_id(&readable.me), level })
}

/// Adds, lists or deletes the files people added to a page (ADR 0074).
async fn page_assets(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(asked): Json<silt_proto::page::AssetRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    use base64::Engine as _;
    use silt_proto::page::{AssetRequest, AssetView, Level};
    let artifact: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    let page = page_of(&server, browser.user, &id, artifact).await?;
    let config = page.declared.get("assets").ok_or_else(|| bad_request("this artifact doesn't declare assets"))?;
    match asked {
        AssetRequest::List => Ok(Json(serde_json::to_value(silt_proto::page::assets(&page.docs)).unwrap_or_default())),
        AssetRequest::Add { name, media_type, data } => {
            if page.level < silt_proto::page::asset_level(config) {
                return Err(crate::forbidden("you may not add files to this page"));
            }
            if !silt_proto::artifact::asset_media_type_ok(&media_type) {
                return Err(bad_request(format!("a page's files may not be {media_type}")));
            }
            let name: String = name.chars().filter(|char| !char.is_control()).take(200).collect();
            let mut bytes = base64::engine::general_purpose::STANDARD
                .decode(data.trim())
                .map_err(|_| bad_request("the file's base64 doesn't decode"))?;
            // An SVG is kept only as a picture, whatever it held.
            if media_type.starts_with("image/svg+xml") {
                bytes = silt_proto::svg::sanitized_svg(&bytes).map_err(bad_request)?;
            }
            if bytes.len() as u64 > silt_proto::artifact::ASSET_BYTES {
                return Err(bad_request("the file is larger than a page keeps"));
            }
            let limit = server.config().artifact_assets_mib.saturating_mul(1 << 20);
            let taken: u64 = silt_proto::page::assets(&page.docs).iter().map(|kept| kept.size).sum();
            if taken.saturating_add(bytes.len() as u64) > limit {
                return Err(bad_request(format!("this page's files would take more than this server's {} MiB", limit >> 20)));
            }
            let blob = server.shared.blobs.put(&bytes).await.map_err(|_| bad_request("the file couldn't be kept"))?;
            let asset = format!("{:032x}", uuid::Uuid::new_v4().as_u128())[..12].to_owned();
            let size = bytes.len() as u64;
            let op = silt_log::PageOp::Asset {
                artifact,
                asset: asset.clone(),
                blob,
                name: name.clone(),
                media_type: media_type.clone(),
                size,
            };
            crate::writes::write_as_with(&server, browser, page.family, page.thread, None, Op::Page(op)).await?;
            Ok(Json(
                serde_json::to_value(AssetView { url: format!("_assets/{asset}"), id: asset, name, media_type, size })
                    .unwrap_or_default(),
            ))
        }
        AssetRequest::Delete { id: asset } => {
            if page.level < Level::Collaborator {
                return Err(crate::forbidden("only the thread's owner and collaborators delete a page's files"));
            }
            let path = format!("_assets/{asset}");
            if !silt_proto::page::asset_id_ok(&asset) || !page.docs.contains_key(&path) {
                return Err(not_found());
            }
            let op = silt_log::PageOp::Deleted { artifact, path };
            crate::writes::write_as_with(&server, browser, page.family, page.thread, None, Op::Page(op)).await?;
            Ok(Json(serde_json::json!({ "deleted": asset })))
        }
    }
}

#[derive(Deserialize)]
struct Publish {
    html: String,
    #[serde(default)]
    base: Option<u32>,
}

/// A version an HTML artifact's page saves itself as, for the person
/// (ADR 0072): only its owner and collaborators save one, and only over the
/// version the page was opened at.
async fn publish_artifact(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(publish): Json<Publish>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let viewer = server.viewer(browser.user).await?;
    let readable = Readable::rows(&server, browser.user, &viewer).await?;
    let row = readable.row(&id)?;
    let latest = readable_artifact(&server, browser.user, &id, &artifact, None).await?;
    if latest.kind != "html" || !latest.capabilities.as_ref().is_some_and(|declared| declared.contains_key("artifact")) {
        return Err(bad_request("only an HTML artifact that declares artifact saves itself"));
    }
    if publish.base.is_some_and(|base| base != latest.version) {
        return Err(crate::conflict(format!("conflict: version {} is the latest", latest.version)));
    }
    let collaborator = readable.collaborators.get(&row.id).is_some_and(|names| names.contains(&readable.me));
    if row.owner != readable.me && !collaborator {
        return Err(crate::forbidden("only the thread's owner and collaborators save its artifacts' pages"));
    }
    let bytes = publish.html.into_bytes();
    if bytes.len() as u64 > silt_proto::artifact::ARTIFACT_BYTES {
        return Err(bad_request("the page is larger than an artifact keeps"));
    }
    let note = format!("Saved by the page, for {}", readable.me);
    let version =
        write_version(&server, browser, &viewer, row, latest, "text/html", "index.html", bytes, note, readable.me.clone())
            .await?;
    Ok(Json(serde_json::json!({ "id": artifact, "version": version })))
}

/// Writes `bytes` as artifact `latest`'s next version, recorded in the
/// session that made it, as the person; answers the new version's number.
#[expect(clippy::too_many_arguments, reason = "the parts of one version")]
async fn write_version(
    server: &Server,
    browser: Browser,
    viewer: &Viewer,
    row: &Row,
    latest: ArtifactView,
    media_type: &str,
    file: &str,
    bytes: Vec<u8>,
    note: String,
    by: String,
) -> Result<u32, ApiError> {
    let artifact = latest.id.clone();
    let session = {
        let mut slot = server.room(row.family).await.ok_or_else(not_found)?;
        let browsed = slot.browsed(row.family, viewer);
        let needle = format!("\"id\":\"{artifact}\"");
        browsed.log.iter().rev().find_map(|delta| match &delta.op {
            Op::Conv(silt_log::ConvOp::Native { session, line, .. })
                if line.contains("\"t\":\"artifact\"") && line.contains(&needle) =>
            {
                Some(session.clone())
            }
            _ => None,
        })
    }
    .ok_or_else(not_found)?;
    let version = latest.version + 1;
    let blob = server.shared.blobs.put(&bytes).await.map_err(|_| bad_request("the version couldn't be kept"))?;
    let name = format!("artifact/{artifact}/v{version}/{file}");
    let attachment = Op::Conv(silt_log::ConvOp::Attachment { session: session.clone(), name, blob });
    let capabilities = silt_proto::artifact::with_kind_defaults(&latest.kind, latest.capabilities.clone());
    let view = ArtifactView {
        version,
        media_type: media_type.into(),
        blob: blob.to_string(),
        size: bytes.len() as u64,
        note: Some(note),
        by: Some(by),
        capabilities,
        ..latest
    };
    let line = silt_agents::acp::artifact(&view);
    let native = Op::Conv(silt_log::ConvOp::Native { session, file: silt_log::SessionFile::Main, line });
    // The file and the version naming it are one push, so neither lands alone.
    crate::writes::write_all_as(server, browser, row.family, row.id, None, vec![attachment, native]).await?;
    Ok(version)
}

/// One of the files people added to a page, for a view Silt draws itself,
/// such as a whiteboard's images (ADR 0081).
async fn page_asset_content(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact, asset)): Path<(String, String, String)>,
) -> Result<Json<ArtifactContent>, ApiError> {
    use base64::Engine as _;
    if !silt_proto::page::asset_id_ok(&asset) {
        return Err(not_found());
    }
    let artifact: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    let page = page_of(&server, browser.user, &id, artifact).await?;
    let doc = page.docs.get(&format!("_assets/{asset}")).ok_or_else(not_found)?;
    let blob: silt_types::BlobHash = doc["blob"].as_str().and_then(|blob| blob.parse().ok()).ok_or_else(not_found)?;
    let media_type = doc["media_type"].as_str().unwrap_or("application/octet-stream").to_owned();
    let bytes = server.shared.blobs.get(blob).await.map_err(|_| not_found())?;
    Ok(Json(ArtifactContent { media_type, data: base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

#[derive(Deserialize)]
struct SaveVersion {
    #[serde(default)]
    note: Option<String>,
}

/// Keeps a doc, a sheet or a whiteboard as it stands as its next version,
/// from the person's Save version (ADR 0077).
async fn save_edited_version(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(save): Json<SaveVersion>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let viewer = server.viewer(browser.user).await?;
    let readable = Readable::rows(&server, browser.user, &viewer).await?;
    let row = readable.row(&id)?;
    let latest = readable_artifact(&server, browser.user, &id, &artifact, None).await?;
    if !silt_proto::edited::is_edited(&latest.kind) {
        return Err(bad_request("only a doc, a sheet or a whiteboard is saved as it stands"));
    }
    let collaborator = readable.collaborators.get(&row.id).is_some_and(|names| names.contains(&readable.me));
    if row.owner != readable.me && !collaborator {
        return Err(crate::forbidden("only the thread's owner and collaborators save its artifacts' versions"));
    }
    let artifact_id: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    let snapshot = {
        let mut slot = server.room(row.family).await.ok_or_else(not_found)?;
        let browsed = slot.browsed(row.family, &viewer);
        match latest.kind.as_str() {
            "doc" => silt_log::doc_text_in(&browsed.log, browsed.graph(), row.id, artifact_id),
            "sheet" => {
                let book: Vec<_> = (0..silt_log::sheet_count_in(&browsed.log, browsed.graph(), row.id, artifact_id))
                    .map(|sheet| silt_log::sheet_cells_in(&browsed.log, browsed.graph(), row.id, artifact_id, sheet))
                    .collect();
                let book: Vec<&_> = book.iter().collect();
                let sheets = (0..book.len())
                    .map(|sheet| serde_json::json!({ "rows": silt_proto::edited::book_view(&book, sheet, 0.0).raw }))
                    .collect();
                silt_proto::edited::sheet_content(sheets)
            }
            _ => {
                let docs = browsed.documents(row.id, artifact_id);
                let items: Vec<&serde_json::Value> = docs
                    .iter()
                    .filter(|(path, _)| path.split('/').count() == 2 && path.starts_with("items/"))
                    .map(|(_, doc)| doc)
                    .collect();
                serde_json::json!({ "items": items }).to_string()
            }
        }
    };
    let (media_type, file) =
        if latest.kind == "doc" { (latest.media_type.clone(), "content") } else { ("application/json".into(), "content.json") };
    let note = save
        .note
        .map(|note| note.trim().chars().take(silt_proto::artifact::NOTE_CHARS).collect::<String>())
        .filter(|note| !note.is_empty());
    let note = note.unwrap_or_else(|| format!("Saved by {}", readable.me));
    let version = write_version(
        &server,
        browser,
        &viewer,
        row,
        latest,
        &media_type,
        file,
        snapshot.into_bytes(),
        note,
        readable.me.clone(),
    )
    .await?;
    Ok(Json(serde_json::json!({ "id": artifact, "version": version })))
}

/// A doc's text and a sheet's cells as the person reads them, folded from
/// the deltas they may read (ADR 0077).
async fn edited<T>(
    server: &Server,
    user: UserId,
    page: &PageOf,
    read: impl FnOnce(&[Delta], &silt_crdt::CausalGraph) -> T,
) -> Result<T, ApiError> {
    let viewer = server.viewer(user).await?;
    let mut slot = server.room(page.family).await.ok_or_else(not_found)?;
    let browsed = slot.browsed(page.family, &viewer);
    Ok(read(&browsed.log, browsed.graph()))
}

/// Whether the person may edit a doc or a sheet: anyone who may comment,
/// unless its version asks for a collaborator; the push checks it again.
fn may_edit(page: &PageOf) -> Result<(), ApiError> {
    use silt_proto::page::Level;
    let needs = match page.declared.get("edit").and_then(|edit| edit.get("level")).and_then(serde_json::Value::as_str) {
        Some("collaborator") => Level::Collaborator,
        _ => Level::Comment,
    };
    if page.level < needs { Err(crate::forbidden("you may not edit this")) } else { Ok(()) }
}

/// A doc's text, or the person's edits of it, from the hosted app (ADR 0077).
async fn doc_data(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(asked): Json<silt_proto::edited::DocRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let artifact: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    let page = page_of(&server, browser.user, &id, artifact).await?;
    let read = |log: &[Delta], graph: &silt_crdt::CausalGraph| {
        let text = silt_log::doc_text_in(log, graph, page.thread, artifact);
        serde_json::json!({ "text": text, "base": silt_log::thread_head_in(log, graph, page.thread).to_string() })
    };
    match asked {
        silt_proto::edited::DocRequest::Read => Ok(Json(edited(&server, browser.user, &page, read).await?)),
        silt_proto::edited::DocRequest::Edit { edits, base } => {
            may_edit(&page)?;
            let base: Option<silt_types::Frontier> = match base.as_deref().filter(|base| !base.is_empty()) {
                Some(base) => Some(base.parse().map_err(|_| bad_request("that isn't a version"))?),
                None => None,
            };
            let ops = edited(&server, browser.user, &page, |log, graph| {
                let doc = silt_log::doc_crdt_in(log, graph, page.thread, artifact);
                // Counted against the text the person read, then placed by
                // character in the text now, so what others wrote since stays.
                let edits = match &base {
                    Some(base) => {
                        let seen = doc.attribution_at_vv(&graph.version_vector(base));
                        silt_proto::edited::rebased(&seen, &doc.attribution(), &edits)?
                    }
                    None => edits,
                };
                silt_proto::edited::doc_ops(&doc.text(), &edits)
            })
            .await?
            .map_err(bad_request)?;
            let ops = ops.into_iter().map(|op| Op::Page(silt_log::PageOp::Text { artifact, op })).collect();
            crate::writes::write_all_as(&server, browser, page.family, page.thread, None, ops).await?;
            Ok(Json(edited(&server, browser.user, &page, read).await?))
        }
    }
}

/// A sheet's cells and values, or the person's changes to it, from the
/// hosted app (ADR 0077).
async fn sheet_data(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(asked): Json<silt_proto::edited::SheetRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    use silt_crdt::TextOp;
    use silt_proto::edited::{AxisName, SheetRequest};
    let artifact: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    if asked.sheet() >= silt_proto::edited::SHEETS {
        return Err(bad_request(format!("an artifact has at most {} sheets", silt_proto::edited::SHEETS)));
    }
    let page = page_of(&server, browser.user, &id, artifact).await?;
    // Every sheet, through `sheet` at least, as one about to be written may be past the last.
    let book = |server: Server, sheet: u16| {
        let page = &page;
        async move {
            edited(&server, browser.user, page, |log, graph| {
                let count = silt_log::sheet_count_in(log, graph, page.thread, artifact).max(sheet + 1);
                (0..count).map(|at| silt_log::sheet_cells_in(log, graph, page.thread, artifact, at)).collect::<Vec<_>>()
            })
            .await
        }
    };
    let cells = |server: Server, sheet: u16| {
        let page = &page;
        async move {
            edited(&server, browser.user, page, |log, graph| silt_log::sheet_cells_in(log, graph, page.thread, artifact, sheet))
                .await
        }
    };
    let write = |op: silt_log::PageOp| crate::writes::write_as(&server, browser, page.family, page.thread, None, Op::Page(op));
    let write_all = |ops: Vec<silt_log::PageOp>| {
        crate::writes::write_all_as(&server, browser, page.family, page.thread, None, ops.into_iter().map(Op::Page).collect())
    };
    let lines = |sheet, axis: AxisName, op| silt_log::PageOp::Lines { artifact, sheet, axis: axis.into(), op };
    let today = (crate::now_ms() as f64 / 86_400_000.0).floor() + 25_569.0;
    match asked {
        SheetRequest::Read { sheet, range } => {
            let book = book(server.clone(), sheet).await?;
            let metas = silt_proto::edited::metas_of(&page.docs, book.len());
            let view = silt_proto::edited::book_view_in(&book.iter().collect::<Vec<_>>(), &metas, usize::from(sheet), today);
            match range {
                Some(range) => {
                    Ok(Json(serde_json::json!({ "values": silt_proto::edited::read_range(&view, &range).map_err(bad_request)? })))
                }
                None => Ok(Json(serde_json::to_value(view).unwrap_or_default())),
            }
        }
        SheetRequest::Set { sheet, cells: set, ids } => {
            may_edit(&page)?;
            let now = cells(server.clone(), sheet).await?;
            let (rows, columns) = silt_proto::edited::sheet_growth(&now, &set).map_err(bad_request)?;
            let mut growth = Vec::new();
            if rows > 0 {
                growth.push(lines(sheet, AxisName::Rows, TextOp::Insert { pos: now.rows.len(), content: "r".repeat(rows) }));
            }
            if columns > 0 {
                growth.push(lines(
                    sheet,
                    AxisName::Columns,
                    TextOp::Insert { pos: now.columns.len(), content: "c".repeat(columns) },
                ));
            }
            write_all(growth).await?;
            let book = book(server.clone(), sheet).await?;
            let ops = silt_proto::edited::cell_ops_in(
                artifact,
                sheet,
                &book.iter().collect::<Vec<_>>(),
                usize::from(sheet),
                &set,
                &ids,
            )
            .map_err(bad_request)?;
            let written = ops.len();
            write_all(ops).await?;
            Ok(Json(serde_json::json!({ "written": written })))
        }
        SheetRequest::Insert { sheet, axis, at, count } => {
            may_edit(&page)?;
            let now = cells(server.clone(), sheet).await?;
            let len = if axis == AxisName::Rows { now.rows.len() } else { now.columns.len() };
            let most = if axis == AxisName::Rows { silt_sheet::ROWS } else { silt_sheet::COLUMNS };
            if count == 0 || len.checked_add(count).is_none_or(|grown| grown > most) {
                return Err(bad_request(format!("a sheet has at most {most} of them")));
            }
            let mark = if axis == AxisName::Rows { "r" } else { "c" };
            write(lines(sheet, axis, TextOp::Insert { pos: at.min(len), content: mark.repeat(count) })).await?;
            Ok(Json(serde_json::json!({ "inserted": count })))
        }
        SheetRequest::Format { sheet, name, widths, formats, cells: cell_formats } => {
            may_edit(&page)?;
            let now = cells(server.clone(), sheet).await?;
            let asked = silt_proto::edited::Formatting {
                name: name.as_deref(),
                widths: &widths,
                formats: &formats,
                cells: &cell_formats,
            };
            let op = silt_proto::edited::format_op(artifact, sheet, &now, asked).map_err(bad_request)?;
            write(op).await?;
            Ok(Json(serde_json::json!({ "formatted": true })))
        }
        SheetRequest::Remove { sheet, axis, at, count } => {
            may_edit(&page)?;
            let now = cells(server.clone(), sheet).await?;
            let len = if axis == AxisName::Rows { now.rows.len() } else { now.columns.len() };
            if count == 0 || at.checked_add(count).is_none_or(|end| end > len) {
                return Err(bad_request("those aren't in the sheet"));
            }
            write(lines(sheet, axis, TextOp::Delete { pos: at, len: count })).await?;
            Ok(Json(serde_json::json!({ "removed": count })))
        }
    }
}

/// A sheet as an `.xlsx` workbook, formulas included (ADR 0077).
async fn sheet_xlsx(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
) -> Result<axum::response::Response, ApiError> {
    use axum::http::{HeaderValue, header};
    use axum::response::IntoResponse;
    let mut sheets = Vec::new();
    let (mut sheet, mut count) = (0, 1);
    while sheet < count {
        let Json(view) = sheet_data(
            State(server.clone()),
            Extension(browser),
            Path((id.clone(), artifact.clone())),
            Json(silt_proto::edited::SheetRequest::Read { sheet, range: None }),
        )
        .await?;
        let view: silt_proto::edited::SheetView = serde_json::from_value(view).map_err(|_| not_found())?;
        count = view.sheets;
        let name = view.names.get(usize::from(sheet)).cloned().unwrap_or_else(|| format!("Sheet{}", sheet + 1));
        sheets.push((name, view));
        sheet += 1;
    }
    let bytes = silt_proto::edited::xlsx_book(&sheets).map_err(bad_request)?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    );
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"sheet.xlsx\""));
    Ok(response)
}

/// The page document saying the thread's owner archived the artifact (ADR 0075).
const ARCHIVED: &str = "_meta/archived";

/// Every artifact in the threads the person can read, for the Artifacts
/// page (ADR 0075), with their pins.
async fn artifact_listing(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
) -> Result<Json<Vec<silt_proto::view::ArtifactListed>>, ApiError> {
    use silt_proto::view::{ArtifactListed, artifact_listing, latest_artifacts};
    let readable = Readable::load(&server, browser.user).await?;
    let titles = titles(&server, browser.user).await?;
    let pins: std::collections::HashSet<(Vec<u8>, String)> =
        sqlx::query!("SELECT thread_id, artifact_id FROM artifact_pins WHERE user_id = ?", browser.user)
            .fetch_all(server.db())
            .await?
            .into_iter()
            .map(|row| (row.thread_id, row.artifact_id))
            .collect();
    let with_artifacts: HashSet<FamilyId> = {
        let index = server.shared.index.lock().await;
        readable.families().into_iter().filter(|family| index.digest(*family).is_some_and(|digest| digest.artifacts)).collect()
    };
    let mut rows = Vec::new();
    for row in &readable.rows {
        if !with_artifacts.contains(&row.family) {
            continue;
        }
        let browsed = readable.of(&server, row).await;
        let entries = browsed.entries(row.id);
        let latest = latest_artifacts(entries.iter().map(|(_, entry)| entry));
        if latest.is_empty() {
            continue;
        }
        for (artifact, time_ms) in latest {
            let archived = artifact
                .id
                .parse::<silt_types::ArtifactId>()
                .is_ok_and(|id| browsed.documents(row.id, id).get(ARCHIVED) == Some(&serde_json::Value::Bool(true)));
            rows.push(ArtifactListed {
                pinned: pins.contains(&(crate::id_bytes(row.id.0).to_vec(), artifact.id.clone())),
                thread: row.id.to_string(),
                thread_title: titles.get(&row.id).cloned().flatten(),
                repo: row.repo.clone(),
                owner: row.owner.clone(),
                mine: row.owner == readable.me,
                artifact,
                time_ms,
                archived,
            });
        }
    }
    Ok(Json(artifact_listing(rows)))
}

/// The thumbnail a person's machine drew of an artifact's latest version
/// (ADR 0075); none until one has.
async fn artifact_thumbnail(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
) -> Result<Json<ArtifactContent>, ApiError> {
    use base64::Engine as _;
    let latest = readable_artifact(&server, browser.user, &id, &artifact, None).await?;
    let artifact_id: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    let page = page_of(&server, browser.user, &id, artifact_id).await?;
    let doc = page
        .docs
        .get("_meta/thumbnail")
        .filter(|doc| doc["version"].as_u64() == Some(u64::from(latest.version)))
        .ok_or_else(not_found)?;
    let blob: silt_types::BlobHash = doc["blob"].as_str().and_then(|blob| blob.parse().ok()).ok_or_else(not_found)?;
    let bytes = server.shared.blobs.get(blob).await.map_err(|_| not_found())?;
    Ok(Json(ArtifactContent { media_type: "image/jpeg".into(), data: base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

/// The artifacts the person pinned, for their machines (ADR 0075).
pub(crate) async fn device_pins(
    State(server): State<Server>,
    Extension(caller): Extension<crate::Caller>,
) -> Result<Json<Vec<silt_proto::view::ArtifactPin>>, ApiError> {
    let user = caller.user;
    let viewer = server.viewer(user).await?;
    let readable = Readable::rows(&server, user, &viewer).await?;
    let rows =
        sqlx::query!("SELECT thread_id, artifact_id FROM artifact_pins WHERE user_id = ?", user).fetch_all(server.db()).await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| silt_proto::view::ArtifactPin {
                thread: silt_types::ThreadId(crate::id_from(&row.thread_id)).to_string(),
                artifact: row.artifact_id,
                pinned: true,
            })
            // A thread the person can no longer read keeps its pin back.
            .filter(|pin| readable.row(&pin.thread).is_ok())
            .collect(),
    ))
}

/// A pin or unpin made on one of the person's machines.
pub(crate) async fn device_pin(
    State(server): State<Server>,
    Extension(caller): Extension<crate::Caller>,
    Json(pin): Json<silt_proto::view::ArtifactPin>,
) -> Result<axum::http::StatusCode, ApiError> {
    store_pin(&server, caller.user, &pin.thread, &pin.artifact, pin.pinned).await
}

async fn store_pin(
    server: &Server,
    user: UserId,
    id: &str,
    artifact: &str,
    pinned: bool,
) -> Result<axum::http::StatusCode, ApiError> {
    let _: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    if pinned {
        readable_artifact(server, user, id, artifact, None).await?;
    }
    let viewer = server.viewer(user).await?;
    let readable = Readable::rows(server, user, &viewer).await?;
    let thread = crate::id_bytes(readable.row(id)?.id.0);
    if pinned {
        let now = crate::now_ms();
        sqlx::query!(
            "INSERT OR REPLACE INTO artifact_pins (user_id, thread_id, artifact_id, at_ms) VALUES (?, ?, ?, ?)",
            user,
            thread,
            artifact,
            now
        )
        .execute(server.db())
        .await?;
    } else {
        sqlx::query!("DELETE FROM artifact_pins WHERE user_id = ? AND thread_id = ? AND artifact_id = ?", user, thread, artifact)
            .execute(server.db())
            .await?;
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Pinned {
    pinned: bool,
}

/// Pins an artifact to the top of the person's Artifacts page, or unpins it.
async fn pin_artifact(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(pin): Json<Pinned>,
) -> Result<axum::http::StatusCode, ApiError> {
    store_pin(&server, browser.user, &id, &artifact, pin.pinned).await
}

#[derive(Deserialize)]
struct Archived {
    archived: bool,
}

/// Hides an artifact for everyone, or shows it again: the thread's owner's
/// to do, kept in the thread's page data (ADR 0075).
async fn archive_artifact(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(archive): Json<Archived>,
) -> Result<axum::http::StatusCode, ApiError> {
    let artifact: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    let page = page_of(&server, browser.user, &id, artifact).await?;
    if page.level < silt_proto::page::Level::Owner {
        return Err(crate::forbidden("only the thread's owner archives its artifacts"));
    }
    let op = silt_log::PageOp::Set { artifact, path: ARCHIVED.into(), value: archive.archived.to_string() };
    crate::writes::write_as(&server, browser, page.family, page.thread, None, Op::Page(op)).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// Who views a thread's pages, for their `user` capability.
async fn page_viewer(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<silt_proto::page::Viewer>, ApiError> {
    use silt_proto::page::Level;
    let viewer = server.viewer(browser.user).await?;
    let readable = Readable::rows(&server, browser.user, &viewer).await?;
    let row = readable.row(&id)?;
    let collaborators = readable.collaborators.get(&row.id).cloned().unwrap_or_default();
    let level = if row.owner == readable.me {
        Level::Owner
    } else if collaborators.contains(&readable.me) {
        Level::Collaborator
    } else {
        Level::Comment
    };
    let people = std::iter::once(row.owner.as_str()).chain(collaborators.iter().map(String::as_str));
    Ok(Json(silt_proto::page::Viewer::of(Some(&readable.me), level, people)))
}

#[derive(Deserialize)]
struct GrantChange {
    capability: String,
    /// `granted` or `refused`, or none to ask again.
    #[serde(default)]
    state: Option<String>,
    /// The version the person saw, whose declaration the grant is for; the
    /// latest when none.
    #[serde(default)]
    version: Option<u32>,
}

/// What the person allowed or refused an artifact's page, by capability,
/// where it was for what the latest version declares now (ADR 0072).
async fn artifact_grants(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
) -> Result<Json<std::collections::BTreeMap<String, String>>, ApiError> {
    Ok(Json(grants_held(&server, browser.user, &id, &artifact).await?))
}

/// The person's grants on an artifact that still hold.
pub(crate) async fn grants_held(
    server: &Server,
    user: UserId,
    id: &str,
    artifact: &str,
) -> Result<std::collections::BTreeMap<String, String>, ApiError> {
    let latest = readable_artifact(server, user, id, artifact, None).await?;
    let viewer = server.viewer(user).await?;
    let readable = Readable::rows(server, user, &viewer).await?;
    let thread = crate::id_bytes(readable.row(id)?.id.0);
    let rows = sqlx::query!(
        "SELECT capability, state, declaration FROM artifact_grants WHERE user_id = ? AND thread_id = ? AND artifact_id = ?",
        user,
        thread,
        artifact
    )
    .fetch_all(server.db())
    .await?;
    Ok(rows
        .into_iter()
        .filter(|row| silt_proto::artifact::grant_basis(Some(&latest), &row.capability).as_ref() == Some(&row.declaration))
        .map(|row| (row.capability, row.state))
        .collect())
}

async fn set_artifact_grant(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(change): Json<GrantChange>,
) -> Result<axum::http::StatusCode, ApiError> {
    if !silt_proto::artifact::CAPABILITIES.contains(&change.capability.as_str())
        || artifact.parse::<silt_types::ArtifactId>().is_err()
    {
        return Err(bad_request("no such capability or artifact"));
    }
    let seen = readable_artifact(&server, browser.user, &id, &artifact, change.version).await?;
    let viewer = server.viewer(browser.user).await?;
    let readable = Readable::rows(&server, browser.user, &viewer).await?;
    let thread = crate::id_bytes(readable.row(&id)?.id.0);
    match change.state.as_deref() {
        None => {
            sqlx::query!(
                "DELETE FROM artifact_grants WHERE user_id = ? AND thread_id = ? AND artifact_id = ? AND capability = ?",
                browser.user,
                thread,
                artifact,
                change.capability
            )
            .execute(server.db())
            .await?;
        }
        Some(state @ ("granted" | "refused")) => {
            let declaration = silt_proto::artifact::grant_basis(Some(&seen), &change.capability)
                .ok_or_else(|| bad_request(format!("artifact {artifact} doesn't declare {}", change.capability)))?;
            let at = now_ms();
            sqlx::query!(
                "INSERT INTO artifact_grants (user_id, thread_id, artifact_id, capability, state, declaration, at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT (user_id, thread_id, artifact_id, capability)
                 DO UPDATE SET state = excluded.state, declaration = excluded.declaration, at_ms = excluded.at_ms",
                browser.user,
                thread,
                artifact,
                change.capability,
                state,
                declaration,
                at
            )
            .execute(server.db())
            .await?;
        }
        Some(_) => return Err(bad_request("a grant is granted or refused")),
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// What a frame key opens on the server: one version of one artifact, for
/// the person who asked, whose right to read the thread is checked again
/// each time the frame loads (ADR 0074).
#[derive(Debug, Clone)]
pub(crate) struct FrameGrant {
    user: UserId,
    thread: String,
    artifact: String,
    version: Option<u32>,
    theme: Option<silt_design::frame::Theme>,
    parent: Option<String>,
    boot: Option<String>,
}

#[derive(Deserialize)]
struct FrameAsk {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    theme: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    boot: Option<serde_json::Value>,
}

/// The version of artifact `id` a person may read, the latest when
/// `version` is none, along the thread's lineage.
pub(crate) async fn readable_artifact(
    server: &Server,
    user: UserId,
    thread: &str,
    id: &str,
    version: Option<u32>,
) -> Result<ArtifactView, ApiError> {
    let viewer = server.viewer(user).await?;
    let readable = Readable::rows(server, user, &viewer).await?;
    let row = readable.row(thread)?;
    let pick = |entries: &[(DeltaId, HistoryEntry)]| {
        entries
            .iter()
            .filter_map(|(_, entry)| entry.artifact.as_ref())
            .filter(|artifact| !artifact.inline && artifact.id == id && version.is_none_or(|wanted| wanted == artifact.version))
            .max_by_key(|artifact| artifact.version)
            .cloned()
    };
    let found = match lineage_entries(server, &viewer, row).await {
        Some(entries) => pick(&entries),
        None => {
            server.room(row.family).await.and_then(|slot| slot.index.history(row.id).and_then(|history| pick(&history.entries)))
        }
    };
    found.ok_or_else(not_found)
}

async fn make_frame(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path((id, artifact)): Path<(String, String)>,
    Json(ask): Json<FrameAsk>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let view = readable_artifact(&server, browser.user, &id, &artifact, ask.version).await?;
    if view.kind != "html" {
        return Err(bad_request("only an HTML artifact opens in a frame"));
    }
    let grant = FrameGrant {
        user: browser.user,
        thread: id,
        artifact,
        version: ask.version,
        theme: ask.theme.as_deref().and_then(silt_design::frame::Theme::parse),
        parent: ask.parent.filter(|origin| silt_design::frame::is_origin(origin)),
        boot: ask
            .boot
            .filter(serde_json::Value::is_object)
            .map(|boot| boot.to_string())
            .filter(|text| text.len() <= silt_design::frame::BOOT_BYTES),
    };
    let key = crate::accounts::random_token();
    let owner = browser.user.to_string();
    server.shared.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key.clone(), grant, &owner);
    Ok(Json(
        serde_json::json!({ "path": format!("/f/{key}/"), "expires_in_ms": silt_proto::frames::FRAME_TTL.as_millis() as u64 }),
    ))
}

/// The page a frame key opens, composed as every surface composes it, with
/// its policy as a header that also makes its origin opaque.
pub(crate) async fn serve_frame(State(server): State<Server>, Path(key): Path<String>) -> axum::response::Response {
    use axum::http::{HeaderValue, StatusCode, header};
    use axum::response::IntoResponse;
    let not_found = || (StatusCode::NOT_FOUND, "this frame's key expired or never existed").into_response();
    // The viewer's storage goes into the page once, and isn't kept with the key after (ADR 0072).
    let grant =
        server.shared.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner).open(&key, |grant| grant.boot = None);
    let Some(grant) = grant else {
        return not_found();
    };
    let Ok(view) = readable_artifact(&server, grant.user, &grant.thread, &grant.artifact, grant.version).await else {
        return not_found();
    };
    let Ok(hash) = view.blob.parse::<silt_types::BlobHash>() else {
        return not_found();
    };
    let Ok(content) = server.shared.blobs.get(hash).await else {
        return not_found();
    };
    let style = match view.style.as_deref().and_then(|style| style.parse::<silt_types::BlobHash>().ok()) {
        Some(style) => server.shared.blobs.get(style).await.ok().map(|css| String::from_utf8_lossy(&css).into_owned()),
        None => None,
    };
    let vendor = server.config().artifact_proxy.then(|| format!("{}/vendor/", server.config().public_url()));
    let parts = silt_design::frame::FrameParts {
        style: style.as_deref(),
        theme: grant.theme,
        probe: true,
        vendor: vendor.as_deref(),
        parent: grant.parent.as_deref(),
        policy_meta: false,
        boot: grant.boot.as_deref(),
        frozen: None,
    };
    let page = silt_design::frame::compose(&String::from_utf8_lossy(&content), &parts);
    let files = format!("{}/f/{key}/", server.config().public_url());
    let policy = silt_design::frame::policy_with_files(vendor.as_deref(), &files);
    let mut response = (StatusCode::OK, page).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    if let Ok(value) = HeaderValue::from_str(&format!("sandbox allow-scripts; {policy}")) {
        headers.insert(header::CONTENT_SECURITY_POLICY, value);
    }
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert("cross-origin-resource-policy", HeaderValue::from_static("same-site"));
    response
}

/// A file beside a frame's version, or an asset someone added to its page
/// (ADR 0074), for the person the key was made for.
pub(crate) async fn frame_file(
    State(server): State<Server>,
    Path((key, path)): Path<(String, String)>,
) -> axum::response::Response {
    use axum::http::{HeaderValue, StatusCode, header};
    use axum::response::IntoResponse;
    let not_found = || (StatusCode::NOT_FOUND, "no such file").into_response();
    let grant = server.shared.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key);
    let Some(grant) = grant else {
        return not_found();
    };
    let found = match path.strip_prefix("_assets/") {
        Some(asset) if silt_proto::page::asset_id_ok(asset) => {
            let Ok(artifact) = grant.artifact.parse::<silt_types::ArtifactId>() else {
                return not_found();
            };
            let Ok(page) = page_of(&server, grant.user, &grant.thread, artifact).await else {
                return not_found();
            };
            page.docs.get(&format!("_assets/{asset}")).and_then(|doc| {
                Some((doc["blob"].as_str()?.parse::<silt_types::BlobHash>().ok()?, doc["media_type"].as_str()?.to_owned()))
            })
        }
        Some(_) => None,
        None => match readable_artifact(&server, grant.user, &grant.thread, &grant.artifact, grant.version).await {
            Ok(view) => view
                .files
                .and_then(|files| files.get(&path).cloned())
                .and_then(|file| Some((file.blob.parse::<silt_types::BlobHash>().ok()?, file.media_type))),
            Err(_) => None,
        },
    };
    let Some((blob, media_type)) = found else {
        return not_found();
    };
    let Ok(bytes) = server.shared.blobs.get(blob).await else {
        return not_found();
    };
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&media_type) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(silt_design::frame::FILE_POLICY));
    headers.insert("cross-origin-resource-policy", HeaderValue::from_static("cross-origin"));
    response
}

/// What a thread's page reads as it opens, as a daemon's agent's side
/// answers it (ADR 0195): the parts a server has, each read as its own
/// route reads it, and left out if it fails.
async fn opened(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<silt_proto::view::ThreadOpened>, ApiError> {
    Readable::load(&server, browser.user).await?.row(&id)?;
    let part = || (State(server.clone()), Extension(browser), Path(id.clone()));
    let ((s1, b1, p1), (s2, b2, p2), (s3, b3, p3), (s4, b4, p4)) = (part(), part(), part(), part());
    let (live, turns, comments, behind) =
        tokio::join!(crate::relayed::live(s4, b4, p4), turns(s1, b1, p1), comments(s2, b2, p2), files_behind(s3, b3, p3));
    Ok(Json(silt_proto::view::ThreadOpened {
        // Asked after it otherwise, once this answer had come without it (#782).
        live: live.ok().map(|Json(live)| live),
        turns: turns.ok().map(|Json(turns)| turns),
        comments: comments.ok().map(|Json(comments)| comments),
        behind: behind.ok().map(|Json(behind)| behind),
        ..Default::default()
    }))
}

/// What a thread's page reads as it opens, as a daemon's files' side
/// answers it (ADR 0195).
async fn opened_files(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<silt_proto::view::ThreadOpened>, ApiError> {
    let waiting = waiting_files(&server, &browser, &id).await?;
    let handoff = silt_proto::view::handoff_view(None, &waiting, None);
    Ok(Json(silt_proto::view::ThreadOpened { waiting: Some(waiting), handoff: Some(handoff), ..Default::default() }))
}

async fn turns(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Vec<TurnInfo>>, ApiError> {
    let viewer = server.viewer(browser.user).await?;
    let readable = Readable::rows(&server, browser.user, &viewer).await?;
    let row = readable.row(&id)?;
    let slot = server.room(row.family).await;
    Ok(Json(slot.as_ref().and_then(|slot| slot.index.history(row.id)).map(indexed_turns).unwrap_or_default()))
}

/// [`turn_infos`], from what the index keeps of the thread.
fn indexed_turns(history: &crate::index::History) -> Vec<TurnInfo> {
    let entries = &history.entries;
    (1..)
        .zip(&history.prompts)
        .map(|(number, &began)| {
            // The latest prompt said at or before the mark.
            let prompt =
                entries.iter().rposition(|(_, entry)| opens_turn(&entry.kind) && entry.side.is_none() && entry.time_ms <= began);
            TurnInfo { number, entry: prompt, prompt: prompt.map(|at| entries[at].1.text.clone()).unwrap_or_default() }
        })
        .collect()
}

#[cfg(test)]
fn turn_infos(log: &[Delta], thread: ThreadId, history: &[(DeltaId, HistoryEntry)]) -> Vec<TurnInfo> {
    let mut turns = Vec::new();
    for delta in log.iter().filter(|delta| delta.thread == thread) {
        if let Op::Conv(ConvOp::Turn { mark: silt_log::TurnMark::PromptSubmitted, .. }) = delta.op {
            // The latest prompt said at or before the mark.
            let prompt = history
                .iter()
                .rev()
                .find(|(_, entry)| opens_turn(&entry.kind) && entry.side.is_none() && entry.time_ms <= delta.time_ms);
            turns.push(TurnInfo {
                number: turns.len() + 1,
                entry: prompt.map(|(_, entry)| entry.index),
                prompt: prompt.map(|(_, entry)| entry.text.clone()).unwrap_or_default(),
            });
        }
    }
    turns
}

/// The command of the agent a transcript names.
fn agent_command(agent: &str) -> String {
    silt_agents::agent(agent).map_or_else(|| agent.to_owned(), |known| known.command().to_owned())
}

/// The history graph over what the person may read (ADR 0029, 0030).
async fn graph(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Query(query): Query<GraphQuery>,
) -> Result<Json<Vec<GraphRow>>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let states = states(&server, browser).await?;
    let thread_family = match &query.thread {
        Some(wanted) => match readable.rows.iter().find(|row| row.id.to_string() == *wanted) {
            Some(row) => Some(row.family),
            None => return Ok(Json(Vec::new())),
        },
        None => None,
    };
    let shown: HashMap<ThreadId, &Row> = readable
        .rows
        .iter()
        .filter(|row| {
            query.family.as_ref().is_none_or(|wanted| *wanted == row.family.to_string())
                && thread_family.is_none_or(|wanted| wanted == row.family)
                && query.project.as_ref().is_none_or(|project| *project == row.repo)
                && (!query.mine || row.owner == readable.me)
                && (query.settled || !Mine::of(states.get(&row.id)).settled)
        })
        .map(|row| (row.id, row))
        .collect();
    // Families the index has nothing of yet, as after an update, are
    // indexed as their rooms load.
    let pending: Vec<FamilyId> = {
        let index = server.shared.index.lock().await;
        shown
            .values()
            .map(|row| row.family)
            .filter(|family| index.is_pending(*family))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    for family in pending {
        drop(server.room(family).await);
    }
    server.indexed().await;
    let threads: Vec<String> = shown.keys().map(|thread| crate::hex_upper(&crate::id_bytes(thread.0))).collect();
    let threads = serde_json::to_string(&threads).map_err(ServerError::from)?;
    let kinds = query
        .kinds
        .as_deref()
        .map(|kinds| serde_json::to_string(&kinds.split(',').map(str::trim).collect::<Vec<_>>()))
        .transpose()
        .map_err(ServerError::from)?;
    let limit = i64::try_from(query.limit.unwrap_or(GraphQuery::PAGE).min(GraphQuery::PAGE)).unwrap_or(i64::MAX);
    // The rows the graph keeps of the threads shown, newest first, as
    // `GraphQuery::page` orders them (ADR 0183).
    let events = sqlx::query!(
        r#"SELECT family_id, delta, thread_id, time_ms, kind, turn, text, other, mr FROM graph_events
         WHERE hex(thread_id) IN (SELECT value FROM json_each(?1))
           AND (?2 IS NULL OR kind IN (SELECT value FROM json_each(?2)))
           AND (?3 IS NULL OR time_ms < ?3)
         ORDER BY time_ms DESC, delta DESC
         LIMIT ?4"#,
        threads,
        kinds,
        query.before,
        limit
    )
    .fetch_all(server.db())
    .await?;
    let requests: HashMap<DeltaId, MrStatus> = match events.iter().any(|event| event.mr.is_some()) {
        true => readable.requests(&server).await.into_iter().map(|(_, request, _)| (request.id, request.status)).collect(),
        false => HashMap::new(),
    };
    let digests = readable.digests(&server).await;
    let mut rows = Vec::with_capacity(events.len());
    for event in events {
        let thread = ThreadId(id_from(&event.thread_id));
        let Some(row) = shown.get(&thread) else { continue };
        let status =
            event.mr.and_then(|mr| mr.parse::<DeltaId>().ok()).and_then(|mr| requests.get(&mr)).map(|status| match status {
                MrStatus::Open => "open",
                MrStatus::Approved => "approved",
                MrStatus::Declined { .. } => "declined",
            });
        rows.push(GraphRow {
            commit: (event.kind == "commit").then(|| event.text.clone()),
            id: event.delta,
            kind: event.kind,
            thread: thread.to_string(),
            family: FamilyId(id_from(&event.family_id)).to_string(),
            time_ms: event.time_ms,
            turn: event.turn.and_then(|turn| usize::try_from(turn).ok()),
            text: event.text,
            other: event.other,
            status: status.map(str::to_owned),
            owner: row.owner.clone(),
            agent: digests.get(&thread).and_then(|own| own.agent.as_deref()).map(agent_command),
            settled: Mine::of(states.get(&thread)).settled,
        });
    }
    let mut rows = query.page(rows);
    // Only the page's commits are looked up in the mirror.
    for row in rows.iter_mut().filter(|row| row.kind == "commit") {
        let mirror = server.git_root().join(format!("{}.git", row.family));
        row.text = mirror_subject(&mirror, &row.text).await.unwrap_or_else(|| row.text[..8].to_owned());
    }
    Ok(Json(rows))
}

/// The thread's commits with the turns they came in (ADR 0030), and their
/// subjects from the family's git mirror, which has those origin lacked.
async fn commits(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Vec<silt_proto::view::CommitView>>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let row = readable.row(&id)?;
    let mirror = server.git_root().join(format!("{}.git", row.family));
    let mut views = Vec::new();
    let browsed = readable.of(&server, row).await;
    for commit in silt_log::commits_in(&browsed.log, row.id) {
        let id = commit.commit.to_string();
        views.push(silt_proto::view::CommitView {
            subject: mirror_subject(&mirror, &id).await,
            commit: id,
            branch: commit.branch,
            turn: commit.turn,
            time_ms: commit.time_ms,
            member: commit.member.map(|member| member.to_string()),
        });
    }
    Ok(Json(views))
}

/// The thread's files whose content this server doesn't hold whole, and
/// why, as its blob notes have it (ADR 0146). A machine's checkout leaves
/// such a file as it is on disk until the content arrives.
async fn waiting(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Vec<silt_proto::view::WaitingFile>>, ApiError> {
    Ok(Json(waiting_files(&server, &browser, &id).await?))
}

/// How far behind recording the thread's files is: a server records none,
/// so never (ADR 0169).
async fn files_behind(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<silt_proto::view::FilesBehind>, ApiError> {
    Readable::load(&server, browser.user).await?.row(&id)?;
    Ok(Json(silt_proto::view::FilesBehind::default()))
}

/// The thread's Handoff section: what's only on which machine. The server
/// is no machine, so it holds nothing back and hands nothing off.
async fn handoff(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<silt_proto::view::HandoffView>, ApiError> {
    let waiting = waiting_files(&server, &browser, &id).await?;
    Ok(Json(silt_proto::view::handoff_view(None, &waiting, None)))
}

async fn waiting_files(server: &Server, browser: &Browser, id: &str) -> Result<Vec<silt_proto::view::WaitingFile>, ApiError> {
    use silt_log::FileView;
    use silt_proto::view::{Waiting, WaitingFile};
    let readable = Readable::load(server, browser.user).await?;
    let row = readable.row(id)?;
    let (thread, family_id) = (row.id, row.family);
    let browsed = readable.of(server, row).await;
    let git_dir = server.git_root().join(format!("{family_id}.git"));
    let blobs = server.blobs().clone();
    let missing = tokio::task::spawn_blocking(move || {
        // A file waits only on content the server lacks, and it rarely lacks any: replaying the family to see which
        // paths name it took the open of a large family's Changes half a second (#704).
        if file_contents(&browsed.log).into_iter().all(|hash| blobs.contains(hash)) {
            return Vec::new();
        }
        let mut bases = MirrorBases::new(git_dir, blobs.clone());
        let mut family = silt_log::Family::new();
        for delta in &browsed.log {
            let _ = family.apply(delta.clone(), &mut bases);
        }
        let view = family.thread_view(thread);
        view.paths()
            .iter()
            .filter_map(|(path, inode)| match view.file(*inode)? {
                FileView::Blob(hash) => Some((path.clone(), hash, false)),
                FileView::TextBlob(hash) => Some((path.clone(), hash, true)),
                _ => None,
            })
            .filter(|(_, hash, _)| !blobs.contains(*hash))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|_| bad_request("the thread's files couldn't be read"))?;
    let mut files = Vec::with_capacity(missing.len());
    for (path, hash, text) in missing {
        let received = server.blobs().received_any(hash).await.unwrap_or(0);
        let state = server.blob_note(hash).await.state(false, received, None);
        files.push(WaitingFile { path, text, size: state.size, received, why: Waiting::from_state(&state) });
    }
    Ok(silt_proto::view::waiting_listing(files))
}

/// The blobs `log` sets files' content to, each once.
fn file_contents(log: &[Delta]) -> std::collections::HashSet<silt_types::BlobHash> {
    use silt_log::Content;
    log.iter()
        .filter_map(|delta| match &delta.op {
            Op::Create { content: Content::Blob(hash) | Content::TextBlob(hash), .. }
            | Op::SetContent { content: Content::Blob(hash) | Content::TextBlob(hash), .. } => Some(*hash),
            _ => None,
        })
        .collect()
}

async fn mirror_subject(mirror: &std::path::Path, commit: &str) -> Option<String> {
    if !mirror.exists() {
        return None;
    }
    let out = tokio::process::Command::new("git")
        .arg("--git-dir")
        .arg(mirror)
        .args(["log", "-1", "--format=%s", commit, "--"])
        .output()
        .await
        .ok()?;
    let subject = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !subject.is_empty()).then_some(subject)
}

/// How a daemon shortens an id it shows, so links from either work.
pub(crate) fn short(id: DeltaId) -> String {
    let actor = id.actor.to_string();
    format!("{}.{}", &actor[actor.len() - 6..], id.lamport.0)
}

/// A thread the person sees, with its history entries and the comments on
/// it as they may read them, and the person's name.
pub(crate) struct SeenThread {
    pub(crate) thread: ThreadId,
    pub(crate) family: FamilyId,
    pub(crate) entries: ThreadEntries,
    pub(crate) comments: Vec<silt_log::Comment>,
    pub(crate) me: String,
}

/// A doc's text CRDT in a thread the person sees, which comments on it
/// anchor in; `artifact` must be one of the thread's docs.
pub(crate) async fn seen_doc(
    server: &Server,
    user: UserId,
    selector: &str,
    artifact: &str,
) -> Result<(silt_types::ArtifactId, silt_crdt::TextDoc), ApiError> {
    let readable = Readable::load(server, user).await?;
    let row = readable.row(selector)?;
    let browsed = readable.of(server, row).await;
    let entries = browsed.entries(row.id);
    let kind = silt_proto::view::latest_artifacts(entries.iter().map(|(_, entry)| entry))
        .into_iter()
        .find(|(view, _)| view.id == artifact)
        .map(|(view, _)| view.kind)
        .ok_or_else(|| bad_request("this thread has no such artifact"))?;
    if kind != "doc" {
        return Err(bad_request("only a doc's text takes comments"));
    }
    let id: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    Ok((id, silt_log::doc_crdt_in(&browsed.log, browsed.graph(), row.id, id)))
}

/// Sheet `sheet` of `artifact` in a thread `user` reads, for a comment on
/// one of its cells.
pub(crate) async fn seen_sheet(
    server: &Server,
    user: UserId,
    selector: &str,
    artifact: &str,
    sheet: u16,
) -> Result<(silt_types::ArtifactId, silt_log::page::SheetCells), ApiError> {
    let readable = Readable::load(server, user).await?;
    let row = readable.row(selector)?;
    let browsed = readable.of(server, row).await;
    let entries = browsed.entries(row.id);
    let kind = silt_proto::view::latest_artifacts(entries.iter().map(|(_, entry)| entry))
        .into_iter()
        .find(|(view, _)| view.id == artifact)
        .map(|(view, _)| view.kind)
        .ok_or_else(|| bad_request("this thread has no such artifact"))?;
    if kind != "sheet" {
        return Err(bad_request("only a sheet's cells take comments"));
    }
    let id: silt_types::ArtifactId = artifact.parse().map_err(|_| bad_request("not an artifact id"))?;
    Ok((id, silt_log::sheet_cells_in(&browsed.log, browsed.graph(), row.id, id, sheet)))
}

pub(crate) async fn seen_thread(server: &Server, user: UserId, selector: &str) -> Result<SeenThread, ApiError> {
    let readable = Readable::load(server, user).await?;
    let row = readable.row(selector)?;
    let browsed = readable.of(server, row).await;
    let log = &browsed.log;
    Ok(SeenThread {
        thread: row.id,
        family: row.family,
        entries: browsed.entries(row.id),
        comments: comments_in(log, row.id),
        me: readable.me.clone(),
    })
}

/// A merge request the person sees, by its id or a daemon's short one, and
/// the person's name.
pub(crate) async fn seen_request(
    server: &Server,
    user: UserId,
    selector: &str,
) -> Result<(FamilyId, MergeRequest, String), ApiError> {
    let readable = Readable::load(server, user).await?;
    let (family, request, _) = readable
        .requests(server)
        .await
        .into_iter()
        .find(|(_, request, _)| short(request.id) == selector || request.id.to_string() == selector)
        .ok_or_else(not_found)?;
    Ok((family, request, readable.me))
}

pub(crate) async fn comments(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<Vec<CommentView>>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let row = readable.row(&id)?;
    let browsed = readable.of(&server, row).await;
    let log = &browsed.log;
    let comments = comments_in(log, row.id);
    // The thread's history as kept until its family changes, and only for
    // a comment on a message: worked out again at each call, it was most
    // of a long thread's comments (#782).
    let history =
        comments.iter().any(|comment| matches!(comment.target, CommentTarget::Message { .. })).then(|| browsed.entries(row.id));
    let commented: BTreeSet<silt_types::ArtifactId> = comments
        .iter()
        .filter_map(|comment| match comment.target {
            CommentTarget::Page { artifact, .. } => Some(artifact),
            _ => None,
        })
        .collect();
    let docs: HashMap<_, _> =
        commented.into_iter().map(|artifact| (artifact, silt_log::doc_crdt_in(log, browsed.graph(), row.id, artifact))).collect();
    let on_cells: BTreeSet<(silt_types::ArtifactId, u16)> = comments
        .iter()
        .filter_map(|comment| match comment.target {
            CommentTarget::Cell { artifact, sheet, .. } => Some((artifact, sheet)),
            _ => None,
        })
        .collect();
    let sheets: HashMap<_, _> = on_cells
        .into_iter()
        .map(|(artifact, sheet)| ((artifact, sheet), silt_log::sheet_cells_in(log, browsed.graph(), row.id, artifact, sheet)))
        .collect();
    Ok(Json(
        comments
            .into_iter()
            .map(|comment| CommentView {
                id: short(comment.id),
                by: comment.by,
                time_ms: comment.time_ms,
                text: comment.text,
                resolved: comment.resolved,
                sent: comment.sent,
                location: match comment.target {
                    CommentTarget::Message { delta } => history
                        .iter()
                        .flat_map(|history| history.iter())
                        .find(|(from, _)| *from == delta)
                        .map_or(CommentLocation::Unknown, |(_, entry)| CommentLocation::Entry {
                            index: entry.index,
                            excerpt: entry.text.chars().take(120).collect(),
                        }),
                    CommentTarget::Page { artifact, start, end } => docs.get(&artifact).map_or(CommentLocation::Unknown, |doc| {
                        silt_proto::edited::doc_comment_location(doc, artifact, &start, &end)
                    }),
                    CommentTarget::Cell { artifact, sheet, row, column } => {
                        sheets.get(&(artifact, sheet)).map_or(CommentLocation::Unknown, |cells| {
                            silt_proto::edited::cell_comment_location(cells, artifact, sheet, &row, &column)
                        })
                    }
                    CommentTarget::Element { artifact, anchor } => {
                        CommentLocation::Element { artifact: artifact.to_string(), anchor }
                    }
                    CommentTarget::Code { .. } => CommentLocation::Unknown,
                },
                replies: comment
                    .replies
                    .into_iter()
                    .map(|reply| ReplyView { id: short(reply.id), by: reply.by, time_ms: reply.time_ms, text: reply.text })
                    .collect(),
            })
            .collect(),
    ))
}

async fn change_state(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
    Json(change): Json<StateChange>,
) -> Result<Json<Mine>, ApiError> {
    let thread = Readable::load(&server, browser.user).await?.row(&id)?.id;
    let Json(state) = crate::me::change_thread(
        State(server),
        Extension(browser.caller()),
        Path(thread.to_string()),
        Json(change.stamped(thread, now_ms())),
    )
    .await?;
    Ok(Json(Mine::of(Some(&state))))
}

fn status_text(status: &MrStatus) -> String {
    match status {
        MrStatus::Open => "open".into(),
        MrStatus::Approved => "approved".into(),
        MrStatus::Declined { reason } if reason.is_empty() => "declined".into(),
        MrStatus::Declined { reason } => format!("declined: {reason}"),
    }
}

/// `moved` is when its fork last moved, as the reader may read it.
fn mr_summary(request: &MergeRequest, moved: Option<i64>) -> MrSummary {
    let open = request.status == MrStatus::Open;
    let asked = request.changes_requested.as_ref().filter(|_| open);
    MrSummary {
        id: short(request.id),
        fork: request.fork.to_string(),
        target: request.target.to_string(),
        title: request.title.clone(),
        summary: request.summary.clone(),
        status: status_text(&request.status),
        opened_ms: request.opened_ms,
        decided_ms: request.decided_ms,
        changes_requested: asked.map(|asked| asked.reason.clone()),
        updated_since: asked.is_some_and(|asked| moved.is_some_and(|moved| moved > asked.at_ms)),
    }
}

async fn merge_requests(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
) -> Result<Json<Vec<MrSummary>>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let mut requests = readable.requests(&server).await;
    requests.sort_by_key(|(_, request, _)| request.opened_ms);
    Ok(Json(requests.iter().map(|(_, request, moved)| mr_summary(request, *moved)).collect()))
}

pub(crate) async fn merge_request(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<MrDetails>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let (family, request, moved) = readable
        .requests(&server)
        .await
        .into_iter()
        .find(|(_, request, _)| short(request.id) == id || request.id.to_string() == id)
        .ok_or_else(not_found)?;
    let browsed = readable.family(&server, family).await;
    let conversation = browsed
        .entries(request.fork)
        .iter()
        .map(|(_, entry)| ShowLine::Entry { kind: entry.kind.clone(), text: entry.text.clone() })
        .collect();
    Ok(Json(MrDetails {
        mr: mr_summary(&request, moved),
        diff: String::new(),
        conflicts: Vec::new(),
        conversation,
        files: Vec::new(),
        seen_files: 0,
        guide: request.guide.clone().map(|(text, by)| MrGuide { text, by }),
        binary_conflicts: Vec::new(),
        totals: None,
    }))
}

async fn search(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<SearchResult>>, ApiError> {
    let Json(reply) = crate::search(State(server), Extension(browser.caller()), Query(query)).await?;
    Ok(Json(
        reply
            .hits
            .into_iter()
            .map(|hit| SearchResult {
                thread: hit.thread.to_string(),
                kind: hit.kind,
                snippet: hit.snippet,
                owner: Some(hit.owner),
                status: Some(hit.status),
                repo: Some(hit.repo),
                time_ms: Some(hit.time_ms),
                turn: None,
                before_compaction: false,
                artifact: hit.artifact,
                labels: hit.labels,
            })
            .collect(),
    ))
}

/// Search hits in the current text of the docs and sheets of the threads
/// the person can read, newest first. Their text isn't in the index, as
/// it's the sum of every edit rather than any one delta; a branch or file
/// filter leaves them out, as a doc has neither.
pub(crate) async fn edited_hits(
    server: &Server,
    user: UserId,
    query: &SearchQuery,
    limit: usize,
) -> Result<Vec<silt_proto::SearchHit>, ApiError> {
    if query.branch.is_some() || query.file.is_some() || query.q.trim().is_empty() {
        return Ok(Vec::new());
    }
    let label_filters: Vec<(String, Option<String>)> = match query.labels.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let mut out = Vec::new();
            for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let Ok(parsed) = silt_log::parse_label_filter(item) else {
                    return Ok(Vec::new());
                };
                out.push(parsed);
            }
            out
        }
        _ => Vec::new(),
    };
    let readable = Readable::load(server, user).await?;
    // Only families that showed a doc or a sheet are read.
    let (edited, labels_by_thread): (HashSet<FamilyId>, HashMap<ThreadId, std::collections::BTreeMap<String, String>>) = {
        let index = server.shared.index.lock().await;
        let edited =
            readable.families().into_iter().filter(|family| index.digest(*family).is_some_and(|digest| digest.edited)).collect();
        let labels = readable
            .rows
            .iter()
            .map(|row| {
                let labels = index
                    .digest(row.family)
                    .and_then(|digest| digest.threads.get(&row.id))
                    .map(|entry| entry.labels.clone())
                    .unwrap_or_default();
                (row.id, labels)
            })
            .collect();
        (edited, labels)
    };
    let mut found = Vec::new();
    for row in &readable.rows {
        let thread_labels = labels_by_thread.get(&row.id);
        if query.repo.as_ref().is_some_and(|repo| *repo != row.repo)
            || query.author.as_ref().is_some_and(|author| *author != row.owner)
            || !edited.contains(&row.family)
            || (!label_filters.is_empty() && !thread_labels.is_some_and(|labels| silt_log::labels_match(labels, &label_filters)))
        {
            continue;
        }
        let browsed = readable.of(server, row).await;
        let entries = browsed.entries(row.id);
        for (artifact, time_ms) in silt_proto::view::latest_artifacts(entries.iter().map(|(_, entry)| entry)) {
            if !matches!(artifact.kind.as_str(), "doc" | "sheet")
                || query.since.is_some_and(|since| time_ms < since)
                || query.until.is_some_and(|until| time_ms > until)
            {
                continue;
            }
            let Ok(id) = artifact.id.parse::<silt_types::ArtifactId>() else { continue };
            if let Some(snippet) = silt_proto::edited::text_hit(&browsed.edited_text(row.id, id, &artifact.kind), &query.q) {
                found.push((row, artifact.kind.clone(), snippet, time_ms, artifact.id.clone()));
            }
        }
    }
    found.sort_by_key(|(.., time_ms, _)| std::cmp::Reverse(*time_ms));
    let mut hits = Vec::new();
    for (row, kind, snippet, time_ms, artifact) in found {
        let thread_id = crate::id_bytes(row.id.0).to_vec();
        let activity = sqlx::query!("SELECT branch, merged, last_ms FROM thread_activity WHERE thread_id = ?", thread_id)
            .fetch_optional(server.db())
            .await?;
        let branch = activity.as_ref().and_then(|row| row.branch.clone());
        let status = match activity {
            Some(row) if row.merged == 1 => silt_proto::ThreadStatus::Merged,
            Some(row) if row.last_ms >= now_ms() - silt_proto::ACTIVE_MS => silt_proto::ThreadStatus::Active,
            _ => silt_proto::ThreadStatus::Idle,
        };
        if query.status.is_some_and(|wanted| wanted != status) {
            continue;
        }
        hits.push(silt_proto::SearchHit {
            thread: row.id,
            repo: row.repo.clone(),
            owner: row.owner.clone(),
            status,
            branch,
            kind,
            snippet,
            time_ms,
            artifact: Some(artifact),
            labels: labels_by_thread.get(&row.id).cloned().unwrap_or_default(),
        });
        if hits.len() >= limit {
            break;
        }
    }
    Ok(hits)
}

#[derive(Deserialize)]
struct InboxAll {
    #[serde(default)]
    all: bool,
}

async fn inbox(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Query(query): Query<InboxAll>,
) -> Result<Json<Vec<InboxEntry>>, ApiError> {
    let query = crate::inbox::InboxQuery { all: query.all };
    let Json(reply) = crate::inbox::list(State(server), Extension(browser.caller()), Query(query)).await?;
    Ok(Json(
        reply
            .notifications
            .into_iter()
            .map(|note| InboxEntry {
                id: note.id,
                kind: note.kind,
                thread: note.thread.to_string(),
                actor: note.actor,
                text: note.text,
                created_ms: note.created_ms,
                read: note.read,
                action: note.action,
                notify: note.notify,
                server: None,
            })
            .collect(),
    ))
}

async fn inbox_read(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Json(read): Json<InboxRead>,
) -> Result<Json<&'static str>, ApiError> {
    crate::inbox::read(State(server), Extension(browser.caller()), Json(read)).await?;
    Ok(Json("read"))
}

async fn notification_settings(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
) -> Result<Json<Vec<silt_proto::KindSetting>>, ApiError> {
    crate::inbox::settings(State(server), Extension(browser.caller())).await
}

async fn change_notification_setting(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Json(setting): Json<silt_proto::KindSetting>,
) -> Result<Json<Vec<silt_proto::KindSetting>>, ApiError> {
    crate::inbox::change_setting(State(server), Extension(browser.caller()), Json(setting)).await
}

async fn org(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
) -> Result<Json<silt_proto::OrgInfo>, ApiError> {
    Ok(Json(crate::orgs::info(&server, browser.user).await?))
}

async fn projects(State(server): State<Server>, Extension(browser): Extension<Browser>) -> Result<Json<Vec<Project>>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let requests = readable.requests(&server).await;
    let Json(reply) = crate::projects::list(State(server), Extension(browser.caller())).await?;
    Ok(Json(
        reply
            .projects
            .into_iter()
            .map(|info| {
                let open = requests
                    .iter()
                    .filter(|(_, request, _)| request.status == MrStatus::Open)
                    .filter(|(_, request, _)| readable.rows.iter().any(|row| row.id == request.target && row.repo == info.repo))
                    .count();
                Project {
                    open_mrs: u32::try_from(open).unwrap_or(u32::MAX),
                    repo: info.repo,
                    name: info.name,
                    origin_url: info.origin_url,
                    visibility: info.visibility,
                    default_agent: info.default_agent,
                    default_preset: info.default_preset,
                    git_notes: info.git_notes,
                    forge_comments: info.forge_comments,
                    threads: info.threads,
                    clone: None,
                    home: None,
                    server: None,
                    workspace: None,
                    workspace_why: None,
                    no_git: false,
                    members: info.members,
                }
            })
            .collect(),
    ))
}

/// Git's texts read from a family's mirror, and text bases from the
/// server's own blobs, for files the server folds (ADR 0146).
struct MirrorBases {
    git_dir: std::path::PathBuf,
    blobs: silt_store::BlobStore,
    // A base found missing stays missing for the fold, even if a push brings it meanwhile:
    // edits admitted without it would otherwise be checked against it.
    missing: HashSet<silt_log::Base>,
}

impl MirrorBases {
    fn new(git_dir: std::path::PathBuf, blobs: silt_store::BlobStore) -> Self {
        Self { git_dir, blobs, missing: HashSet::new() }
    }

    fn read(&self, base: silt_log::Base) -> Option<String> {
        let oid = match base {
            silt_log::Base::Git(oid) => oid,
            silt_log::Base::Blob(hash) => return String::from_utf8(self.blobs.read(hash).ok()?).ok(),
        };
        let out = std::process::Command::new("git")
            .arg("--git-dir")
            .arg(&self.git_dir)
            .args(["cat-file", "blob", &oid.to_string()])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8(out.stdout).ok()
    }
}

impl silt_log::BaseText for MirrorBases {
    fn text(&mut self, base: silt_log::Base) -> Option<String> {
        if self.missing.contains(&base) {
            return None;
        }
        let text = self.read(base);
        if text.is_none() {
            self.missing.insert(base);
        }
        text
    }
}

/// The server's fold of a family's log. An edit whose base the server lacks
/// still joins the history, its file left as that base, so what came after
/// it shows; a device fetches the base or stops instead (ADR 0146).
fn fold(log: Vec<Delta>, bases: &mut dyn silt_log::BaseText) -> silt_log::Family {
    let mut family = silt_log::Family::new();
    for delta in log {
        // A delta that fails a check is left out, as a device leaves out one it can't apply.
        let _ = family.apply_admitting_missing_bases(delta, bases);
    }
    family
}

/// A thread's files as the server folds them from the family's deltas, with
/// git's texts from the family's mirror, for a page in the hosted app when
/// none of the person's devices answers (ADR 0078). It reads the thread as
/// it is now; a version's files and a file's history are a device's to read.
pub(crate) async fn projected_files(
    server: &Server,
    user: UserId,
    selector: &str,
    config: serde_json::Value,
    asked: silt_proto::page::FilesRequest,
) -> Result<serde_json::Value, ApiError> {
    use silt_log::{BaseText as _, FileView};
    use silt_proto::page::{FilesRequest, files_allowed, list_files};
    let readable = Readable::load(server, user).await?;
    let row = readable.row(selector)?;
    let (thread, family_id) = (row.id, row.family);
    let log = readable.of(server, row).await.log.clone();
    let git_dir = server.git_root().join(format!("{family_id}.git"));
    let blobs = server.blobs().clone();
    tokio::task::spawn_blocking(move || {
        let mut bases = MirrorBases::new(git_dir, blobs);
        let family = fold(log, &mut bases);
        let view = family.thread_view(thread);
        let paths = view.paths();
        match asked {
            FilesRequest::List { path, recursive, cursor } => {
                let shown = paths
                    .iter()
                    .filter(|(_, inode)| view.tree().kind(**inode) == Some(silt_crdt::InodeKind::File))
                    .map(|(path, _)| path.as_str())
                    .filter(|path| files_allowed(&config, path));
                let (entries, next) = list_files(shown, &path, recursive, cursor.as_deref());
                Ok(serde_json::json!({ "entries": entries, "cursor": next }))
            }
            FilesRequest::Read { path, at: None } => {
                if !files_allowed(&config, &path) {
                    return Err(bad_request(format!("not_found: this page may not read {path}")));
                }
                let inode = *paths.get(&path).ok_or_else(|| bad_request(format!("not_found: {path} isn't in the thread")))?;
                let text = match view.file(inode) {
                    Some(FileView::Text(text)) => text,
                    Some(view @ (FileView::GitText(_) | FileView::TextBlob(_))) => {
                        view.base().and_then(|base| bases.text(base)).ok_or_else(|| {
                            bad_request(format!(
                                "unavailable: {path}'s text isn't on the server, and none of your devices is online"
                            ))
                        })?
                    }
                    Some(FileView::Blob(_) | FileView::Unrecorded { .. }) | None => {
                        return Err(bad_request(format!("{path} isn't text")));
                    }
                };
                if text.len() > 4 << 20 {
                    return Err(bad_request(format!("too_large: {path} is over 4 MiB")));
                }
                let revision = family.thread_head(thread).to_string();
                Ok(serde_json::json!({ "path": path, "text": text, "size": text.len(), "revision": revision }))
            }
            FilesRequest::Read { .. } | FilesRequest::History { .. } => Err(bad_request(
                "unavailable: a version's files and a file's history are read by one of your devices, and none is online",
            )),
        }
    })
    .await
    .map_err(|_| bad_request("the files couldn't be read"))?
}

fn default_true() -> bool {
    true
}

fn default_resolution() -> silt_proto::view::Resolution {
    silt_proto::view::Resolution::Day
}

#[derive(Deserialize)]
struct UsageOverviewQuery {
    #[serde(default)]
    since_ms: Option<i64>,
    #[serde(default)]
    until_ms: Option<i64>,
    #[serde(default)]
    tz_offset_minutes: i32,
    #[serde(default = "default_resolution")]
    resolution: silt_proto::view::Resolution,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default = "default_true")]
    include_subagents: bool,
}

type ServerUsageRowRead =
    (Vec<u8>, Vec<u8>, String, i64, String, Option<String>, i64, i64, i64, i64, i64, i64, Option<i64>, bool);

macro_rules! select_server_usage {
    () => {
        "SELECT thread_id, family_id, side, time_ms, agent, model,
            input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
            output_tokens, reasoning_tokens, cost_micros, is_local
         FROM usage_rows"
    };
    ($clause:literal) => {
        concat!(
            "SELECT thread_id, family_id, side, time_ms, agent, model,
                input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
                output_tokens, reasoning_tokens, cost_micros, is_local
             FROM usage_rows ",
            $clause
        )
    };
}

fn server_usage_record(
    raw: ServerUsageRowRead,
    visible: &HashMap<ThreadId, &Row>,
    digests: &HashMap<ThreadId, ThreadDigest>,
) -> Option<silt_usage::UsageRecord> {
    let (
        thread_bytes,
        _family_bytes,
        side,
        time_ms,
        agent,
        model,
        input,
        cache_read,
        cache_write,
        cache_write_1h,
        output,
        reasoning,
        cost_micros,
        is_local,
    ) = raw;
    let thread_id = ThreadId(id_from(&thread_bytes));
    let row = *visible.get(&thread_id)?;
    let personal = silt_types::is_personal(&row.repo);
    let (project_id, project_name) =
        if personal { (None, None) } else { (Some(row.repo.clone()), Some(silt_proto::project_name(&row.repo))) };
    let title = digests.get(&thread_id).and_then(ThreadDigest::title);
    let to_u64 = |v: i64| u64::try_from(v).unwrap_or(0);
    Some(silt_usage::UsageRecord {
        thread_id: thread_id.to_string(),
        family_id: row.family.to_string(),
        thread_title: title,
        project_id,
        project_name,
        workspace_name: None,
        agent,
        model,
        is_subagent: !side.is_empty(),
        time_ms,
        tokens: silt_proto::view::TokenCounts {
            input: to_u64(input),
            cache_read: to_u64(cache_read),
            cache_write: to_u64(cache_write),
            cache_write_1h: to_u64(cache_write_1h),
            output: to_u64(output),
            reasoning: to_u64(reasoning),
        },
        reported_cost_usd: cost_micros.map(|m| to_u64(m) as f64 / 1_000_000.0),
        local: is_local,
    })
}

async fn usage_overview(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Query(query): Query<UsageOverviewQuery>,
) -> Result<Json<silt_proto::view::UsageOverview>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let digests = readable.digests(&server).await;
    let visible: HashMap<ThreadId, &Row> = readable.rows.iter().map(|row| (row.id, row)).collect();
    let rows: Vec<ServerUsageRowRead> = match (query.since_ms, query.until_ms) {
        (Some(since), Some(until)) => {
            sqlx::query_as(select_server_usage!("WHERE time_ms >= ? AND time_ms <= ?"))
                .bind(since)
                .bind(until)
                .fetch_all(server.db())
                .await?
        }
        (Some(since), None) => {
            sqlx::query_as(select_server_usage!("WHERE time_ms >= ?")).bind(since).fetch_all(server.db()).await?
        }
        (None, Some(until)) => {
            sqlx::query_as(select_server_usage!("WHERE time_ms <= ?")).bind(until).fetch_all(server.db()).await?
        }
        (None, None) => sqlx::query_as(select_server_usage!()).fetch_all(server.db()).await?,
    };
    let records: Vec<silt_usage::UsageRecord> =
        rows.into_iter().filter_map(|raw| server_usage_record(raw, &visible, &digests)).collect();
    let behind = server.shared.index.lock().await.pending().len() as u64;
    let prices = silt_usage::PriceBook::new(silt_proto::view::PriceOverrides::default());
    let q = silt_usage::Query {
        since_ms: query.since_ms,
        until_ms: query.until_ms.unwrap_or_else(now_ms),
        tz_offset_minutes: query.tz_offset_minutes,
        resolution: query.resolution,
        project: query.project,
        agent: query.agent,
        include_subagents: query.include_subagents,
        indexing: behind > 0,
        indexing_behind: behind,
    };
    Ok(Json(silt_usage::aggregate(&records, &q, &prices)))
}

async fn thread_usage(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
    Path(id): Path<String>,
) -> Result<Json<silt_proto::view::ThreadUsageView>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let target = readable.row(&id)?;
    let digests = readable.digests(&server).await;
    let visible: HashMap<ThreadId, &Row> = readable.rows.iter().map(|row| (row.id, row)).collect();
    let rows: Vec<ServerUsageRowRead> = sqlx::query_as(select_server_usage!("WHERE family_id = ?"))
        .bind(crate::id_bytes(target.family.0))
        .fetch_all(server.db())
        .await?;
    let records: Vec<silt_usage::UsageRecord> =
        rows.into_iter().filter_map(|raw| server_usage_record(raw, &visible, &digests)).collect();
    let prices = silt_usage::PriceBook::new(silt_proto::view::PriceOverrides::default());
    Ok(Json(silt_usage::summarize_thread(&records, &target.id.to_string(), &target.family.to_string(), &prices)))
}

async fn usage_prices(
    State(server): State<Server>,
    Extension(browser): Extension<Browser>,
) -> Result<Json<silt_proto::view::UsagePricesView>, ApiError> {
    let readable = Readable::load(&server, browser.user).await?;
    let digests = readable.digests(&server).await;
    let visible: HashMap<ThreadId, &Row> = readable.rows.iter().map(|row| (row.id, row)).collect();
    let rows: Vec<ServerUsageRowRead> = sqlx::query_as(select_server_usage!()).fetch_all(server.db()).await?;
    let records: Vec<silt_usage::UsageRecord> =
        rows.into_iter().filter_map(|raw| server_usage_record(raw, &visible, &digests)).collect();
    let overrides = silt_proto::view::PriceOverrides::default();
    let prices = silt_usage::PriceBook::new(overrides.clone());
    let unpriced = silt_usage::unpriced_models(&records, &prices);
    Ok(Json(silt_proto::view::UsagePricesView {
        snapshot: prices.snapshot().to_owned(),
        editable: false,
        bundled: prices.bundled().clone(),
        overrides,
        unpriced,
    }))
}

#[cfg(test)]
mod tests {
    use silt_log::TurnMark;

    use super::*;

    #[test]
    fn the_fold_keeps_what_follows_an_edit_whose_base_the_server_lacks() {
        use silt_crdt::{InodeId, InodeKind, Parent, TextOp};
        use silt_log::{Author, Content, FileView};
        let thread = ThreadId(1);
        let base = silt_types::GitOid([1; 20]);
        let mut device = silt_log::Family::new();
        let device_bases = HashMap::from([(silt_log::Base::Git(base), "fn main() {}\n".to_owned())]);
        let mut log = Vec::new();
        let mut add = |family: &mut silt_log::Family, op: Op| {
            let delta = family.delta(silt_types::ActorId(1), thread, Author::User, 0, family.thread_head(thread), op);
            family.apply(delta.clone(), &mut device_bases.clone()).expect("applies on the device");
            log.push(delta.clone());
            delta
        };
        let create = |name: &str, content| Op::Create {
            kind: InodeKind::File,
            parent: Parent::Root,
            name: name.into(),
            content,
            executable: false,
        };
        let main = InodeId(add(&mut device, create("main.rs", Content::GitText(base))).span.first());
        add(&mut device, Op::Text { inode: main, op: TextOp::Insert { pos: 0, content: "// edited\n".into() } });
        let notes = InodeId(add(&mut device, create("notes.md", Content::Empty)).span.first());
        add(&mut device, Op::Text { inode: notes, op: TextOp::Insert { pos: 0, content: "later".into() } });

        let family = fold(log, &mut HashMap::new());
        let view = family.thread_view(thread);
        let paths = view.paths();
        assert_eq!(paths.get("notes.md"), Some(&notes));
        assert_eq!(view.file(notes), Some(FileView::Text("later".into())));
        assert_eq!(view.file(main).and_then(|file| file.base()), Some(silt_log::Base::Git(base)));
        assert_eq!(family.thread_head(thread), device.thread_head(thread));
    }

    #[test]
    fn a_files_waiting_is_worked_out_only_for_content_the_log_names_once_each() {
        use silt_crdt::{InodeKind, Parent};
        use silt_log::{Author, Content};
        let thread = ThreadId(1);
        let mut family = silt_log::Family::new();
        let mut log = Vec::new();
        let (photo, notes, attached) =
            (silt_types::BlobHash([1; 32]), silt_types::BlobHash([2; 32]), silt_types::BlobHash([3; 32]));
        for (name, content) in
            [("a.png", Content::Blob(photo)), ("b.png", Content::Blob(photo)), ("c.md", Content::TextBlob(notes))]
        {
            let op = Op::Create { kind: InodeKind::File, parent: Parent::Root, name: name.into(), content, executable: false };
            let delta = family.delta(silt_types::ActorId(1), thread, Author::User, 0, family.thread_head(thread), op);
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            log.push(delta);
        }
        let session = silt_log::SessionRef { agent: "claude".into(), id: "s".into() };
        let op = Op::Conv(ConvOp::Attachment { session, name: "x.png".into(), blob: attached });
        log.push(family.delta(silt_types::ActorId(1), thread, Author::User, 0, family.thread_head(thread), op));
        assert_eq!(file_contents(&log), std::collections::HashSet::from([photo, notes]));
    }

    #[test]
    fn the_index_keeps_a_threads_history_and_turns_as_reading_its_log_finds_them() {
        let thread = ThreadId(1);
        let mut family = silt_log::Family::new();
        let session = silt_log::SessionRef { agent: "claude".into(), id: "s".into() };
        let mut log = Vec::new();
        let mut add = |family: &mut silt_log::Family, time_ms: i64, op: ConvOp| {
            let delta = family.delta(
                silt_types::ActorId(1),
                thread,
                silt_log::Author::User,
                time_ms,
                family.thread_head(thread),
                Op::Conv(op),
            );
            family.apply(delta.clone(), &mut HashMap::new()).expect("applies");
            log.push(delta.clone());
            delta
        };
        let line = |text: &str| ConvOp::Native { session: session.clone(), file: SessionFile::Main, line: text.into() };
        let mark = |mark| ConvOp::Turn { session: session.clone(), mark };
        add(&mut family, 1, mark(TurnMark::PromptSubmitted));
        let first = add(&mut family, 2, line(r#"{"type":"user","message":{"role":"user","content":"first"}}"#));
        add(
            &mut family,
            3,
            line(r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#),
        );
        add(&mut family, 4, mark(TurnMark::PromptSubmitted));
        add(&mut family, 5, line(r#"{"type":"user","message":{"role":"user","content":"second"}}"#));
        add(&mut family, 6, ConvOp::Rewound { to: first.span.first() });

        let (mut digest, mut index) = (crate::index::Digest::default(), crate::index::FamilyIndex::default());
        for delta in &log {
            digest.observe(&mut index, FamilyId(1), delta, true);
        }
        let history = index.history(thread).expect("kept");
        let read = entries(&log, thread);
        let kept: Vec<_> = history
            .entries
            .iter()
            .map(|(delta, entry)| {
                (*delta, entry.kind.clone(), entry.text.clone(), entry.time_ms, history.rewound.contains(delta))
            })
            .collect();
        let expected: Vec<_> = read
            .iter()
            .map(|(delta, entry)| (*delta, entry.kind.clone(), entry.text.clone(), entry.time_ms, entry.rewound))
            .collect();
        assert_eq!(kept, expected);
        assert!(expected.iter().any(|(.., rewound)| *rewound), "the revert rewound what came after the first prompt");
        assert_eq!(indexed_turns(history), turn_infos(&log, thread, &read));
    }

    #[test]
    fn ids_are_shortened_as_a_daemon_shortens_them() {
        let id = DeltaId::new(silt_types::ActorId(0x0123_4567_89ab_cdef), silt_types::Lamport(42));
        let actor = id.actor.to_string();
        assert_eq!(short(id), format!("{}.42", &actor[actor.len() - 6..]));
    }
}
