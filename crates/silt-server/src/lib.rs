//! The self-hostable sync server (ADR 0009): one SQLite database, a blob
//! store and a [`Room`] per family, behind a small HTTP API.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use silt_log::Delta;
use silt_proto::{
    DevicePollReply, DevicePollRequest, DeviceStartReply, DeviceStartRequest, ErrorReply, FamilyInfo, GENERATION_HEADER,
    InFlightQuery, InFlightReply, InFlightThread, Lease, Listing, LoginReply, LoginRequest, PROTOCOL, PROTOCOL_HEADER,
    PasswordLoginRequest, PushReply, PushRequest, RegisterThread, SearchHit, SearchQuery, SearchReply, ThreadInfo, ThreadStatus,
    VisibilityRequest,
};
use silt_store::BlobStore;
use silt_sync::{PullError, PushError, Room};
use silt_types::{BlobHash, DeltaId, DeviceId, FamilyId, ThreadId};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{QueryBuilder, Row, Sqlite, Transaction};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, OwnedMutexGuard, RwLock};

pub mod accounts;
mod app;
pub mod backup;
mod blob_notes;
mod bridge;
mod browse;
mod collab;
pub mod config;
mod control;
mod devices;
mod events;
pub use silt_forge as forge;
mod git;
mod inbox;
mod index;
mod lifecycle;
mod links;
mod me;
mod orgs;
mod pages;
mod pairing;
mod people;
mod presence;
mod projects;
mod published;
mod push;
mod relayed;
mod rooms;
mod session_store;
mod sign_in;
mod visibility;
mod writes;

pub use accounts::{AccountError, Admin, User};
pub use config::{Config, ConfigError};

use index::Index;
use visibility::Viewer;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Longest a pull waits for new deltas.
const MAX_WAIT: Duration = Duration::from_secs(30);
/// Most deltas one pull answers with, and most bytes of them past the first.
const PULL_LIMIT: usize = 5000;
const PULL_BYTES: usize = 16 << 20;
const PAIRING_TTL_MS: i64 = 15 * 60 * 1000;
use silt_proto::ACTIVE_MS;
const SEARCH_LIMIT: u32 = 50;
/// Largest request body anywhere but the routes that carry work: sign-in
/// pages and the like are reachable without an account (ADR 0016).
const SMALL_BODY: usize = 1 << 20;
/// Largest batch of deltas one push may send.
const DELTAS_BODY: usize = 256 << 20;
/// Largest blob or git pack one request may send.
const LARGE_BODY: usize = 512 << 20;
/// Largest chunk of a blob's upload, with room to spare (ADR 0121).
const CHUNK_BODY: usize = (silt_proto::BLOB_CHUNK as usize) + (1 << 20);
/// How long an unfinished upload is kept for its device to go on with.
pub(crate) const UPLOAD_GRACE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("database error")]
    Database(#[from] sqlx::Error),
    #[error("a delta could not be encoded")]
    Encode(#[from] postcard::Error),
    #[error("I/O error")]
    Io(#[from] std::io::Error),
    #[error("could not write JSON")]
    Json(#[from] serde_json::Error),
    #[error("the deltas kept after a purge no longer fit together")]
    Kept(#[from] PushError),
    #[error(transparent)]
    Stored(#[from] silt_log::StoredError),
}

/// Why the server's data could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("could not create the data directory")]
    DataDir(#[from] std::io::Error),
    #[error("could not open the database")]
    Database(#[from] sqlx::Error),
    #[error("could not migrate the database")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Stored(#[from] silt_log::StoredError),
    #[error("could not set up the HTTP client for sign-in providers")]
    HttpClient(#[from] reqwest::Error),
    #[error(transparent)]
    RedactionKey(#[from] silt_redact::KeyError),
    #[error("could not index the families the index was behind on")]
    Index(#[source] Box<ServerError>),
}

impl From<ServerError> for OpenError {
    fn from(error: ServerError) -> Self {
        Self::Index(Box::new(error))
    }
}

/// One family's room, locked on its own so families sync independently.
/// It's loaded from the database when first needed and let go of when
/// unused (ADR 0183).
pub(crate) struct RoomSlot {
    pub(crate) room: Room,
    /// What the index holds of the family while its room is loaded.
    pub(crate) index: index::FamilyIndex,
    loaded: bool,
    /// Set by a purge that dropped the family, or once the room was let go
    /// of: whoever looked the room up before then finds out once they hold
    /// its lock.
    pub(crate) retired: bool,
    /// Listing views by viewer serial, with the `seq` they were worked
    /// out at: clients list every few seconds, and a view reads every delta.
    pub(crate) views: HashMap<u64, (u64, u64)>,
    /// What the hosted app reads of the family, by which deltas a reader
    /// may read, with the `seq` it was taken at and its stored size.
    pub(crate) browsed: Vec<(u64, Vec<bool>, Arc<browse::Browsed>, u64)>,
    /// The stored size of the room's deltas.
    stored: u64,
    /// Through which stored `seq` the family's snapshot goes.
    snapshotted: i64,
    /// The last stored `seq` the room holds.
    last: i64,
    /// What it weighs against the budget, as its entry reads it.
    weight: Arc<AtomicU64>,
    /// What every room held weighs.
    held: Arc<AtomicU64>,
}

/// A room in the server's map: its slot, and what letting rooms go of
/// reads without locking it.
struct RoomEntry {
    slot: SharedRoom,
    weight: Arc<AtomicU64>,
    /// When it was last looked up, in milliseconds since the server started.
    used: AtomicU64,
}

/// How far everything visibility is worked out from has changed: the
/// database's visibility epoch and the fork map's version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VisibilityAt {
    epoch: i64,
    forks: u64,
}

/// Views kept per room before they are dropped together.
const VIEWS_KEPT: usize = 64;
/// Copies of a family the hosted app reads, each for readers who may read
/// the same deltas, kept per room.
const BROWSED_KEPT: usize = 4;
/// Deltas stored past a family's snapshot that make it kept anew.
const SNAPSHOT_EVERY: usize = 1000;
/// A room's load that takes longer is logged with what it read.
const SLOW_LOAD: Duration = Duration::from_millis(100);
/// How long a room may go unused before it's let go of.
const ROOM_UNUSED: Duration = Duration::from_secs(10 * 60);
/// How often unused rooms are looked for.
const ROOMS_SWEPT_EVERY: Duration = Duration::from_secs(60);

impl RoomSlot {
    fn new(generation: u64, weight: Arc<AtomicU64>, held: Arc<AtomicU64>) -> Self {
        Self {
            room: Room::new(generation),
            index: index::FamilyIndex::default(),
            loaded: false,
            retired: false,
            views: HashMap::new(),
            browsed: Vec::new(),
            stored: 0,
            snapshotted: 0,
            last: 0,
            weight,
            held,
        }
    }

    /// Enough deltas were stored past the family's snapshot to keep one anew.
    fn snapshot_due(&self) -> bool {
        usize::try_from(self.last - self.snapshotted).unwrap_or(0) >= SNAPSHOT_EVERY
    }

    fn weigh(&self) {
        let copies: u64 = self.browsed.iter().map(|(.., size)| *size).sum();
        let before = self.weight.swap(self.stored + copies, Ordering::Relaxed);
        self.held.fetch_add(self.stored + copies, Ordering::Relaxed);
        self.held.fetch_sub(before, Ordering::Relaxed);
    }

    /// The deltas `viewer` may read, kept for whoever may read the same
    /// ones until the room changes.
    pub(crate) fn browsed(&mut self, family: FamilyId, viewer: &Viewer) -> Arc<browse::Browsed> {
        let seq = self.room.seq();
        self.browsed.retain(|(at, ..)| *at == seq);
        let readable = viewer.readable(family.0, &self.room);
        if let Some((_, _, browsed, _)) = self.browsed.iter().find(|(_, kept, ..)| *kept == readable) {
            return Arc::clone(browsed);
        }
        let log: Vec<Delta> =
            self.room.deltas().iter().zip(&readable).filter(|(_, readable)| **readable).map(|(delta, _)| delta.clone()).collect();
        let size = log.iter().map(|delta| silt_log::stored_len(delta) as u64).sum();
        let browsed = Arc::new(browse::Browsed::new(log));
        if self.browsed.len() >= BROWSED_KEPT {
            self.browsed.remove(0);
        }
        self.browsed.push((seq, readable, Arc::clone(&browsed), size));
        self.weigh();
        browsed
    }

    fn view(&mut self, family: FamilyId, viewer: &Viewer) -> u64 {
        let seq = self.room.seq();
        if let Some((at, view)) = self.views.get(&viewer.serial())
            && *at == seq
        {
            return *view;
        }
        let view = viewer.view_of(family.0, &self.room);
        if self.views.len() >= VIEWS_KEPT {
            self.views.clear();
        }
        self.views.insert(viewer.serial(), (seq, view));
        view
    }
}

pub(crate) type SharedRoom = Arc<Mutex<RoomSlot>>;

/// What the server's writer is asked to do.
enum IndexJob {
    Write(index::Indexed),
    /// A push's deltas, answered with the stored `seq` before them once
    /// they're committed.
    Store(Store),
    /// Answers once everything queued before it is written.
    Flush(tokio::sync::oneshot::Sender<()>),
}

struct Store {
    family: FamilyId,
    user: UserId,
    claims: Vec<silt_types::ActorId>,
    /// The deltas as stored, in order.
    encoded: Vec<Vec<u8>>,
    stored: tokio::sync::oneshot::Sender<Result<i64, ServerError>>,
}

/// Index writes queued before pushes wait for room in the queue.
const INDEX_QUEUE: usize = 512;
/// Index writes taken together into one transaction, at most.
const INDEX_BATCH: usize = 256;

/// Writes what pushes queued, their deltas and their index rows, as many as
/// are waiting in one transaction: one transaction per push, and another
/// for its index, held every push behind the one before (#743). Each push's
/// deltas go in under a savepoint of their own, so one that fails fails
/// alone. A failed index write leaves the families behind their stored
/// deltas, which the next start catches up on.
async fn write_index_queue(db: SqlitePool, mut jobs: tokio::sync::mpsc::Receiver<IndexJob>) {
    while let Some(job) = jobs.recv().await {
        let mut batch = Vec::new();
        let mut stores = Vec::new();
        let mut flushes = Vec::new();
        let mut next = Some(job);
        while let Some(job) = next.take() {
            match job {
                IndexJob::Write(indexed) => batch.push(indexed),
                IndexJob::Store(store) => stores.push(store),
                IndexJob::Flush(written) => flushes.push(written),
            }
            if batch.len() + stores.len() < INDEX_BATCH {
                next = jobs.try_recv().ok();
            }
        }
        if stores.is_empty() && batch.is_empty() {
            for written in flushes {
                let _ = written.send(());
            }
            continue;
        }
        let mut stored: Vec<(Store, Result<i64, ServerError>)> = Vec::with_capacity(stores.len());
        let written = async {
            let mut tx = write_transaction(&db).await?;
            for store in stores {
                let result = store_deltas(&mut tx, &store).await;
                stored.push((store, result));
            }
            if !batch.is_empty()
                && let Err(error) = index::keep_all(&mut tx, &mut batch).await
            {
                tracing::warn!(%error, families = batch.len(), "could not write the search index; the next start catches up");
            }
            tx.commit().await
        };
        let committed = written.await;
        for (store, result) in stored {
            let result = match &committed {
                Ok(()) => result,
                Err(error) => Err(ServerError::Io(std::io::Error::other(error.to_string()))),
            };
            let _ = store.stored.send(result);
        }
        if let Err(error) = committed {
            tracing::warn!(%error, "could not commit what pushes queued");
        }
        for written in flushes {
            let _ = written.send(());
        }
    }
}

/// A push's deltas, under a savepoint, numbered after what is stored rather
/// than by the room, which may have skipped a stored delta that no longer
/// applies; the `seq` before them.
async fn store_deltas(tx: &mut Transaction<'static, Sqlite>, store: &Store) -> Result<i64, ServerError> {
    let mut savepoint = sqlx::Connection::begin(&mut **tx).await?;
    collab::claim_actors(&mut savepoint, store.user, &store.claims).await?;
    let family_id = id_bytes(store.family.0);
    let last = sqlx::query_scalar!("SELECT COALESCE(MAX(seq), 0) FROM deltas WHERE family_id = ?", family_id)
        .fetch_one(&mut *savepoint)
        .await?;
    insert_encoded(&mut savepoint, &family_id, last + 1, &store.encoded).await?;
    savepoint.commit().await?;
    Ok(last)
}

/// A family's room as replayed from its stored deltas, with what the index
/// works out from them: its digest, and the rows of deltas stored past
/// `through`.
struct Loaded {
    room: Room,
    index: index::FamilyIndex,
    digest: index::Digest,
    rows: Vec<index::Row>,
    stored: u64,
    /// The last stored `seq`.
    last: i64,
    /// Through which stored `seq` the snapshot it was read from goes.
    snapshotted: i64,
    /// So many deltas were read past the snapshot that it's kept anew.
    snapshot_due: bool,
}

struct Shared {
    db: SqlitePool,
    blobs: BlobStore,
    generation: u64,
    /// Held only to look rooms up, except by a purge, which holds it
    /// throughout so no room appears meanwhile. Room locks come after it,
    /// then `purged`, then `index`.
    rooms: RwLock<HashMap<FamilyId, RoomEntry>>,
    started: Instant,
    /// What the rooms held may weigh before the least recently used are
    /// let go of.
    room_budget: u64,
    /// What the rooms held weigh.
    held: Arc<AtomicU64>,
    waiters: Waiters,
    /// What changed, for the hosted app's pages listening (ADR 0203).
    changes: tokio::sync::broadcast::Sender<events::Changed>,
    /// Its threads' version: moved whenever a listing's threads would
    /// differ, for listings waiting on it.
    listed: tokio::sync::watch::Sender<u64>,
    /// The latest changes of its threads, by version.
    moves: std::sync::Mutex<std::collections::VecDeque<(u64, events::Moved)>>,
    index: Mutex<Index>,
    /// Where pushes and loads queue their index's rows, written after
    /// they're answered, several at once; whoever reads or purges the index
    /// waits for what was queued first ([`Server::indexed`]).
    indexer: tokio::sync::mpsc::Sender<IndexJob>,
    /// Each user's latest visibility snapshot, with when it was taken.
    viewers: Mutex<HashMap<UserId, (VisibilityAt, Arc<Viewer>)>>,
    viewer_serial: std::sync::atomic::AtomicU64,
    data_dir: std::path::PathBuf,
    /// The key of the placeholders this server writes for secrets in what
    /// it records itself (ADR 0123).
    pub(crate) redaction_key: silt_redact::RedactionKey,
    config: Config,
    http: reqwest::Client,
    /// The CDN files artifacts load through this server, when its config
    /// says so (ADR 0071).
    vendor: silt_vendor::Vendor,
    /// Threads purged for good; their deltas are never stored again.
    purged: Mutex<std::collections::HashSet<ThreadId>>,
    presence: Mutex<presence::Board>,
    control: control::Control,
    /// Held while the server writes a delta for someone (`writes`).
    writes: Mutex<()>,
    /// Signs Web Push requests (ADR 0028).
    vapid: web_push_native::jwt_simple::algorithms::ES256KeyPair,
    /// When read-only link tokens opened nothing, lately (ADR 0027).
    link_misses: std::sync::Mutex<Vec<std::time::Instant>>,
    /// Merge requests as a device of each person last showed them.
    mr_views: Mutex<HashMap<relayed::MrView, (std::time::Instant, serde_json::Value)>>,
    /// Merge requests' changes as a device last computed them (ADR 0192).
    kept_mr_views: Mutex<relayed::KeptViews>,
    /// Merge requests' diffs as last shown to each person, cut into their
    /// files, for the pages of them asked for after (ADR 0193).
    mr_diffs: Mutex<HashMap<relayed::MrView, (std::time::Instant, std::sync::Arc<silt_proto::view::SplitDiff>)>>,
    /// Password checks: how many run at once, and recent failures by name.
    passwords: accounts::PasswordChecks,
    /// Families whose pull request comments may need an update (ADR 0042).
    bridge: Option<bridge::Jobs>,
    /// What each frame key opens (ADR 0074).
    frames: std::sync::Mutex<silt_proto::frames::FrameKeys<browse::FrameGrant>>,
    /// The rooms of the pages people view in the hosted app (ADR 0081).
    page_rooms: std::sync::Mutex<rooms::Rooms>,
}

#[derive(Clone)]
pub struct Server {
    shared: Arc<Shared>,
}

impl Server {
    /// Opens the server's data in `data_dir`, reading each family's digest
    /// rather than its deltas (ADR 0183). Each start gets a new generation,
    /// so clients re-check what they synced.
    pub async fn open(data_dir: &Path) -> Result<Self, OpenError> {
        let config = Config::load(data_dir)?;
        Self::open_with(data_dir, config).await
    }

    pub async fn open_with(data_dir: &Path, config: Config) -> Result<Self, OpenError> {
        tokio::fs::create_dir_all(data_dir).await?;
        let db = open_serving_db(data_dir).await?;
        let redaction_key = silt_redact::RedactionKey::load_or_create(&data_dir.join(silt_redact::KEY_FILE))?;
        let generation = u64::from_le_bytes(uuid::Uuid::new_v4().as_bytes()[..8].try_into().expect("8 bytes"));
        let purged = lifecycle::load_purged(&db).await?;
        let (index, behind) = Self::kept_index(&db).await?;
        let (indexer, jobs) = tokio::sync::mpsc::channel(INDEX_QUEUE);
        tokio::spawn(write_index_queue(db.clone(), jobs));
        let http = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?;
        let vapid = push::load_or_make_key(data_dir)?;
        let (bridge, jobs) = match config.forges.is_empty() {
            true => (None, None),
            false => {
                let (bridge, jobs) = tokio::sync::mpsc::unbounded_channel();
                (Some(bridge), Some(jobs))
            }
        };
        let server = Self {
            shared: Arc::new(Shared {
                db,
                blobs: BlobStore::with_rows(data_dir.join("blobs"), data_dir.join("server.sqlite")),
                generation,
                rooms: RwLock::new(HashMap::new()),
                started: Instant::now(),
                room_budget: config.room_budget_mib.saturating_mul(1 << 20),
                held: Arc::default(),
                waiters: Waiters::default(),
                changes: tokio::sync::broadcast::channel(events::CAPACITY).0,
                listed: tokio::sync::watch::Sender::new(0),
                moves: std::sync::Mutex::default(),
                index: Mutex::new(index),
                indexer,
                viewers: Mutex::new(HashMap::new()),
                viewer_serial: std::sync::atomic::AtomicU64::new(0),
                data_dir: data_dir.to_owned(),
                redaction_key,
                vendor: silt_vendor::Vendor::new(&data_dir.join("vendor")),
                purged: Mutex::new(purged),
                presence: Mutex::new(presence::Board::default()),
                control: control::Control::default(),
                writes: Mutex::new(()),
                vapid,
                link_misses: std::sync::Mutex::new(Vec::new()),
                mr_views: Mutex::new(HashMap::new()),
                kept_mr_views: Mutex::default(),
                mr_diffs: Mutex::default(),
                passwords: accounts::PasswordChecks::default(),
                bridge,
                frames: std::sync::Mutex::default(),
                page_rooms: std::sync::Mutex::default(),
                config,
                http,
            }),
        };
        server.catch_up(behind).await?;
        let pending = server.shared.index.lock().await.pending();
        if !pending.is_empty() {
            let server = server.clone();
            tokio::spawn(async move { server.index_pending(pending).await });
        }
        if let Some(jobs) = jobs {
            bridge::start(Arc::downgrade(&server.shared), jobs);
        }
        let swept = Arc::downgrade(&server.shared);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(ROOMS_SWEPT_EVERY).await;
                let Some(shared) = swept.upgrade() else { break };
                let server = Server { shared };
                server.let_go(true).await;
                server.snapshot_due().await;
            }
        });
        let blobs = server.shared.blobs.clone();
        tokio::spawn(async move {
            match blobs.move_in_rows().await {
                Ok(0) => {}
                Ok(moved) => tracing::info!(moved, "moved small blobs into the database"),
                Err(error) => {
                    tracing::warn!(%error, "could not move small blobs into the database; trying again at the next start")
                }
            }
        });
        Ok(server)
    }

    pub fn config(&self) -> &Config {
        &self.shared.config
    }

    pub(crate) fn db(&self) -> &SqlitePool {
        &self.shared.db
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.shared.http
    }

    pub fn router(&self) -> Router {
        let authed = Router::new()
            .route("/v1/listing", get(listing))
            .route("/v1/threads", post(register_thread))
            .route("/v1/threads/{id}/lease", post(take_lease))
            .route("/v1/families/{id}/deltas", post(push).get(pull).layer(DefaultBodyLimit::max(DELTAS_BODY)))
            .route("/v1/blobs/{hash}", put(put_blob).get(get_blob).layer(DefaultBodyLimit::max(LARGE_BODY)))
            .route("/v1/blobs/{hash}/chunks", put(put_blob_chunk).layer(DefaultBodyLimit::max(CHUNK_BODY)))
            .route("/v1/blobs/{hash}/state", get(blob_state))
            .route("/v1/blobs/held", post(note_held))
            .route("/v1/blobs/not-kept", post(note_not_kept))
            .route("/v1/visibility", put(set_visibility))
            .route("/v1/search", get(search))
            .route("/v1/rooms", get(rooms::device_socket))
            .route("/v1/rooms/mux", get(rooms::device_mux))
            .route("/v1/rooms/agent", post(rooms::agent))
            .route("/v1/in-flight", get(in_flight))
            .route("/v1/device", delete(logout_device))
            .route("/v1/threads/{id}/collaborators", post(collab::share))
            .route("/v1/threads/{id}/project", post(projects::move_chat))
            .route("/v1/threads/{id}/delete", post(lifecycle::delete))
            .route("/v1/threads/{id}/restore", post(lifecycle::restore))
            .route("/v1/threads/{id}/purge", post(lifecycle::purge))
            .route("/v1/trash", get(lifecycle::trash))
            .route("/v1/presence", get(presence::list).post(presence::update))
            .route("/v1/control", get(control::poll))
            .route("/v1/control/agents", put(control::report))
            .route("/v1/control/{id}", post(control::answer))
            .route("/v1/control/{id}/progress", post(control::progress))
            .route("/v1/control/{id}/tool", post(control::tool_call))
            .route("/v1/inbox", get(inbox::list))
            .route("/v1/inbox/read", post(inbox::read))
            .route("/v1/me/notifications", get(inbox::settings).put(inbox::change_setting))
            .route("/v1/org", get(orgs::get))
            .route("/v1/projects", get(projects::list))
            .route("/v1/projects/members", put(projects::set_members))
            .route("/v1/me/threads", get(me::threads))
            .route("/v1/me/artifact-pins", get(browse::device_pins).put(browse::device_pin))
            .route("/v1/me/threads/{thread}", patch(me::change_thread))
            .route("/v1/me/seen", get(me::seen))
            .route("/v1/me/seen/{mr}", put(me::mark_seen))
            .route("/v1/me/thread-seen", get(me::thread_seen))
            .route("/v1/me/thread-seen/{thread}", put(me::mark_thread_seen))
            .route("/v1/me/design-systems", get(me::design_systems))
            .route(
                "/v1/me/design-systems/{name}",
                put(me::put_design_system).layer(DefaultBodyLimit::max(silt_proto::DESIGN_SYSTEM_BYTES + (64 << 10))),
            )
            .route("/v1/me/themes", get(me::themes))
            .route("/v1/me/themes/{name}", put(me::put_theme).layer(DefaultBodyLimit::max(silt_proto::THEME_BYTES + (8 << 20))))
            .route("/v1/org/change", post(orgs::change))
            .route("/v1/org/sync/preview", post(orgs::preview_sync))
            .route("/v1/org/people", get(people::list).post(people::change))
            .route("/v1/org/leave", post(people::leave))
            .route("/git/{repo}/{*rest}", get(git::serve).post(git::serve).layer(DefaultBodyLimit::max(LARGE_BODY)))
            .merge(devices::routes())
            .merge(relayed::device_routes())
            .merge(pairing::device_routes())
            .merge(links::device_routes())
            .merge(published::device_routes())
            .merge(session_store::routes())
            .layer(middleware::from_fn_with_state(self.clone(), authenticate));
        let api = Router::new()
            .route("/v1/login", post(login))
            .route("/v1/login/password", post(password_login))
            .route("/v1/device/start", post(device_start))
            .route("/v1/device/poll", post(device_poll))
            .merge(authed)
            .layer(middleware::from_fn_with_state(self.clone(), protocol));
        let pages = Router::new()
            .route("/", get(pages::home))
            .route("/login", get(pages::login_page).post(pages::login))
            .route("/fonts/{name}", get(app::font))
            .route("/vendor/{host}/{*path}", get(links::vendor_file))
            .route("/f/{key}/", get(browse::serve_frame))
            .route("/f/{key}/{*path}", get(browse::frame_file))
            .route("/logout", post(pages::logout))
            .route("/devices/revoke", post(pages::revoke_device))
            .route("/sessions/end-others", post(pages::end_other_sessions))
            .route("/device", get(pages::device_page).post(pages::device))
            .route("/signup", get(pages::signup_page).post(pages::signup))
            .route("/auth/{provider}/start", get(pages::provider_start))
            .route("/auth/{provider}/callback", get(pages::provider_callback))
            .merge(pairing::page_routes())
            .merge(links::page_routes())
            .merge(published::page_routes());
        Router::new()
            .merge(api)
            .merge(pages)
            .merge(app::router(self))
            // Bundles and git pushes are bigger than axum's default limit.
            .layer(DefaultBodyLimit::max(SMALL_BODY))
            .with_state(self.clone())
    }

    pub async fn serve(self, listener: TcpListener) -> std::io::Result<()> {
        if self.config().auth.tailscale.is_some()
            && listener.local_addr().is_ok_and(|addr| !addr.ip().to_canonical().is_loopback())
        {
            tracing::warn!(
                listen = %self.config().listen,
                "`[auth.tailscale]` only trusts `Tailscale-User-Login` headers from loopback; listen on 127.0.0.1 behind `tailscale serve`"
            );
        }
        if let Err(error) = self.purge_expired().await {
            tracing::warn!(%error, "could not purge the trash");
        }
        self.keep_trash_tidy();
        self.watch_devices();
        axum::serve(listener, self.router().into_make_service_with_connect_info::<std::net::SocketAddr>()).await
    }
}

/// Creates a one-time code that lets a device of `user` log in, valid for
/// 15 minutes. The user is created if it doesn't exist.
pub async fn create_pairing_code(data_dir: &Path, user: &str) -> Result<String, AccountError> {
    tokio::fs::create_dir_all(data_dir).await.map_err(OpenError::from)?;
    let db = open_db(data_dir).await?;
    if accounts::user_by_name(&db, user).await?.is_none() {
        accounts::create_user(
            &db,
            &accounts::NewUser { name: user, display_name: None, email: None, password: None, admin: false },
        )
        .await?;
    }
    let code: String = uuid::Uuid::new_v4().simple().to_string()[..10].to_owned();
    let (code_hash, expires) = (hash(&code), now_ms() + PAIRING_TTL_MS);
    sqlx::query!(
        "INSERT INTO pairing_codes (code_hash, expires_ms, user_id) SELECT ?, ?, id FROM users WHERE name = ?",
        code_hash,
        expires,
        user,
    )
    .execute(&db)
    .await?;
    Ok(code)
}

pub(crate) async fn open_db(data_dir: &Path) -> Result<SqlitePool, OpenError> {
    connect_db(db_options(data_dir)?).await
}

/// [`open_db`] for the running server, which copies the WAL into the
/// database in the background rather than in commits.
/// A transaction that holds the write lock from its start, as every one that
/// writes must. One that reads first fails, rather than waits, when another
/// connection writes before it does: a push's index is written while the
/// next push is, and another server or `silt server` command may write to the
/// same file. A write to the search index reads first even when it's the
/// transaction's first statement.
pub(crate) async fn write_transaction(db: &SqlitePool) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
    db.begin_with("BEGIN IMMEDIATE").await
}

async fn open_serving_db(data_dir: &Path) -> Result<SqlitePool, OpenError> {
    let db = connect_db(db_options(data_dir)?.pragma("wal_autocheckpoint", silt_store::AUTOCHECKPOINT_PAGES)).await?;
    silt_store::checkpoint_in_background(db.clone());
    Ok(db)
}

fn db_options(data_dir: &Path) -> Result<SqliteConnectOptions, OpenError> {
    Ok(SqliteConnectOptions::from_str("sqlite://")?
        .filename(data_dir.join("server.sqlite"))
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        // A power cut can lose the last commits but not corrupt the file, and
        // every start is a new generation that clients push again to.
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true))
}

async fn connect_db(options: SqliteConnectOptions) -> Result<SqlitePool, OpenError> {
    let db = SqlitePoolOptions::new().max_connections(4).connect_with(options).await?;
    MIGRATOR.run(&db).await?;
    Ok(db)
}

pub(crate) struct ApiError(StatusCode, ErrorReply);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // The web app reads `error` and a page's `refusal` (ADR 0072); sync
        // clients read the reply's own fields.
        let message = match &self.1 {
            ErrorReply::Invalid { message } | ErrorReply::Forbidden { message } => Some(message.clone()),
            _ => None,
        };
        let refusal = match &self.1 {
            ErrorReply::Forbidden { .. } => Some("not_granted"),
            _ => message.as_deref().and_then(silt_proto::refusal_of),
        };
        let mut body = serde_json::to_value(&self.1).unwrap_or_default();
        if let Some(object) = body.as_object_mut() {
            if let Some(message) = message {
                object.entry("error").or_insert(message.into());
            }
            if let Some(refusal) = refusal {
                object.insert("refusal".into(), refusal.into());
            }
        }
        (self.0, Json(body)).into_response()
    }
}

impl From<ServerError> for ApiError {
    fn from(error: ServerError) -> Self {
        tracing::error!(%error, "request failed");
        Self(StatusCode::INTERNAL_SERVER_ERROR, ErrorReply::Invalid { message: "internal error".into() })
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        ServerError::from(error).into()
    }
}

pub(crate) fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, ErrorReply::Invalid { message: message.into() })
}

pub(crate) fn forbidden(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::FORBIDDEN, ErrorReply::Forbidden { message: message.into() })
}

/// A write over a version that's no longer the latest.
pub(crate) fn conflict(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::CONFLICT, ErrorReply::Invalid { message: message.into() })
}

pub(crate) fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, ErrorReply::NotFound)
}

/// A user's row in the server's database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, sqlx::Type)]
#[sqlx(transparent)]
pub struct UserId(pub i64);

impl std::fmt::Display for UserId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The authenticated device and the user it belongs to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Caller {
    device: DeviceId,
    user: UserId,
}

pub(crate) enum FamilyAccess {
    /// No device has registered or pushed it yet.
    Unknown,
    Visible,
    Hidden,
}

pub(crate) async fn family_access(server: &Server, family: FamilyId, user: UserId) -> Result<FamilyAccess, ApiError> {
    let family_id = id_bytes(family.0);
    let row = sqlx::query_scalar!("SELECT 1 FROM families WHERE id = ?", family_id).fetch_optional(&server.shared.db).await?;
    if row.is_none() {
        return Ok(FamilyAccess::Unknown);
    }
    Ok(if server.viewer(user).await?.sees_family(family.0) { FamilyAccess::Visible } else { FamilyAccess::Hidden })
}

/// Lets `caller` read or write the family, claiming it when it's new.
pub(crate) async fn claim_family(server: &Server, family: FamilyId, caller: Caller) -> Result<(), ApiError> {
    match family_access(server, family, caller.user).await? {
        FamilyAccess::Visible => Ok(()),
        FamilyAccess::Hidden => Err(not_found()),
        FamilyAccess::Unknown => {
            let family = id_bytes(family.0);
            sqlx::query!("INSERT OR IGNORE INTO families (id, owner_id) VALUES (?, ?)", family, caller.user)
                .execute(&server.shared.db)
                .await?;
            Ok(())
        }
    }
}

/// Rejects other protocol versions and stamps every response with the
/// server's generation.
async fn protocol(State(server): State<Server>, request: Request, next: Next) -> Response {
    let version =
        request.headers().get(PROTOCOL_HEADER).and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u32>().ok());
    let mut response = if version == Some(PROTOCOL) {
        next.run(request).await
    } else {
        ApiError(StatusCode::UPGRADE_REQUIRED, ErrorReply::ProtocolMismatch { supported: vec![PROTOCOL] }).into_response()
    };
    response.headers_mut().insert(
        GENERATION_HEADER,
        HeaderValue::from_str(&server.shared.generation.to_string()).expect("digits are a valid header"),
    );
    response
}

async fn authenticate(State(server): State<Server>, mut request: Request, next: Next) -> Response {
    let token = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::to_owned);
    let caller = match &token {
        Some(token) => accounts::device_caller(server.db(), token).await,
        None => Ok(None),
    };
    match caller {
        Ok(Some((device, user))) => {
            request.extensions_mut().insert(Caller { device, user });
            next.run(request).await
        }
        Ok(None) => match token.as_deref().map(|token| departed(server.db(), token)) {
            Some(departed) => match departed.await {
                Ok(true) => ApiError(StatusCode::UNAUTHORIZED, ErrorReply::Departed).into_response(),
                Ok(false) => ApiError(StatusCode::UNAUTHORIZED, ErrorReply::Unauthorized).into_response(),
                Err(error) => ApiError::from(error).into_response(),
            },
            None => ApiError(StatusCode::UNAUTHORIZED, ErrorReply::Unauthorized).into_response(),
        },
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// Whether `token` was a device of someone who left the org or was removed.
async fn departed(db: &SqlitePool, token: &str) -> Result<bool, sqlx::Error> {
    let token_hash = hash(token);
    Ok(sqlx::query_scalar!("SELECT 1 FROM departed_devices WHERE token_hash = ?", token_hash).fetch_optional(db).await?.is_some())
}

async fn login(State(server): State<Server>, Json(body): Json<LoginRequest>) -> Result<Json<LoginReply>, ApiError> {
    let db = &server.shared.db;
    let (code_hash, now) = (hash(&body.code), now_ms());
    let user = sqlx::query_scalar!(
        r#"DELETE FROM pairing_codes WHERE code_hash = ? AND expires_ms > ? RETURNING user_id AS "user_id: UserId""#,
        code_hash,
        now,
    )
    .fetch_optional(db)
    .await?;
    let Some(user) = user else {
        return Err(ApiError(StatusCode::UNAUTHORIZED, ErrorReply::Unauthorized));
    };
    Ok(Json(accounts::issue_device(db, user, &body.name).await?))
}

async fn password_login(
    State(server): State<Server>,
    Json(body): Json<PasswordLoginRequest>,
) -> Result<Json<LoginReply>, ApiError> {
    if !server.config().auth.passwords {
        return Err(forbidden("passwords are turned off on this server; use `silt auth login` without --user"));
    }
    let user = match accounts::check_password(&server, body.user.trim(), &body.password).await {
        Ok(user) => user,
        Err(accounts::PasswordError::Database(error)) => return Err(error.into()),
        Err(accounts::PasswordError::TooManyFailures) => {
            return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, ErrorReply::Unauthorized));
        }
    }
    .ok_or(ApiError(StatusCode::UNAUTHORIZED, ErrorReply::Unauthorized))?;
    Ok(Json(accounts::issue_device(server.db(), user.id, &body.name).await?))
}

async fn device_start(
    State(server): State<Server>,
    Json(body): Json<DeviceStartRequest>,
) -> Result<Json<DeviceStartReply>, ApiError> {
    let (device_code, user_code) = accounts::start_device(server.db(), &body.name).await?;
    Ok(Json(DeviceStartReply {
        verification_url: format!("{}/device?code={user_code}", server.config().public_url()),
        device_code,
        user_code,
        interval_secs: 2,
        expires_in_secs: u64::try_from(accounts::DEVICE_REQUEST_TTL_MS / 1000).unwrap_or(900),
    }))
}

async fn device_poll(
    State(server): State<Server>,
    Json(body): Json<DevicePollRequest>,
) -> Result<Json<DevicePollReply>, ApiError> {
    Ok(Json(accounts::poll_device(server.db(), &body.device_code).await?))
}

/// Signs the calling device out: its token stops working and its leases
/// are released.
async fn logout_device(State(server): State<Server>, Extension(caller): Extension<Caller>) -> Result<StatusCode, ApiError> {
    accounts::revoke_device(server.db(), caller.user, caller.device).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ListingQuery {
    after: Option<u64>,
    wait: Option<u64>,
}

/// Longest a listing waits for a thread to change.
const LISTING_WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(30);

async fn listing(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<ListingQuery>,
) -> Result<impl IntoResponse, ApiError> {
    // A machine waits here to hear of a thread made elsewhere at once,
    // rather than at its next listing, seconds later. It's answered only
    // for a change its person may see, with that change's version, so it
    // learns nothing of when others' threads change, nor how often.
    let version = match query.after {
        None => *server.shared.listed.borrow(),
        Some(after) => {
            let mut listed = server.shared.listed.subscribe();
            let wait = std::time::Duration::from_secs(query.wait.unwrap_or(0)).min(LISTING_WAIT_MAX);
            let deadline = tokio::time::Instant::now() + wait;
            let mut seen = after;
            loop {
                let viewer = server.viewer(caller.user).await?;
                match server.moved_for(caller.user, &viewer, seen) {
                    events::Since::Seen(version) => break version,
                    events::Since::Lost => break *server.shared.listed.borrow(),
                    events::Since::Unseen(version) => seen = version,
                }
                let moved = tokio::time::timeout_at(deadline, listed.wait_for(|version| *version > seen)).await;
                if moved.is_err() {
                    break after;
                }
            }
        }
    };
    let viewer = server.viewer(caller.user).await?;
    let mut families = Vec::new();
    // A family's digest answers for whoever may read all of it; anyone
    // else's view is worked out from its room (ADR 0183).
    let mut partly = Vec::new();
    for (id, digest) in server.shared.index.lock().await.families() {
        if !viewer.sees_family(id.0) {
            continue;
        }
        match digest.whole_for(id, &viewer) {
            true => families.push(FamilyInfo { id, seq: digest.seq, view: viewer.whole_view() }),
            false => partly.push(id),
        }
    }
    for id in partly {
        if let Some(mut slot) = server.room(id).await {
            families.push(FamilyInfo { id, seq: slot.room.seq(), view: slot.view(id, &viewer) });
        }
    }
    families.sort_by_key(|family| family.id);
    let rows = sqlx::query!(
        r#"SELECT t.id, t.family_id, t.repo, t.created_ms, l.device_id AS "device_id?", l.epoch AS "epoch?", u.name AS owner,
             t.visibility, t.made_on
         FROM threads t
         JOIN users u ON u.id = t.owner_id
         LEFT JOIN leases l ON l.thread_id = t.id
         ORDER BY t.created_ms"#
    )
    .fetch_all(&server.shared.db)
    .await?;
    let mut shared = collab::collaborators(&server.shared.db).await?;
    let mut visibility = Vec::new();
    let mut made_on = Vec::new();
    let threads = rows
        .into_iter()
        .map(|row| (ThreadId(id_from(&row.id)), row))
        .filter(|(id, _)| viewer.sees_thread(*id))
        .inspect(|(id, row)| {
            if let Some(own) = row.visibility.as_deref().and_then(|own| own.parse::<silt_proto::Visibility>().ok()) {
                visibility.push((*id, own));
            }
            if let Some(device) = row.made_on.as_deref() {
                made_on.push((*id, DeviceId(id_from(device))));
            }
        })
        .map(|(id, row)| ThreadInfo {
            id,
            family: FamilyId(id_from(&row.family_id)),
            repo: row.repo,
            created_ms: row.created_ms,
            lease: row.device_id.zip(row.epoch).map(|(device, epoch)| Lease {
                device: DeviceId(id_from(&device)),
                epoch: u64::try_from(epoch).unwrap_or_default(),
            }),
            owner: row.owner,
            collaborators: shared.remove(&id).unwrap_or_default(),
        })
        .collect();
    let (deleted, purged) = server.lifecycle(&viewer).await?;
    let running = control::running_elsewhere(&server, caller).await?;
    let devices =
        accounts::devices_of(server.db(), caller.user).await?.into_iter().map(|device| (device.id, device.name)).collect();
    let listed = [(silt_proto::LISTED_HEADER, version.to_string())];
    Ok((listed, Json(Listing { families, threads, deleted, purged, visibility, running, devices, made_on })))
}

async fn register_thread(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(RegisterThread { thread, visibility, origin_url, recovery_of }): Json<RegisterThread>,
) -> Result<StatusCode, ApiError> {
    let db = &server.shared.db;
    orgs::require_thread(db, &thread.repo).await?;
    claim_family(&server, thread.family, caller).await?;
    let (thread_id, family_id) = (id_bytes(thread.id.0), id_bytes(thread.family.0));
    // The hosted app and phones register as no device.
    let device_id = (caller.device != DeviceId(0)).then(|| id_bytes(caller.device.0));
    sqlx::query!(
        "UPDATE families SET root_thread = ?, repo = ? WHERE id = ? AND root_thread IS NULL",
        thread_id,
        thread.repo,
        family_id,
    )
    .execute(db)
    .await?;
    // A chat is its person's own until they share it, and no org holds it
    // (ADR 0059); their memory is theirs alone, always (ADR 0137).
    let chat = silt_types::is_personal(&thread.repo);
    let visibility = if silt_types::is_memory(&thread.repo) { Some(silt_proto::Visibility::Private) } else { visibility };
    let visibility =
        visibility.or_else(|| chat.then_some(silt_proto::Visibility::Private)).map(|visibility| visibility.to_string());
    let inserted = sqlx::query!(
        "INSERT OR IGNORE INTO threads (id, family_id, repo, created_ms, owner_id, visibility, made_on)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        thread_id,
        family_id,
        thread.repo,
        thread.created_ms,
        caller.user,
        visibility,
        device_id,
    )
    .execute(db)
    .await?;
    if inserted.rows_affected() > 0 {
        server.threads_changed(events::Moved::Thread { thread: thread.id, owner: caller.user });
    }
    if !chat {
        orgs::note_project(db, &thread.repo).await?;
    }
    if let Some(origin_url) = origin_url.filter(|_| !thread.repo.is_empty()) {
        projects::note_origin(db, &thread.repo, &silt_proto::shareable_url(&origin_url)).await?;
    }
    if let Some(of) = recovery_of {
        let device =
            sqlx::query_scalar!("SELECT name FROM devices WHERE id = ?", id_bytes(caller.device.0)).fetch_one(db).await?;
        let text = format!(
            "{device} kept its work on thread {} in recovery thread {}: its copy differed from the server's",
            of.short(),
            thread.id.short()
        );
        let note =
            inbox::PersonNote { user: caller.user, kind: "recovered", thread: thread.id, actor: &device, text, action: None };
        inbox::notify_person(&server, note).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Moves the thread's lease to the calling device. Only the owner's
/// devices may; anyone else forks the thread instead (ADR 0010).
async fn take_lease(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    UrlPath(thread): UrlPath<String>,
) -> Result<Json<Lease>, ApiError> {
    let thread = ThreadId::from_str(&thread).map_err(|_| bad_request("invalid thread id"))?;
    let (thread_id, device_id) = (id_bytes(thread.0), id_bytes(caller.device.0));
    let owner = sqlx::query_scalar!(r#"SELECT owner_id AS "owner_id: UserId" FROM threads WHERE id = ?"#, thread_id)
        .fetch_optional(&server.shared.db)
        .await?
        .ok_or_else(not_found)?;
    if !server.viewer(caller.user).await?.sees_thread(thread) {
        return Err(not_found());
    }
    if owner != caller.user {
        return Err(forbidden("this thread belongs to another user; fork it to continue the work"));
    }
    let epoch = sqlx::query_scalar!(
        "INSERT INTO leases (thread_id, device_id, epoch) VALUES (?, ?, 1)
         ON CONFLICT (thread_id) DO UPDATE SET device_id = excluded.device_id, epoch = leases.epoch + 1
         RETURNING epoch",
        thread_id,
        device_id,
    )
    .fetch_one(&server.shared.db)
    .await?;
    Ok(Json(Lease { device: caller.device, epoch: u64::try_from(epoch).unwrap_or_default() }))
}

async fn push(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    UrlPath(family): UrlPath<String>,
    Json(body): Json<PushRequest>,
) -> Result<Json<PushReply>, ApiError> {
    let family = FamilyId::from_str(&family).map_err(|_| bad_request("invalid family id"))?;
    orgs::require_threads(server.db()).await?;
    claim_family(&server, family, caller).await?;
    let mut slot = server.room_or_new(family).await?;
    let slot_ref = &mut *slot;
    // Under the room's lock, so a purge can't finish between this filter
    // and the push.
    let pushed = server.without_purged(body.deltas).await;
    let room = &mut slot_ref.room;
    let (known, new): (Vec<&Delta>, Vec<&Delta>) = pushed.iter().partition(|delta| room.position(delta.span.first()).is_some());
    let declared = collab::declared(&slot_ref.index, &new);
    let (new, claims) = collab::admit(&server, caller.user, family, &declared, new).await?;
    // Building on history the caller can't read would let them pull it in
    // their own thread; such parents count as missing, so the answer tells
    // hidden history and none apart no better (ADR 0016).
    let viewer = server.viewer(caller.user).await?;
    // Whoever may read the whole family may build on any of it; working out
    // what they may read reads every delta, at each push (#743).
    let whole = server.shared.index.lock().await.digest(family).is_none_or(|digest| digest.whole_for(family, &viewer));
    if !whole {
        let readable = viewer.readable_history(family.0, room);
        if let Some(delta) = new
            .iter()
            .find(|delta| delta.parents.ids().iter().any(|parent| room.graph().contains(*parent) && !readable.contains(*parent)))
        {
            return Err(ApiError(StatusCode::CONFLICT, ErrorReply::MissingParents { delta: delta.span.first() }));
        }
    }
    let pushed: Vec<Delta> = known.into_iter().cloned().chain(new).collect();
    let prepared = room.prepare(pushed).map_err(|error| match error {
        PushError::Conflict(delta) => ApiError(StatusCode::CONFLICT, ErrorReply::Conflict { delta }),
        PushError::MissingParents(delta) => ApiError(StatusCode::CONFLICT, ErrorReply::MissingParents { delta }),
        PushError::Invalid { reason, .. } => bad_request(reason),
    })?;
    let stored: Vec<Delta> = prepared.fresh().to_vec();
    // Stored by the server's writer with whatever else is waiting, under
    // the room's lock, so the family's deltas keep their order.
    let encoded = stored.iter().map(silt_log::encode_stored).collect::<Result<Vec<_>, _>>().map_err(ServerError::from)?;
    let (sent, answer) = tokio::sync::oneshot::channel();
    let store = Store { family, user: caller.user, claims, encoded, stored: sent };
    let gone = || ServerError::Io(std::io::Error::other("the server's writer is gone"));
    server.shared.indexer.send(IndexJob::Store(store)).await.map_err(|_| gone())?;
    let last = answer.await.map_err(|_| gone())??;
    let outcome = prepared.commit();
    let through = last + i64::try_from(stored.len()).unwrap_or(i64::MAX);
    let indexed = server.observe(family, &mut slot_ref.index, &stored, through).await;
    slot_ref.stored += stored.iter().map(|delta| silt_log::stored_len(delta) as u64).sum::<u64>();
    slot_ref.weigh();
    slot_ref.last = through;
    // Queued under the room's lock, so index writes keep the order of
    // their pushes and a purge can't come between.
    server.queue_index(indexed).await;
    drop(slot);
    if server.shared.held.load(Ordering::Relaxed) > server.shared.room_budget {
        let server = server.clone();
        tokio::spawn(async move { server.let_go(false).await });
    }
    if !stored.is_empty() {
        server.wake_pulls(family);
        let mut threads: Vec<silt_types::ThreadId> = stored.iter().map(|delta| delta.thread).collect();
        threads.sort_unstable_by_key(|thread| thread.0);
        threads.dedup();
        server.changed(events::Changed::Deltas(threads));
        if let Some(bridge) = server.shared.bridge.as_ref().filter(|_| bridge::touches(&stored)) {
            let _ = bridge.send(family);
        }
        server.note_senders(&stored, caller).await;
        if let Err(error) = server.notify(&stored, caller).await {
            tracing::warn!(%error, "could not write notifications");
        }
    }
    Ok(Json(PushReply { accepted: u64::try_from(outcome.accepted).unwrap_or(u64::MAX), seq: outcome.seq }))
}

#[derive(Deserialize)]
struct PullQuery {
    #[serde(default)]
    after: u64,
    last: Option<String>,
    #[serde(default)]
    wait: u64,
}

async fn pull(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    UrlPath(family): UrlPath<String>,
    Query(query): Query<PullQuery>,
) -> Result<Response, ApiError> {
    let family = FamilyId::from_str(&family).map_err(|_| bad_request("invalid family id"))?;
    if let FamilyAccess::Hidden = family_access(&server, family, caller.user).await? {
        return Err(not_found());
    }
    let viewer = server.viewer(caller.user).await?;
    let last = match &query.last {
        Some(last) => Some(DeltaId::from_str(last).map_err(|_| bad_request("invalid cursor"))?),
        None => None,
    };
    let wait = Duration::from_secs(query.wait).min(MAX_WAIT);
    let notified = server.waiter(family);
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let waiting = notified.notified();
        tokio::pin!(waiting);
        waiting.as_mut().enable();
        // Nothing past a cursor at the family's end is told from the store,
        // rather than by loading a room let go of, as a large one may be
        // (#766).
        if pulled_to_the_end(&server, family, query.after, last).await? {
            if tokio::time::Instant::now() >= deadline {
                return Ok(
                    ([(axum::http::header::CONTENT_TYPE, "application/json")], br#"{"deltas":[]}"#.to_vec()).into_response()
                );
            }
            let _ = tokio::time::timeout_at(deadline, waiting).await;
            continue;
        }
        let reply = match server.room(family).await {
            Some(slot) => {
                let room = &slot.room;
                // Whoever reads every thread of the family reads all of it:
                // working out which deltas they may read reads every one, at
                // each page (#743). The digest is the room's, as pushes
                // change both under the room's lock.
                let whole =
                    server.shared.index.lock().await.digest(family).is_some_and(|digest| digest.whole_for(family, &viewer));
                let readable = (!whole).then(|| viewer.readable(family.0, room));
                let deltas: Vec<(u64, &Delta)> = room
                    .after(query.after, last)
                    .map_err(|error| match error {
                        PullError::UnknownCursor { .. } => ApiError(StatusCode::CONFLICT, ErrorReply::UnknownCursor),
                    })?
                    .filter(|(seq, _)| {
                        readable.as_ref().is_none_or(|readable| {
                            usize::try_from(*seq - 1).is_ok_and(|index| readable.get(index).copied().unwrap_or(false))
                        })
                    })
                    .take(PULL_LIMIT)
                    .scan(0, |bytes, (seq, delta)| {
                        let first = *bytes == 0;
                        *bytes += silt_log::stored_len(delta);
                        (first || *bytes <= PULL_BYTES).then_some((seq, delta))
                    })
                    .collect();
                // Written from the room's deltas rather than copies of them.
                (!deltas.is_empty() || tokio::time::Instant::now() >= deadline)
                    .then(|| serde_json::to_vec(&Pulled { deltas: &deltas }))
                    .transpose()
                    .map_err(ServerError::from)?
            }
            None if query.after == 0 => (tokio::time::Instant::now() >= deadline).then(|| br#"{"deltas":[]}"#.to_vec()),
            None => return Err(ApiError(StatusCode::CONFLICT, ErrorReply::UnknownCursor)),
        };
        if let Some(reply) = reply {
            return Ok(([(axum::http::header::CONTENT_TYPE, "application/json")], reply).into_response());
        }
        let _ = tokio::time::timeout_at(deadline, waiting).await;
    }
}

/// Whether `after`, at the delta `last`, is the family's last stored delta
/// while its room isn't held, so a pull from it finds nothing. A room's
/// `seq` is its delta's place among the family's stored deltas.
async fn pulled_to_the_end(server: &Server, family: FamilyId, after: u64, last: Option<DeltaId>) -> Result<bool, ServerError> {
    let Some(last) = last.filter(|_| after > 0) else {
        return Ok(false);
    };
    if server.holds_room(family).await {
        return Ok(false);
    }
    let family_id = id_bytes(family.0);
    let end = sqlx::query!(
        r#"SELECT (SELECT COUNT(*) FROM deltas WHERE family_id = ?1) AS "count!: i64", format, data
           FROM deltas WHERE family_id = ?1 ORDER BY seq DESC LIMIT 1"#,
        family_id
    )
    .fetch_optional(&server.shared.db)
    .await?;
    let Some(end) = end else {
        return Ok(false);
    };
    if u64::try_from(end.count).ok() != Some(after) {
        return Ok(false);
    }
    Ok(silt_log::decode_stored(end.format, &end.data).is_ok_and(|delta| delta.span.first() == last))
}

/// A [`silt_proto::PullReply`] as written, borrowing the room's deltas.
#[derive(serde::Serialize)]
struct Pulled<'a> {
    deltas: &'a [(u64, &'a Delta)],
}

async fn set_visibility(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<VisibilityRequest>,
) -> Result<StatusCode, ApiError> {
    let db = &server.shared.db;
    let visibility = body.visibility.to_string();
    match (body.repo, body.thread) {
        (Some(repo), None) if silt_types::is_chat(&repo) => {
            return Err(bad_request("chats have no project to set; set each chat's own visibility"));
        }
        (Some(repo), None) if silt_types::is_memory(&repo) => {
            return Err(bad_request("a person's memory is theirs alone"));
        }
        (Some(repo), None) => {
            // A project's visibility is the org's to set (ADR 0172).
            if !orgs::is_admin(db, caller.user).await? {
                return Err(forbidden("only the org's admins can change a project's visibility"));
            }
            orgs::note_project(db, &repo).await?;
            sqlx::query!("UPDATE projects SET visibility = ? WHERE repo = ?", visibility, repo).execute(db).await?;
            server.threads_changed(events::Moved::Everyone);
        }
        (None, Some(thread)) => {
            if !server.viewer(caller.user).await?.sees_thread(thread) {
                return Err(not_found());
            }
            let thread = id_bytes(thread.0);
            let repo =
                sqlx::query_scalar::<_, String>("SELECT repo FROM threads WHERE id = ?").bind(&thread).fetch_optional(db).await?;
            if repo.as_deref().is_some_and(silt_types::is_memory) {
                return Err(bad_request("a person's memory is theirs alone"));
            }
            let updated =
                sqlx::query!("UPDATE threads SET visibility = ? WHERE id = ? AND owner_id = ?", visibility, thread, caller.user)
                    .execute(db)
                    .await?
                    .rows_affected();
            if updated == 0 {
                return Err(forbidden("only the thread's owner can change its visibility"));
            }
            server.threads_changed(events::Moved::Thread { thread: ThreadId(id_from(&thread)), owner: caller.user });
            if body.visibility == silt_proto::Visibility::Private {
                let now = now_ms();
                sqlx::query!("UPDATE thread_links SET revoked_ms = ? WHERE thread_id = ? AND revoked_ms IS NULL", now, thread)
                    .execute(db)
                    .await?;
            }
        }
        _ => return Err(bad_request("give either a repository or a thread")),
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Full-text search over the conversations of every family the caller can
/// see, with filters (ADR 0011).
async fn search(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchReply>, ApiError> {
    let label_filters: Vec<(String, Option<String>)> = match query.labels.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let mut parsed = Vec::new();
            for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let Ok(filter) = silt_log::parse_label_filter(item) else {
                    return Ok(Json(SearchReply { hits: Vec::new() }));
                };
                parsed.push(filter);
            }
            parsed
        }
        _ => Vec::new(),
    };
    let has_filters = query.repo.is_some()
        || query.author.is_some()
        || query.status.is_some()
        || query.branch.is_some()
        || query.file.is_some()
        || query.since.is_some()
        || query.until.is_some()
        || !label_filters.is_empty();
    let terms = fts_query(&query.q);
    if terms.is_empty() && !has_filters {
        return Ok(Json(SearchReply { hits: Vec::new() }));
    }
    server.indexed().await;
    // Only the caller's threads are matched at all, and only a page of them,
    // so a common word doesn't fetch the whole index.
    let viewer = server.viewer(caller.user).await?;
    let (visible_threads, labels_map, titles_map) = {
        let index = server.shared.index.lock().await;
        let mut kept = Vec::new();
        let mut labels_map = HashMap::new();
        let mut titles_map = HashMap::new();
        for thread in viewer.visible_threads() {
            let labels = index.thread_labels(thread);
            if !label_filters.is_empty() && !silt_log::labels_match(&labels, &label_filters) {
                continue;
            }
            if !labels.is_empty() {
                labels_map.insert(thread, labels);
            }
            if let Some(title) = index.thread_title(thread) {
                titles_map.insert(thread, title);
            }
            kept.push(thread);
        }
        (kept, labels_map, titles_map)
    };
    let visible: Vec<String> = visible_threads.iter().map(|thread| hex_upper(&id_bytes(thread.0))).collect();
    let visible = serde_json::to_string(&visible).map_err(ServerError::from)?;
    let limit = i64::from(query.limit.unwrap_or(SEARCH_LIMIT).min(500));

    if terms.is_empty() {
        let rows = sqlx::query(
            "SELECT t.id AS thread_id, t.repo, u.name AS owner, a.branch,
                    COALESCE(a.last_ms, t.created_ms) AS time_ms,
                    CASE WHEN COALESCE(a.merged, 0) = 1 THEN 'merged'
                         WHEN COALESCE(a.last_ms, 0) >= ?1 THEN 'active' ELSE 'idle' END AS status
             FROM threads t
             JOIN users u ON u.id = t.owner_id
             LEFT JOIN thread_activity a ON a.thread_id = t.id
             WHERE (?2 IS NULL OR t.repo = ?2)
               AND (?3 IS NULL OR u.name = ?3)
               AND (?4 IS NULL OR a.branch = ?4)
               AND (?5 IS NULL OR COALESCE(a.last_ms, t.created_ms) >= ?5)
               AND (?6 IS NULL OR COALESCE(a.last_ms, t.created_ms) <= ?6)
               AND (?7 IS NULL OR EXISTS (SELECT 1 FROM touches th
                                          WHERE th.thread_id = t.id AND (th.path = ?7 OR th.path LIKE ?7 || '/%')))
               AND (?8 IS NULL OR status = ?8)
               AND hex(t.id) IN (SELECT value FROM json_each(?9))
             ORDER BY time_ms DESC
             LIMIT ?10",
        )
        .bind(now_ms() - ACTIVE_MS)
        .bind(&query.repo)
        .bind(&query.author)
        .bind(&query.branch)
        .bind(query.since)
        .bind(query.until)
        .bind(query.file.as_deref().map(|file| file.trim_end_matches('/')))
        .bind(query.status.map(ThreadStatus::as_str))
        .bind(visible)
        .bind(limit)
        .fetch_all(&server.shared.db)
        .await?;
        let mut hits: Vec<SearchHit> = rows
            .iter()
            .map(|row| {
                let thread = ThreadId(id_from(row.get("thread_id")));
                let snippet = titles_map.get(&thread).cloned().unwrap_or_else(|| thread.short());
                SearchHit {
                    thread,
                    repo: row.get("repo"),
                    owner: row.get("owner"),
                    status: thread_status(row.get("status")),
                    branch: row.get("branch"),
                    kind: "thread".into(),
                    snippet,
                    time_ms: row.get("time_ms"),
                    artifact: None,
                    labels: labels_map.get(&thread).cloned().unwrap_or_default(),
                }
            })
            .filter(|hit| !silt_types::is_memory(&hit.repo))
            .collect();
        hits.truncate(usize::try_from(limit).unwrap_or(0));
        return Ok(Json(SearchReply { hits }));
    }

    // A runtime query: sqlx's macros crash the compiler describing FTS5
    // matches.
    let rows = sqlx::query(
        "SELECT s.thread_id, s.kind, snippet(search, 0, '[', ']', '…', 12) AS snippet, CAST(s.time_ms AS INTEGER) AS time_ms,
                t.repo, u.name AS owner, a.branch,
                CASE WHEN COALESCE(a.merged, 0) = 1 THEN 'merged'
                     WHEN COALESCE(a.last_ms, 0) >= ?1 THEN 'active' ELSE 'idle' END AS status
         FROM search s
         JOIN threads t ON t.id = s.thread_id
         JOIN families f ON f.id = t.family_id
         JOIN users u ON u.id = t.owner_id
         LEFT JOIN thread_activity a ON a.thread_id = t.id
         WHERE search MATCH ?2
           AND (?3 IS NULL OR t.repo = ?3)
           AND (?4 IS NULL OR u.name = ?4)
           AND (?5 IS NULL OR a.branch = ?5)
           AND (?6 IS NULL OR CAST(s.time_ms AS INTEGER) >= ?6)
           AND (?7 IS NULL OR CAST(s.time_ms AS INTEGER) <= ?7)
           AND (?8 IS NULL OR EXISTS (SELECT 1 FROM touches th
                                      WHERE th.thread_id = t.id AND (th.path = ?8 OR th.path LIKE ?8 || '/%')))
           AND (?9 IS NULL OR status = ?9)
           AND hex(s.thread_id) IN (SELECT value FROM json_each(?10))
         ORDER BY rank
         LIMIT ?11",
    )
    .bind(now_ms() - ACTIVE_MS)
    .bind(terms)
    .bind(&query.repo)
    .bind(&query.author)
    .bind(&query.branch)
    .bind(query.since)
    .bind(query.until)
    .bind(query.file.as_deref().map(|file| file.trim_end_matches('/')))
    .bind(query.status.map(ThreadStatus::as_str))
    .bind(visible)
    .bind(limit)
    .fetch_all(&server.shared.db)
    .await?;
    let indexed = rows.iter().map(|row| {
        let thread = ThreadId(id_from(row.get("thread_id")));
        SearchHit {
            thread,
            repo: row.get("repo"),
            owner: row.get("owner"),
            status: thread_status(row.get("status")),
            branch: row.get("branch"),
            kind: row.get("kind"),
            snippet: row.get("snippet"),
            time_ms: row.get("time_ms"),
            artifact: None,
            labels: labels_map.get(&thread).cloned().unwrap_or_default(),
        }
    });
    // A doc's or a sheet's hit comes first: it's the text as it stands.
    let limit = usize::try_from(limit).unwrap_or(0);
    let mut hits = browse::edited_hits(&server, caller.user, &query, limit).await?;
    hits.extend(indexed);
    // A person's memory is a thread only to sync it (ADR 0137).
    hits.retain(|hit| !silt_types::is_memory(&hit.repo));
    hits.truncate(limit);
    Ok(Json(SearchReply { hits }))
}

/// Visible threads of a repository that changed a path, most recently
/// active first.
async fn in_flight(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(query): Query<InFlightQuery>,
) -> Result<Json<InFlightReply>, ApiError> {
    let path = query.path.trim_matches('/');
    let active_since = now_ms() - ACTIVE_MS;
    server.indexed().await;
    let rows = sqlx::query!(
        r#"SELECT t.id, u.name AS owner, th.path, th.last_ms,
                CASE WHEN COALESCE(a.merged, 0) = 1 THEN 'merged'
                     WHEN COALESCE(a.last_ms, 0) >= ?1 THEN 'active' ELSE 'idle' END AS "status!: String"
         FROM touches th
         JOIN threads t ON t.id = th.thread_id
         JOIN families f ON f.id = t.family_id
         JOIN users u ON u.id = t.owner_id
         LEFT JOIN thread_activity a ON a.thread_id = t.id
         WHERE t.repo = ?2
           AND (?3 = '' OR th.path = ?3 OR th.path LIKE ?3 || '/%')
         ORDER BY th.last_ms DESC"#,
        active_since,
        query.repo,
        path,
    )
    .fetch_all(&server.shared.db)
    .await?;
    let viewer = server.viewer(caller.user).await?;
    let mut threads: Vec<InFlightThread> = Vec::new();
    for row in rows {
        let thread = ThreadId(id_from(&row.id));
        if !viewer.sees_thread(thread) {
            continue;
        }
        match threads.iter_mut().find(|found| found.thread == thread) {
            Some(found) => found.paths.push(row.path),
            None => threads.push(InFlightThread {
                thread,
                owner: row.owner,
                status: thread_status(&row.status),
                paths: vec![row.path],
                last_ms: row.last_ms,
            }),
        }
    }
    Ok(Json(InFlightReply { threads }))
}

/// Free text as an FTS5 query of quoted prefix terms, so input can't be
/// read as query syntax.
fn fts_query(text: &str) -> String {
    text.split_whitespace()
        .map(|word| word.replace('"', ""))
        .filter(|word| !word.is_empty())
        .map(|word| format!("\"{word}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

async fn put_blob(State(server): State<Server>, UrlPath(hash_hex): UrlPath<String>, body: Bytes) -> Result<StatusCode, ApiError> {
    let hash = BlobStore::hash(&body);
    if hash.to_string() != hash_hex {
        return Err(bad_request("blob content does not match its hash"));
    }
    orgs::require_blobs(server.db()).await?;
    server.refuse_if_large(hash, body.len() as u64).await?;
    server.shared.blobs.put(&body).await.map_err(ServerError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

fn too_large(message: String) -> ApiError {
    ApiError(StatusCode::PAYLOAD_TOO_LARGE, ErrorReply::Invalid { message })
}

/// One chunk of a large blob, in order; the blob is stored once it's whole
/// and its hash checks out (ADR 0121). An upload is its account's own.
async fn put_blob_chunk(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    UrlPath(hash_hex): UrlPath<String>,
    Query(at): Query<silt_proto::ChunkQuery>,
    body: Bytes,
) -> Result<Json<silt_proto::BlobState>, ApiError> {
    let hash = BlobHash::from_str(&hash_hex).map_err(|_| bad_request("invalid blob hash"))?;
    orgs::require_blobs(server.db()).await?;
    server.refuse_if_large(hash, at.size).await?;
    let owner = caller.user.to_string();
    match server.shared.blobs.append(&owner, hash, at.offset, &body, at.size).await {
        Ok(silt_store::Chunked::Received(received)) => {
            Ok(Json(server.blob_note(hash).await.state(false, received, Some(at.size))))
        }
        Ok(silt_store::Chunked::Stored) => {
            server.change_blob_note(hash, |note| note.damaged = false).await;
            Ok(Json(server.blob_note(hash).await.state(true, at.size, Some(at.size))))
        }
        Err(silt_store::ChunkError::Offset { received }) => Err(ApiError(
            StatusCode::CONFLICT,
            ErrorReply::Invalid { message: format!("the upload has {received} bytes so far") },
        )),
        Err(silt_store::ChunkError::Exceeds) => Err(bad_request("the chunk runs past the blob's size")),
        Err(silt_store::ChunkError::Damaged) => {
            server.change_blob_note(hash, |note| note.damaged = true).await;
            Err(ApiError(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorReply::Invalid { message: "the blob's content doesn't match its hash; send it again".into() },
            ))
        }
        Err(silt_store::ChunkError::Io(error)) => Err(ServerError::from(error).into()),
    }
}

/// The sizes of large files the caller's machine holds back (ADR 0146).
async fn note_held(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(held): Json<Vec<silt_proto::HeldBlob>>,
) -> Result<StatusCode, ApiError> {
    server.note_held(caller, &held).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Blobs the caller's machine held back and lost before it uploaded them
/// (ADR 0146).
async fn note_not_kept(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(not_kept): Json<silt_proto::NotKept>,
) -> Result<StatusCode, ApiError> {
    server.note_not_kept(caller, &not_kept.blobs).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// How much of a blob this server has: whole, for someone who may read it,
/// and how much of the caller's own upload of it has arrived.
async fn blob_state(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    UrlPath(hash_hex): UrlPath<String>,
) -> Result<Json<silt_proto::BlobState>, ApiError> {
    let hash = BlobHash::from_str(&hash_hex).map_err(|_| bad_request("invalid blob hash"))?;
    let received = server.shared.blobs.received(&caller.user.to_string(), hash).await.map_err(ServerError::from)?;
    let readable = server.readable_blob(caller.user, hash).await?;
    if server.shared.blobs.contains(hash) && readable {
        let size = server.shared.blobs.size(hash);
        return Ok(Json(server.blob_note(hash).await.state(true, size.unwrap_or_default(), size)));
    }
    // What's known of it only for someone who may read it, or its uploader.
    let note = if readable { server.blob_note(hash).await } else { blob_notes::BlobNote::default() };
    Ok(Json(note.state(false, received, None)))
}

/// A blob, whole or by range, for someone who may read a delta that refers
/// to it. Knowing a blob's hash is not enough: it could be a guess at a
/// file's content, or left over from access since taken away.
async fn get_blob(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    UrlPath(hash_hex): UrlPath<String>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let hash = BlobHash::from_str(&hash_hex).map_err(|_| bad_request("invalid blob hash"))?;
    if !server.readable_blob(caller.user, hash).await? {
        return Err(ApiError(StatusCode::NOT_FOUND, ErrorReply::NotFound));
    }
    let blob = server.shared.blobs.open(hash).map_err(|_| ApiError(StatusCode::NOT_FOUND, ErrorReply::NotFound))?;
    let range = headers.get(axum::http::header::RANGE).and_then(|value| value.to_str().ok());
    let size = blob.len();
    Ok(silt_media::serve::source(blob, size, &hash_hex, range, None).await)
}

impl Server {
    /// Refuses a blob over `max_file_mib`, noting why for whoever reads it.
    async fn refuse_if_large(&self, hash: BlobHash, size: u64) -> Result<(), ApiError> {
        if let Err(message) = self.config().file_fits(size) {
            self.change_blob_note(hash, |note| note.refused = Some(message.clone())).await;
            return Err(too_large(message));
        }
        Ok(())
    }

    /// Whether `user` may read a delta that refers to blob `hash`.
    pub(crate) async fn readable_blob(&self, user: UserId, hash: BlobHash) -> Result<bool, ApiError> {
        // A push's references are written once it's answered.
        self.indexed().await;
        let references = index::blob_references(&self.shared.db, hash).await?;
        let viewer = self.viewer(user).await?;
        for (family, id) in references {
            if let Some(slot) = self.room(family).await
                && viewer.readable_history(family.0, &slot.room).contains(id)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The blobs a thread's page reads (ADR 0121).
    pub(crate) fn blobs(&self) -> &BlobStore {
        &self.shared.blobs
    }

    pub(crate) fn previews_dir(&self) -> std::path::PathBuf {
        self.shared.data_dir.join("previews")
    }
}

impl Server {
    /// Whether the family's room is held, loaded or being loaded.
    async fn holds_room(&self, family: FamilyId) -> bool {
        self.shared.rooms.read().await.contains_key(&family)
    }

    /// The family's room, locked, loaded if it isn't held; `None` for a
    /// family the server doesn't have, or that a purge dropped.
    pub(crate) async fn room(&self, family: FamilyId) -> Option<OwnedMutexGuard<RoomSlot>> {
        if !self.shared.index.lock().await.knows(family) {
            return None;
        }
        match self.held_room(family, false).await {
            Ok(slot) => slot,
            Err(error) => {
                tracing::warn!(%error, %family, "could not load a family's room");
                None
            }
        }
    }

    /// The family's room, locked, made if there is none.
    async fn room_or_new(&self, family: FamilyId) -> Result<OwnedMutexGuard<RoomSlot>, ServerError> {
        Ok(self.held_room(family, true).await?.expect("a room is made when there is none"))
    }

    async fn held_room(&self, family: FamilyId, make: bool) -> Result<Option<OwnedMutexGuard<RoomSlot>>, ServerError> {
        loop {
            let used = u64::try_from(self.shared.started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let found = self.shared.rooms.read().await.get(&family).map(|entry| {
                entry.used.store(used, Ordering::Relaxed);
                Arc::clone(&entry.slot)
            });
            let shared = match found {
                Some(shared) => shared,
                None => {
                    let mut rooms = self.shared.rooms.write().await;
                    let entry = rooms.entry(family).or_insert_with(|| {
                        let weight = Arc::new(AtomicU64::new(0));
                        let slot = RoomSlot::new(self.shared.generation, Arc::clone(&weight), Arc::clone(&self.shared.held));
                        RoomEntry { slot: Arc::new(Mutex::new(slot)), weight, used: AtomicU64::new(used) }
                    });
                    Arc::clone(&entry.slot)
                }
            };
            let mut slot = shared.lock_owned().await;
            if slot.retired {
                if !make && !self.shared.index.lock().await.knows(family) {
                    return Ok(None);
                }
                continue;
            }
            if !slot.loaded {
                let through = self.shared.index.lock().await.through(family);
                match self.replay(family, through).await? {
                    Some(loaded) => {
                        let started = Instant::now();
                        self.take_loaded(family, &mut slot, loaded).await;
                        tracing::debug!(%family, took_ms = started.elapsed().as_millis(), "loaded a family's room");
                    }
                    None if make => slot.loaded = true,
                    None => return Ok(None),
                }
                let server = self.clone();
                tokio::spawn(async move { server.let_go(false).await });
            }
            return Ok(Some(slot));
        }
    }

    /// The family's stored deltas replayed into a room, from its snapshot
    /// and the rows stored since, with the index's rows for those stored
    /// past `through`; `None` for a family with none.
    async fn replay(&self, family: FamilyId, through: i64) -> Result<Option<Loaded>, ServerError> {
        let started = Instant::now();
        let family_id = id_bytes(family.0);
        // A snapshot past what the index holds would hide deltas it lacks.
        let snapshot = sqlx::query!(
            "SELECT through, format, data FROM room_snapshots WHERE family_id = ? AND through <= ?",
            family_id,
            through
        )
        .fetch_optional(&self.shared.db)
        .await?
        .filter(|kept| kept.format == silt_log::DELTA_FORMAT);
        let (snapshotted, mut stored, snapshot_size) = match snapshot {
            Some(snapshot) => match postcard::from_bytes::<Vec<Delta>>(&snapshot.data) {
                Ok(deltas) => {
                    (snapshot.through, deltas.into_iter().map(|delta| (0, 0, delta)).collect(), snapshot.data.len() as u64)
                }
                Err(error) => {
                    tracing::warn!(%error, %family, "reading a family's deltas rather than its snapshot");
                    (0, Vec::new(), 0)
                }
            },
            None => (0, Vec::new(), 0),
        };
        let rows = sqlx::query!(
            "SELECT seq, format, data FROM deltas WHERE family_id = ? AND seq > ? ORDER BY seq",
            family_id,
            snapshotted
        )
        .fetch_all(&self.shared.db)
        .await?;
        let since = rows.len();
        let last = rows.last().map_or(snapshotted, |row| row.seq);
        if stored.is_empty() && rows.is_empty() {
            return Ok(None);
        }
        let fetched = started.elapsed();
        for row in &rows {
            stored.push((row.seq, row.data.len() as u64, silt_log::decode_stored(row.format, &row.data)?));
        }
        drop(rows);
        // Purged threads' deltas stay only where a kept one builds on them,
        // as when they were purged.
        let kept = {
            let purged = self.shared.purged.lock().await;
            match stored.iter().any(|(.., delta)| purged.contains(&delta.thread)) {
                true => {
                    let deltas: Vec<Delta> = stored.iter().map(|(.., delta)| delta.clone()).collect();
                    silt_log::kept_after_purge(&deltas, &purged)
                }
                false => vec![true; stored.len()],
            }
        };
        let mut loaded = Loaded {
            room: Room::new(self.shared.generation),
            index: index::FamilyIndex::default(),
            digest: index::Digest::default(),
            rows: Vec::new(),
            stored: snapshot_size,
            last,
            snapshotted,
            snapshot_due: since >= SNAPSHOT_EVERY,
        };
        loaded.room.reserve(stored.len());
        for ((seq, size, delta), kept) in stored.into_iter().zip(kept) {
            if !kept {
                continue;
            }
            if let Err(error) = loaded.room.push(vec![delta]) {
                tracing::warn!(%error, "skipping a stored delta that no longer applies");
                continue;
            }
            let delta = loaded.room.deltas().last().expect("just pushed");
            loaded.rows.extend(loaded.digest.observe(&mut loaded.index, family, delta, seq > through));
            loaded.stored += size;
        }
        let took = started.elapsed();
        if took > SLOW_LOAD {
            tracing::info!(
                %family,
                deltas = loaded.room.seq(),
                since_snapshot = since,
                read_ms = fetched.as_millis(),
                took_ms = took.as_millis(),
                "loaded a family's room slowly"
            );
        }
        Ok(Some(loaded))
    }

    /// Keeps a snapshot of each room held that has many deltas past its
    /// last, unless someone holds it: rooms in use for long would otherwise
    /// have one only when let go of.
    async fn snapshot_due(&self) {
        let held: Vec<(FamilyId, SharedRoom)> =
            self.shared.rooms.read().await.iter().map(|(family, entry)| (*family, Arc::clone(&entry.slot))).collect();
        for (family, slot) in held {
            let Ok(mut slot) = slot.try_lock() else { continue };
            if slot.loaded && !slot.retired && slot.snapshot_due() {
                self.snapshot(family, &slot.room, slot.last);
                slot.snapshotted = slot.last;
            }
        }
    }

    /// Keeps the room's deltas, through stored `seq` `through`, as its
    /// family's snapshot, off the caller's turn.
    fn snapshot(&self, family: FamilyId, room: &Room, through: i64) {
        let data = match postcard::to_allocvec(room.deltas()) {
            Ok(data) => data,
            Err(error) => {
                tracing::warn!(%error, %family, "could not encode a family's snapshot");
                return;
            }
        };
        let db = self.shared.db.clone();
        tokio::spawn(async move {
            let family_id = id_bytes(family.0);
            let kept = sqlx::query!(
                "INSERT INTO room_snapshots (family_id, through, format, data) VALUES (?, ?, ?, ?)
                 ON CONFLICT (family_id) DO UPDATE SET through = excluded.through, format = excluded.format, data = excluded.data
                 WHERE excluded.through > room_snapshots.through",
                family_id,
                through,
                silt_log::DELTA_FORMAT,
                data,
            )
            .execute(&db)
            .await;
            if let Err(error) = kept {
                tracing::warn!(%error, %family, "could not keep a family's snapshot");
            }
        });
    }

    /// Holds a replayed room, writing what the index lacked of it.
    async fn take_loaded(&self, family: FamilyId, slot: &mut RoomSlot, loaded: Loaded) {
        let Loaded { room, index, digest, rows, stored, last, snapshotted, snapshot_due } = loaded;
        slot.snapshotted = snapshotted;
        slot.last = last;
        if snapshot_due && rows.is_empty() {
            self.snapshot(family, &room, last);
            slot.snapshotted = last;
        }
        slot.room = room;
        slot.index = index;
        slot.loaded = true;
        slot.stored = stored;
        slot.views.clear();
        slot.browsed.clear();
        slot.weigh();
        let mut held = self.shared.index.lock().await;
        if rows.is_empty() && held.digest(family) == Some(&digest) {
            return;
        }
        let indexed = index::Indexed::new(family, rows, &digest, last);
        held.absorb(family, digest);
        held.set_through(family, last);
        drop(held);
        self.queue_index(indexed).await;
    }

    /// Lets go of rooms nobody holds: those unused for a while when
    /// `idle`, then the least recently used while the rooms held weigh
    /// more than the budget.
    async fn let_go(&self, idle: bool) {
        let mut rooms = self.shared.rooms.write().await;
        let now = u64::try_from(self.shared.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let unused = u64::try_from(ROOM_UNUSED.as_millis()).unwrap_or(u64::MAX);
        let mut weight: u64 = rooms.values().map(|entry| entry.weight.load(Ordering::Relaxed)).sum();
        let mut order: Vec<(u64, FamilyId)> =
            rooms.iter().map(|(family, entry)| (entry.used.load(Ordering::Relaxed), *family)).collect();
        order.sort_unstable();
        let mut released = 0usize;
        for (used, family) in order {
            let stale = idle && now.saturating_sub(used) > unused;
            if !stale && weight <= self.shared.room_budget {
                break;
            }
            let Some(entry) = rooms.get(&family) else { continue };
            // Whoever holds the slot, or is about to lock it, still uses it.
            if Arc::strong_count(&entry.slot) > 1 {
                continue;
            }
            let Ok(mut slot) = entry.slot.try_lock() else { continue };
            slot.retired = true;
            if slot.snapshot_due() {
                let (room, last) = (std::mem::take(&mut slot.room), slot.last);
                let server = self.clone();
                tokio::task::spawn_blocking(move || server.snapshot(family, &room, last));
            }
            drop(slot);
            let let_go = entry.weight.swap(0, Ordering::Relaxed);
            self.shared.held.fetch_sub(let_go, Ordering::Relaxed);
            weight = weight.saturating_sub(let_go);
            rooms.remove(&family);
            released += 1;
        }
        if released > 0 {
            drop(rooms);
            silt_os::return_freed_memory();
            tracing::debug!(released, weight, "let go of rooms");
        }
    }

    /// Indexes the deltas stored past what the index holds of a family, as
    /// when the server ended between storing a push and indexing it, at a
    /// start: there are few.
    async fn catch_up(&self, behind: Vec<(FamilyId, i64)>) -> Result<(), ServerError> {
        if behind.is_empty() {
            return Ok(());
        }
        let started = Instant::now();
        let families = behind.len();
        for (family, through) in behind {
            let Some(loaded) = self.replay(family, through).await? else { continue };
            let Loaded { digest, rows, last, .. } = loaded;
            let indexed = index::Indexed::new(family, rows, &digest, last);
            let mut tx = self.write_transaction().await?;
            if through == 0 {
                index::forget(&mut tx, family, digest.threads.keys().copied()).await?;
            }
            index::keep(&mut tx, &indexed).await?;
            tx.commit().await?;
            let mut index = self.shared.index.lock().await;
            index.absorb(family, digest);
            index.set_through(family, last);
        }
        tracing::info!(families, took_ms = started.elapsed().as_millis(), "indexed the families the index was behind on");
        Ok(())
    }

    /// Indexes the families the index has nothing of, as after an update,
    /// while requests are answered: one asked for meanwhile is indexed as
    /// its room loads, under its lock, so each is indexed once.
    async fn index_pending(&self, pending: Vec<FamilyId>) {
        let started = Instant::now();
        let mut logged = Instant::now();
        let total = pending.len();
        tracing::info!(
            families = total,
            "indexing every family once, as this version keeps its index; requests are answered meanwhile"
        );
        for (done, family) in pending.into_iter().enumerate() {
            if self.shared.index.lock().await.is_pending(family) {
                match self.held_room(family, false).await {
                    Ok(slot) => drop(slot),
                    Err(error) => tracing::warn!(%error, %family, "could not index a family; it's indexed when it's next read"),
                }
            }
            if logged.elapsed() > Duration::from_secs(5) {
                logged = Instant::now();
                tracing::info!(
                    done = done + 1,
                    families = total,
                    took_ms = started.elapsed().as_millis(),
                    "indexing every family once"
                );
            }
        }
        tracing::info!(families = total, took_ms = started.elapsed().as_millis(), "indexed every family");
    }

    /// The index as kept, and the families it's behind on, with through
    /// which stored `seq` each is indexed.
    async fn kept_index(db: &SqlitePool) -> Result<(Index, Vec<(FamilyId, i64)>), ServerError> {
        let heads: HashMap<FamilyId, i64> =
            sqlx::query!(r#"SELECT family_id AS "family_id!", MAX(seq) AS "last!: i64" FROM deltas GROUP BY family_id"#)
                .fetch_all(db)
                .await?
                .into_iter()
                .map(|row| (FamilyId(id_from(&row.family_id)), row.last))
                .collect();
        let kept = index::kept(db).await?;
        let mut index = Index::default();
        let mut behind = Vec::new();
        // An index another version wrote, or none, is worked out again for
        // every family, in the background (`index_pending`).
        if kept.is_empty() || kept.iter().any(|kept| kept.digest.is_none()) {
            let mut tx = write_transaction(db).await?;
            index::clear(&mut tx).await?;
            tx.commit().await?;
            index.pend(heads.keys().copied());
            return Ok((index, behind));
        }
        let mut known = HashSet::new();
        for kept in kept {
            known.insert(kept.family);
            match (kept.digest, heads.get(&kept.family)) {
                (Some(digest), Some(last)) => {
                    if kept.through < *last {
                        behind.push((kept.family, kept.through));
                    }
                    index.absorb(kept.family, digest);
                    index.set_through(kept.family, kept.through);
                }
                (_, None) => {
                    let mut tx = write_transaction(db).await?;
                    index::forget(&mut tx, kept.family, []).await?;
                    tx.commit().await?;
                }
                (None, Some(_)) => unreachable!("an index with a digest it can't read is worked out again"),
            }
        }
        index.pend(heads.keys().filter(|family| !known.contains(family)).copied());
        behind.sort();
        Ok((index, behind))
    }

    /// What `user` can see right now: the snapshot taken since nothing it is
    /// worked out from last changed, else a new one.
    async fn viewer(&self, user: UserId) -> Result<Arc<Viewer>, sqlx::Error> {
        let epoch = sqlx::query_scalar!("SELECT value FROM visibility_epoch").fetch_one(&self.shared.db).await?;
        let key = VisibilityAt { epoch, forks: self.shared.index.lock().await.forks_version };
        let cached =
            self.shared.viewers.lock().await.get(&user).filter(|(at, _)| *at == key).map(|(_, viewer)| Arc::clone(viewer));
        if let Some(viewer) = cached {
            return Ok(viewer);
        }
        // Whatever changes from here on bumps the key past this one, so a
        // snapshot that already saw some of it is replaced on the next call.
        let forks = self.shared.index.lock().await.forks().clone();
        let serial = self.shared.viewer_serial.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let viewer = Arc::new(Viewer::load(&self.shared.db, user, &forks, serial).await?);
        self.shared.viewers.lock().await.insert(user, (key, Arc::clone(&viewer)));
        Ok(viewer)
    }

    /// Takes deltas a push stored, through stored `seq` `through`, into the
    /// family's digest and the room's index, returning what to write.
    async fn observe(&self, family: FamilyId, held: &mut index::FamilyIndex, deltas: &[Delta], through: i64) -> index::Indexed {
        let mut index = self.shared.index.lock().await;
        let digest = index.digest_mut(family);
        let rows: Vec<index::Row> = deltas.iter().flat_map(|delta| digest.observe(held, family, delta, true)).collect();
        let digest = digest.clone();
        let indexed = index::Indexed::new(family, rows, &digest, through);
        index.absorb(family, digest);
        index.set_through(family, through);
        indexed
    }

    /// Waits for the index rows of every push answered so far.
    pub(crate) async fn indexed(&self) {
        let (written, wait) = tokio::sync::oneshot::channel();
        if self.shared.indexer.send(IndexJob::Flush(written)).await.is_ok() {
            let _ = wait.await;
        }
    }

    /// Queues a family's index to be written after its push is answered.
    async fn queue_index(&self, indexed: index::Indexed) {
        if self.shared.indexer.send(IndexJob::Write(indexed)).await.is_err() {
            tracing::warn!("the index's writer is gone; the next start catches up");
        }
    }

    async fn write_transaction(&self) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
        write_transaction(&self.shared.db).await
    }

    fn waiter(&self, family: FamilyId) -> Waiter<'_> {
        self.shared.waiters.subscribe(family)
    }

    fn wake_pulls(&self, family: FamilyId) {
        self.shared.waiters.wake(family);
    }
}

/// Pulls waiting for pushes, by family. Holds only families someone is
/// waiting on.
#[derive(Default)]
struct Waiters(std::sync::Mutex<HashMap<FamilyId, Arc<Notify>>>);

impl Waiters {
    fn subscribe(&self, family: FamilyId) -> Waiter<'_> {
        let notify = self.0.lock().expect("lock").entry(family).or_insert_with(|| Arc::new(Notify::new())).clone();
        Waiter { waiters: &self.0, family, notify }
    }

    fn wake(&self, family: FamilyId) {
        if let Some(notify) = self.0.lock().expect("lock").get(&family) {
            notify.notify_waiters();
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.lock().expect("lock").len()
    }
}

/// A pull waiting for pushes to its family. The last one to leave removes
/// the family's entry.
struct Waiter<'a> {
    waiters: &'a std::sync::Mutex<HashMap<FamilyId, Arc<Notify>>>,
    family: FamilyId,
    notify: Arc<Notify>,
}

impl std::ops::Deref for Waiter<'_> {
    type Target = Notify;

    fn deref(&self) -> &Notify {
        &self.notify
    }
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        let mut waiters = self.waiters.lock().expect("lock");
        // The map's copy and this one: nobody else is waiting.
        if Arc::strong_count(&self.notify) == 2 {
            waiters.remove(&self.family);
        }
    }
}

/// The status the search and in-flight queries work out in SQL.
fn thread_status(text: &str) -> ThreadStatus {
    text.parse().unwrap_or(ThreadStatus::Idle)
}

/// What the database keeps of a token or code, as it is looked up by.
pub(crate) fn hash(text: &str) -> Vec<u8> {
    blake3::hash(text.as_bytes()).as_bytes().to_vec()
}

/// Rows written in one statement, well under SQLite's bound on variables.
const DELTAS_PER_INSERT: usize = 500;

/// Stores `deltas` in order as the family's, the first numbered `first`.
pub(crate) async fn insert_deltas(
    tx: &mut Transaction<'_, Sqlite>,
    family_id: &[u8],
    first: i64,
    deltas: &[Delta],
) -> Result<(), ServerError> {
    let encoded = deltas.iter().map(silt_log::encode_stored).collect::<Result<Vec<_>, _>>()?;
    insert_encoded(tx, family_id, first, &encoded).await
}

async fn insert_encoded(
    tx: &mut Transaction<'_, Sqlite>,
    family_id: &[u8],
    first: i64,
    encoded: &[Vec<u8>],
) -> Result<(), ServerError> {
    for (start, chunk) in (0_i64..).step_by(DELTAS_PER_INSERT).zip(encoded.chunks(DELTAS_PER_INSERT)) {
        let mut insert = QueryBuilder::<Sqlite>::new("INSERT INTO deltas (family_id, seq, format, data) ");
        insert.push_values((first + start..).zip(chunk), |mut row, (seq, data)| {
            row.push_bind(family_id).push_bind(seq).push_bind(silt_log::DELTA_FORMAT).push_bind(data.as_slice());
        });
        insert.build().execute(&mut **tx).await?;
    }
    Ok(())
}

pub(crate) fn id_bytes(id: u128) -> Vec<u8> {
    id.to_be_bytes().to_vec()
}

/// Bytes as SQLite's `hex()` writes them.
pub(crate) fn hex_upper(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// An id stored by `id_bytes`. Ids are always 16 bytes; anything shorter
/// is padded rather than allowed to panic.
pub(crate) fn id_from(bytes: &[u8]) -> u128 {
    let mut buffer = [0u8; 16];
    let len = bytes.len().min(16);
    buffer[16 - len..].copy_from_slice(&bytes[..len]);
    u128::from_be_bytes(buffer)
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_written_from_the_rooms_deltas_reads_as_a_pull_reply() {
        let family = silt_log::Family::new();
        let op = silt_log::Op::Fork { from: ThreadId(1) };
        let delta =
            family.delta(silt_types::ActorId(1), ThreadId(2), silt_log::Author::User, 3, silt_types::Frontier::default(), op);
        let written = serde_json::to_vec(&Pulled { deltas: &[(7, &delta)] }).expect("written");
        let read: silt_proto::PullReply = serde_json::from_slice(&written).expect("read as a pull reply");
        assert_eq!(read.deltas, vec![(7, delta.clone())]);
        let reply = serde_json::to_vec(&silt_proto::PullReply { deltas: vec![(7, delta)] }).expect("a reply");
        assert_eq!(written, reply, "the same bytes as before");
    }

    #[test]
    fn families_are_forgotten_once_nobody_waits() {
        let waiters = Waiters::default();
        let first = waiters.subscribe(FamilyId(1));
        let second = waiters.subscribe(FamilyId(1));
        waiters.wake(FamilyId(2));
        assert_eq!(waiters.len(), 1, "waking a family nobody waits on remembers nothing");
        drop(first);
        assert_eq!(waiters.len(), 1, "someone still waits");
        drop(second);
        assert_eq!(waiters.len(), 0);
    }
}
